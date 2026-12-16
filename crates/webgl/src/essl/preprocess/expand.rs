use super::super::diagnostics::Diagnostics;
use super::super::diagnostics::Loc;
use super::token::Kind;
use super::token::Punct;
use super::token::Token;
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

const MAX_CONTEXT_TOKENS: usize = 10000;
const MAX_EXPANSION_DEPTH: usize = 64;

#[derive(Debug)]
pub(super) enum Shape {
    Object,
    Function(Vec<String>),
}

#[derive(Debug)]
pub(super) struct Macro {
    pub name: String,
    pub shape: Shape,
    pub body: Vec<Token>,
    pub predefined: bool,
    disabled: Cell<bool>,
    pub expansions: Cell<u32>,
}

impl Macro {
    pub(super) fn new(name: String, shape: Shape, body: Vec<Token>, predefined: bool) -> Self {
        Self { name, shape, body, predefined, disabled: Cell::new(false), expansions: Cell::new(0) }
    }

    pub(super) fn redefines_identically(&self, other: &Self) -> bool {
        let same_shape = match (&self.shape, &other.shape) {
            (Shape::Object, Shape::Object) => true,
            (Shape::Function(a), Shape::Function(b)) => a == b,
            _ => false,
        };
        same_shape
            && self.body.len() == other.body.len()
            && self.body.iter().zip(&other.body).all(|(a, b)| {
                a.kind == b.kind && a.text == b.text && a.leading_space == b.leading_space
            })
    }
}

pub(super) type Macros = HashMap<String, Rc<Macro>>;

pub(super) struct Env<'a> {
    pub macros: &'a mut Macros,
    pub diagnostics: &'a mut Diagnostics,
    pub work_remaining: &'a mut usize,
    pub budget_exceeded: &'a mut bool,
}

impl Env<'_> {
    pub(super) fn charge(&mut self, units: usize) -> bool {
        if *self.budget_exceeded || self.diagnostics.capped() {
            return false;
        }
        if units > *self.work_remaining {
            *self.work_remaining = 0;
            *self.budget_exceeded = true;
            return false;
        }
        *self.work_remaining -= units;
        true
    }
}

/// A stream of unexpanded tokens.
pub(super) trait Source {
    fn lex(&mut self, env: &mut Env<'_>) -> Token;
}

struct TokenList(std::vec::IntoIter<Token>);

impl Source for TokenList {
    fn lex(&mut self, _: &mut Env<'_>) -> Token {
        self.0.next().unwrap_or_else(|| Token::eof(Loc::default()))
    }
}

struct Frame {
    definition: Rc<Macro>,
    tokens: Vec<Token>,
    next: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Defined {
    /// `defined` is an operator, as inside `#if`.
    Operator,
    Identifier,
}

pub(super) struct Expander {
    frames: Vec<Frame>,
    reserved: Option<Token>,
    defined: Defined,
    context_tokens: usize,
    deferring: bool,
    deferred: Vec<Rc<Macro>>,
    depth: usize,
}

impl Drop for Expander {
    fn drop(&mut self) {
        for frame in &self.frames {
            frame.definition.expansions.set(frame.definition.expansions.get() - 1);
            frame.definition.disabled.set(false);
        }
    }
}

impl Expander {
    pub(super) fn new(defined: Defined) -> Self {
        Self::nested(defined, MAX_EXPANSION_DEPTH)
    }

    fn nested(defined: Defined, depth: usize) -> Self {
        Self {
            frames: Vec::new(),
            reserved: None,
            defined,
            context_tokens: 0,
            deferring: false,
            deferred: Vec::new(),
            depth,
        }
    }

    pub(super) fn lex(&mut self, source: &mut impl Source, env: &mut Env<'_>) -> Token {
        loop {
            if *env.budget_exceeded || env.diagnostics.capped() {
                return Token::eof(Loc::default());
            }
            let mut token = self.token(source, env);
            if !env.charge(1) {
                return Token::eof(Loc::default());
            }
            if token.kind != Kind::Identifier {
                return token;
            }
            if self.defined == Defined::Operator && token.text == "defined" {
                // WebGL rejects `defined` produced by a macro expansion.
                if !self.frames.is_empty() {
                    return token;
                }
                return self.defined_operator(source, env);
            }
            if token.expansion_disabled {
                return token;
            }
            let Some(definition) = env.macros.get(&token.text).cloned() else { return token };
            if definition.disabled.get() {
                token.expansion_disabled = true;
                return token;
            }
            definition.expansions.set(definition.expansions.get() + 1);
            if matches!(definition.shape, Shape::Function(_)) && !self.next_is_left_paren(source, env) {
                definition.expansions.set(definition.expansions.get() - 1);
                return token;
            }
            self.push(definition, &token, source, env);
        }
    }

    fn defined_operator(&mut self, source: &mut impl Source, env: &mut Env<'_>) -> Token {
        let mut token = self.token(source, env);
        let parenthesized = token.is(Punct::LeftParen);
        if parenthesized {
            token = self.token(source, env);
        }
        if token.kind != Kind::Identifier {
            env.diagnostics.error(token.loc, "unexpected token", &token.text);
            return token;
        }
        let value = if env.macros.contains_key(&token.text) { "1" } else { "0" };
        if parenthesized {
            token = self.token(source, env);
            if !token.is(Punct::RightParen) {
                env.diagnostics.error(token.loc, "unexpected token", &token.text);
                return token;
            }
        }
        token.kind = Kind::Int;
        token.text = value.to_owned();
        token
    }

    fn token(&mut self, source: &mut impl Source, env: &mut Env<'_>) -> Token {
        if let Some(token) = self.reserved.take() {
            return token;
        }
        while self.frames.last().is_some_and(|frame| frame.next == frame.tokens.len()) {
            self.pop();
        }
        match self.frames.last_mut() {
            Some(frame) => {
                let token = frame.tokens[frame.next].clone();
                frame.next += 1;
                token
            }
            None => source.lex(env),
        }
    }

    fn unget(&mut self, token: Token) {
        match self.frames.last_mut() {
            Some(frame) => frame.next -= 1,
            None => self.reserved = Some(token),
        }
    }

    fn next_is_left_paren(&mut self, source: &mut impl Source, env: &mut Env<'_>) -> bool {
        let token = self.token(source, env);
        let paren = token.is(Punct::LeftParen);
        self.unget(token);
        paren
    }

    fn push(&mut self, definition: Rc<Macro>, name: &Token, source: &mut impl Source, env: &mut Env<'_>) {
        if !env.charge(1) {
            definition.expansions.set(definition.expansions.get() - 1);
            return;
        }
        let Some(tokens) = self.replacement(&definition, name, source, env) else {
            definition.expansions.set(definition.expansions.get() - 1);
            return;
        };
        if !env.charge(tokens.len()) {
            definition.expansions.set(definition.expansions.get() - 1);
            return;
        }
        definition.disabled.set(true);
        self.context_tokens += tokens.len();
        self.frames.push(Frame { definition, tokens, next: 0 });
    }

    fn pop(&mut self) {
        let Some(frame) = self.frames.pop() else { return };
        if self.deferring {
            self.deferred.push(frame.definition.clone());
        } else {
            frame.definition.disabled.set(false);
        }
        frame.definition.expansions.set(frame.definition.expansions.get() - 1);
        self.context_tokens -= frame.tokens.len();
    }

    fn replacement(
        &mut self,
        definition: &Macro,
        name: &Token,
        source: &mut impl Source,
        env: &mut Env<'_>,
    ) -> Option<Vec<Token>> {
        let mut loc = name.loc;
        let mut tokens = match &definition.shape {
            Shape::Object => {
                let mut tokens = definition.body.clone();
                if definition.predefined
                    && let Some(first) = tokens.first_mut()
                {
                    match definition.name.as_str() {
                        "__LINE__" => first.text = name.loc.line.to_string(),
                        "__FILE__" => first.text = name.loc.file.to_string(),
                        _ => {}
                    }
                }
                tokens
            }
            Shape::Function(parameters) => {
                let arguments = self.arguments(parameters.len(), name, &mut loc, source, env)?;
                self.substitute(definition, parameters, &arguments, env)
            }
        };
        if let Some(first) = tokens.first_mut() {
            first.leading_space = name.leading_space;
        }
        for token in &mut tokens {
            token.loc = loc;
        }
        Some(tokens)
    }

    fn arguments(
        &mut self,
        expected: usize,
        name: &Token,
        closing: &mut Loc,
        source: &mut impl Source,
        env: &mut Env<'_>,
    ) -> Option<Vec<Vec<Token>>> {
        self.token(source, env);
        self.deferring = true;
        let arguments = self.collect(expected, name, closing, source, env);
        self.deferring = false;
        for definition in self.deferred.drain(..) {
            definition.disabled.set(false);
        }
        arguments
    }

    fn collect(
        &mut self,
        expected: usize,
        name: &Token,
        closing: &mut Loc,
        source: &mut impl Source,
        env: &mut Env<'_>,
    ) -> Option<Vec<Vec<Token>>> {
        let mut arguments = vec![Vec::new()];
        let mut open = 1usize;
        let mut last;
        loop {
            let mut token = self.token(source, env);
            if !env.charge(1) {
                return None;
            }
            if token.kind == Kind::Eof {
                env.diagnostics.error(name.loc, "unterminated macro invocation", &name.text);
                self.unget(token);
                return None;
            }
            last = token.clone();
            let part_of_argument = match token.kind {
                Kind::Punct(Punct::LeftParen) => {
                    open += 1;
                    true
                }
                Kind::Punct(Punct::RightParen) => {
                    open -= 1;
                    *closing = token.loc;
                    open != 0
                }
                Kind::Punct(Punct::Comma) => {
                    if open == 1 {
                        arguments.push(Vec::new());
                    }
                    open != 1
                }
                _ => true,
            };
            if part_of_argument {
                let argument: &mut Vec<Token> = arguments.last_mut().expect("one argument is always open");
                if argument.is_empty() {
                    token.leading_space = false;
                }
                argument.push(token);
            }
            if open == 0 {
                break;
            }
        }
        if expected == 0 && arguments.len() == 1 && arguments[0].is_empty() {
            arguments.clear();
        }
        if arguments.len() != expected {
            let reason = if arguments.len() < expected {
                "Not enough arguments for macro"
            } else {
                "Too many arguments for macro"
            };
            env.diagnostics.error(name.loc, reason, &name.text);
            return None;
        }
        let mut expanded_tokens = 0;
        for argument in &mut arguments {
            if self.depth == 0 {
                env.diagnostics.error(last.loc, "macro invocation chain too deep", &last.text);
                return None;
            }
            let mut list = TokenList(std::mem::take(argument).into_iter());
            let mut nested = Self::nested(self.defined, self.depth - 1);
            loop {
                let token = nested.lex(&mut list, env);
                if token.kind == Kind::Eof {
                    break;
                }
                last = token.clone();
                argument.push(token);
                expanded_tokens += 1;
                if expanded_tokens + self.context_tokens > MAX_CONTEXT_TOKENS {
                    env.diagnostics.error(last.loc, "out of memory", &last.text);
                    return None;
                }
            }
        }
        Some(arguments)
    }

    fn substitute(
        &self,
        definition: &Macro,
        parameters: &[String],
        arguments: &[Vec<Token>],
        env: &mut Env<'_>,
    ) -> Vec<Token> {
        let mut tokens: Vec<Token> = Vec::new();
        for token in &definition.body {
            if let Some(last) = tokens.last()
                && tokens.len() + self.context_tokens > MAX_CONTEXT_TOKENS
            {
                env.diagnostics.error(last.loc, "out of memory", &last.text);
                break;
            }
            let argument = (token.kind == Kind::Identifier)
                .then(|| parameters.iter().position(|parameter| *parameter == token.text))
                .flatten()
                .map(|index| &arguments[index]);
            match argument {
                None => tokens.push(token.clone()),
                Some(argument) => {
                    let start = tokens.len();
                    tokens.extend_from_slice(argument);
                    if let Some(first) = tokens.get_mut(start) {
                        first.leading_space = token.leading_space;
                    }
                }
            }
        }
        tokens
    }
}
