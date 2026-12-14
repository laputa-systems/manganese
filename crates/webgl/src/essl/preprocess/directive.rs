use super::super::diagnostics::Loc;
use super::Behavior;
use super::condition::Evaluation;
use super::condition::Operand;
use super::expand::Defined;
use super::expand::Env;
use super::expand::Expander;
use super::expand::Macro;
use super::expand::Shape;
use super::expand::Source;
use super::scanner::Scanner;
use super::token::Kind;
use super::token::Punct;
use super::token::Token;
use super::token::integer_value;
use std::rc::Rc;

const EXTERNAL_IMAGE_EXTENSION: &str = "GL_OES_EGL_image_external";

#[derive(Clone, Copy)]
enum Directive {
    Define,
    Undef,
    If,
    Ifdef,
    Ifndef,
    Else,
    Elif,
    Endif,
    Error,
    Pragma,
    Extension,
    Version,
    Line,
}

impl Directive {
    fn parse(token: &Token) -> Option<Self> {
        if token.kind != Kind::Identifier {
            return None;
        }
        Some(match token.text.as_str() {
            "define" => Self::Define,
            "undef" => Self::Undef,
            "if" => Self::If,
            "ifdef" => Self::Ifdef,
            "ifndef" => Self::Ifndef,
            "else" => Self::Else,
            "elif" => Self::Elif,
            "endif" => Self::Endif,
            "error" => Self::Error,
            "pragma" => Self::Pragma,
            "extension" => Self::Extension,
            "version" => Self::Version,
            "line" => Self::Line,
            _ => return None,
        })
    }

    fn is_conditional(self) -> bool {
        matches!(self, Self::If | Self::Ifdef | Self::Ifndef | Self::Else | Self::Elif | Self::Endif)
    }
}

struct Conditional {
    name: String,
    loc: Loc,
    skip_block: bool,
    skip_group: bool,
    found_valid_group: bool,
    found_else: bool,
}

/// What directives tell the translator.
#[derive(Default)]
pub(crate) struct Settings {
    pub external_image: Behavior,
    pub invariant_all: bool,
    /// Set when the declared version is one ANGLE knows but WebGL 1 refuses.
    pub rejected_version: bool,
}

pub(super) struct DirectiveParser {
    scanner: Scanner,
    conditionals: Vec<Conditional>,
    handled_version: bool,
    past_first_statement: bool,
    seen_token: bool,
    version: u32,
    pub settings: Settings,
}

impl DirectiveParser {
    pub(super) fn new(scanner: Scanner) -> Self {
        Self {
            scanner,
            conditionals: Vec::new(),
            handled_version: false,
            past_first_statement: false,
            seen_token: false,
            version: 100,
            settings: Settings::default(),
        }
    }

    fn next(&mut self, env: &mut Env<'_>) -> Token {
        self.scanner.lex(env.diagnostics)
    }

    fn skipping(&self) -> bool {
        self.conditionals.last().is_some_and(|block| block.skip_block || block.skip_group)
    }

    fn skip_directive(&mut self, token: &mut Token, env: &mut Env<'_>) {
        while !token.ends_directive() {
            *token = self.next(env);
        }
    }

    fn unexpected(token: &Token, env: &mut Env<'_>) {
        env.diagnostics.error(token.loc, "unexpected token", &token.text);
    }

    fn directive(&mut self, env: &mut Env<'_>) -> Token {
        let mut token = self.next(env);
        if token.ends_directive() {
            return token;
        }
        let directive = Directive::parse(&token);
        if !self.handled_version && !matches!(directive, Some(Directive::Version)) {
            self.handle_version(token.loc, env);
        }
        if self.skipping() && !directive.is_some_and(Directive::is_conditional) {
            self.skip_directive(&mut token, env);
            return token;
        }
        match directive {
            None => env.diagnostics.error(token.loc, "invalid directive name", &token.text),
            Some(Directive::Define) => self.define(&mut token, env),
            Some(Directive::Undef) => self.undefine(&mut token, env),
            Some(Directive::If | Directive::Ifdef | Directive::Ifndef) => self.open_conditional(&mut token, directive, env),
            Some(Directive::Else) => self.otherwise(&mut token, env),
            Some(Directive::Elif) => self.otherwise_if(&mut token, env),
            Some(Directive::Endif) => self.end_conditional(&mut token, env),
            Some(Directive::Error) => self.error(&mut token, env),
            Some(Directive::Pragma) => self.pragma(&mut token, env),
            Some(Directive::Extension) => self.extension(&mut token, env),
            Some(Directive::Version) => self.declare_version(&mut token, env),
            Some(Directive::Line) => self.line(&mut token, env),
        }
        self.skip_directive(&mut token, env);
        if token.kind == Kind::Eof {
            env.diagnostics.warning(token.loc, "unexpected end of file found in directive", &token.text);
        }
        token
    }

    fn define(&mut self, token: &mut Token, env: &mut Env<'_>) {
        *token = self.next(env);
        if token.kind != Kind::Identifier {
            return Self::unexpected(token, env);
        }
        if env.macros.get(&token.text).is_some_and(|definition| definition.predefined) {
            return env.diagnostics.error(token.loc, "predefined macro redefined", &token.text);
        }
        if token.text == "defined" || token.text.starts_with("GL_") {
            return env.diagnostics.error(token.loc, "macro name is reserved", &token.text);
        }
        if token.text.contains("__") {
            env.diagnostics.warning(
                token.loc,
                "macro name with a double underscore is reserved - unintented behavior is possible",
                &token.text,
            );
        }
        let name = token.text.clone();
        let mut shape = Shape::Object;
        *token = self.next(env);
        if token.is(Punct::LeftParen) && !token.leading_space {
            let mut parameters = Vec::new();
            loop {
                *token = self.next(env);
                if token.kind != Kind::Identifier {
                    break;
                }
                if parameters.contains(&token.text) {
                    return env.diagnostics.error(token.loc, "duplicate macro parameter name", &token.text);
                }
                parameters.push(token.text.clone());
                *token = self.next(env);
                if !token.is(Punct::Comma) {
                    break;
                }
            }
            if !token.is(Punct::RightParen) {
                return Self::unexpected(token, env);
            }
            *token = self.next(env);
            shape = Shape::Function(parameters);
        }
        let mut body = Vec::new();
        while !token.ends_directive() {
            body.push(Token { loc: Loc::default(), ..token.clone() });
            *token = self.next(env);
        }
        if let Some(first) = body.first_mut() {
            first.leading_space = false;
        }
        let definition = Macro::new(name, shape, body, false);
        if env.macros.get(&definition.name).is_some_and(|previous| !definition.redefines_identically(previous)) {
            return env.diagnostics.error(token.loc, "macro redefined", &definition.name);
        }
        env.macros.entry(definition.name.clone()).or_insert_with(|| Rc::new(definition));
    }

    fn undefine(&mut self, token: &mut Token, env: &mut Env<'_>) {
        *token = self.next(env);
        if token.kind != Kind::Identifier {
            return Self::unexpected(token, env);
        }
        if let Some(definition) = env.macros.get(&token.text) {
            if definition.predefined {
                return env.diagnostics.error(token.loc, "predefined macro undefined", &token.text);
            }
            if definition.expansions.get() > 0 {
                return env.diagnostics.error(token.loc, "macro undefined while being invoked", &token.text);
            }
            env.macros.remove(&token.text);
        }
        *token = self.next(env);
        if !token.ends_directive() {
            Self::unexpected(token, env);
            self.skip_directive(token, env);
        }
    }

    fn unexpected_after_condition(&mut self, token: &mut Token, env: &mut Env<'_>) {
        if !token.ends_directive() {
            env.diagnostics.error(token.loc, "unexpected token after conditional expression", &token.text);
            self.skip_directive(token, env);
        }
    }

    fn condition(&mut self, token: &mut Token, env: &mut Env<'_>) -> bool {
        let mut expander = Expander::new(Defined::Operator);
        let value = {
            let mut evaluation =
                Evaluation::new(&mut expander, &mut self.scanner, Operand::Condition, token.clone());
            evaluation.advance(env);
            let value = evaluation.run(env);
            *token = evaluation.token;
            value
        };
        drop(expander);
        self.unexpected_after_condition(token, env);
        value.is_some_and(|value| value != 0)
    }

    fn defined(&mut self, token: &mut Token, env: &mut Env<'_>) -> Option<bool> {
        *token = self.next(env);
        if token.kind != Kind::Identifier {
            Self::unexpected(token, env);
            self.skip_directive(token, env);
            return None;
        }
        let defined = env.macros.contains_key(&token.text);
        *token = self.next(env);
        self.unexpected_after_condition(token, env);
        Some(defined)
    }

    fn open_conditional(&mut self, token: &mut Token, directive: Option<Directive>, env: &mut Env<'_>) {
        let mut block = Conditional {
            name: token.text.clone(),
            loc: token.loc,
            skip_block: false,
            skip_group: false,
            found_valid_group: false,
            found_else: false,
        };
        if self.skipping() {
            self.skip_directive(token, env);
            block.skip_block = true;
        } else {
            let holds = match directive {
                Some(Directive::Ifdef) => self.defined(token, env) == Some(true),
                // A malformed #ifndef counts as naming an undefined macro.
                Some(Directive::Ifndef) => self.defined(token, env) != Some(true),
                _ => self.condition(token, env),
            };
            block.skip_group = !holds;
            block.found_valid_group = holds;
        }
        self.conditionals.push(block);
    }

    fn otherwise(&mut self, token: &mut Token, env: &mut Env<'_>) {
        let Some(block) = self.conditionals.last_mut() else {
            env.diagnostics.error(token.loc, "unexpected #else found without a matching #if", &token.text);
            return self.skip_directive(token, env);
        };
        if block.skip_block {
            return self.skip_directive(token, env);
        }
        if block.found_else {
            env.diagnostics.error(token.loc, "unexpected #else found after another #else", &token.text);
            return self.skip_directive(token, env);
        }
        block.found_else = true;
        block.skip_group = block.found_valid_group;
        block.found_valid_group = true;
        *token = self.next(env);
        self.unexpected_after_condition(token, env);
    }

    fn otherwise_if(&mut self, token: &mut Token, env: &mut Env<'_>) {
        let Some(block) = self.conditionals.last_mut() else {
            env.diagnostics.error(token.loc, "unexpected #elif found without a matching #if", &token.text);
            return self.skip_directive(token, env);
        };
        if block.skip_block {
            return self.skip_directive(token, env);
        }
        if block.found_else {
            env.diagnostics.error(token.loc, "unexpected #elif found after #else", &token.text);
            return self.skip_directive(token, env);
        }
        if block.found_valid_group {
            block.skip_group = true;
            return self.skip_directive(token, env);
        }
        let holds = self.condition(token, env);
        if let Some(block) = self.conditionals.last_mut() {
            block.skip_group = !holds;
            block.found_valid_group = holds;
        }
    }

    fn end_conditional(&mut self, token: &mut Token, env: &mut Env<'_>) {
        if self.conditionals.pop().is_none() {
            env.diagnostics.error(token.loc, "unexpected #endif found without a matching #if", &token.text);
            return self.skip_directive(token, env);
        }
        *token = self.next(env);
        self.unexpected_after_condition(token, env);
    }

    fn error(&mut self, token: &mut Token, env: &mut Env<'_>) {
        let mut message = String::new();
        *token = self.next(env);
        while !token.ends_directive() {
            if token.leading_space {
                message.push(' ');
            }
            message.push_str(&token.text);
            *token = self.next(env);
        }
        env.diagnostics.error(token.loc, &message, "");
    }

    fn pragma(&mut self, token: &mut Token, env: &mut Env<'_>) {
        *token = self.next(env);
        let standard = token.text == "STDGL";
        if standard {
            *token = self.next(env);
        }
        let mut name = String::new();
        let mut value = String::new();
        let mut valid = true;
        let mut count = 0;
        while !token.ends_directive() {
            match count {
                0 => {
                    name.clone_from(&token.text);
                    valid &= token.kind == Kind::Identifier;
                }
                1 => valid &= token.is(Punct::LeftParen),
                2 => {
                    value.clone_from(&token.text);
                    valid &= token.kind == Kind::Identifier;
                }
                3 => valid &= token.is(Punct::RightParen),
                _ => valid = false,
            }
            count += 1;
            *token = self.next(env);
        }
        if !valid || !matches!(count, 0 | 1 | 4) {
            return env.diagnostics.warning(token.loc, "unrecognized pragma", &name);
        }
        if count == 0 {
            return;
        }
        if standard {
            self.settings.invariant_all |= name == "invariant" && value == "all";
        } else if name != "optimize" && name != "debug" {
            env.diagnostics.warning(token.loc, "unrecognized pragma", &name);
        } else if value != "on" && value != "off" {
            env.diagnostics.error(token.loc, "invalid pragma value - 'on' or 'off' expected", &value);
        }
    }

    fn extension(&mut self, token: &mut Token, env: &mut Env<'_>) {
        let mut name = String::new();
        let mut behavior = String::new();
        let mut valid = true;
        let mut count = 0;
        *token = self.next(env);
        while !token.ends_directive() {
            let problem = match count {
                0 => (token.kind != Kind::Identifier).then_some("invalid extension name"),
                1 => (!token.is(Punct::Colon)).then_some("unexpected token"),
                2 => (token.kind != Kind::Identifier).then_some("invalid extension behavior"),
                _ => Some("unexpected token"),
            };
            if valid && let Some(problem) = problem {
                env.diagnostics.error(token.loc, problem, &token.text);
                valid = false;
            }
            if valid && count == 0 {
                name.clone_from(&token.text);
            }
            if valid && count == 2 {
                behavior.clone_from(&token.text);
            }
            count += 1;
            *token = self.next(env);
        }
        if valid && count != 3 {
            env.diagnostics.error(token.loc, "invalid extension directive", &token.text);
            valid = false;
        }
        if valid && self.seen_token {
            if behavior == "disable" {
                env.diagnostics.error(
                    token.loc,
                    "extension directive with disable behavior must occur before any non-preprocessor tokens",
                    &token.text,
                );
                valid = false;
            } else {
                env.diagnostics.warning(
                    token.loc,
                    "extension directive should occur before any non-preprocessor tokens",
                    &token.text,
                );
            }
        }
        if valid {
            self.apply_extension(token.loc, &name, &behavior, env);
        }
    }

    fn apply_extension(&mut self, loc: Loc, name: &str, behavior: &str, env: &mut Env<'_>) {
        let Some(behavior) = Behavior::parse(behavior) else {
            return env.diagnostics.error(loc, "behavior invalid", name);
        };
        if name == "all" {
            match behavior {
                Behavior::Require => env.diagnostics.error(loc, "extension cannot have 'require' behavior", name),
                Behavior::Enable => env.diagnostics.error(loc, "extension cannot have 'enable' behavior", name),
                Behavior::Warn | Behavior::Disable | Behavior::Undeclared => self.settings.external_image = behavior,
            }
        } else if name == EXTERNAL_IMAGE_EXTENSION && self.version == 100 {
            self.settings.external_image = behavior;
        } else if behavior == Behavior::Require {
            env.diagnostics.error(loc, "extension is not supported", name);
        } else {
            env.diagnostics.warning(loc, "extension is not supported", name);
        }
    }

    fn declare_version(&mut self, token: &mut Token, env: &mut Env<'_>) {
        if self.past_first_statement {
            env.diagnostics.error(
                token.loc,
                "#version directive must occur before anything else, except for comments and white space",
                &token.text,
            );
            return self.skip_directive(token, env);
        }
        let mut version = 0;
        let mut valid = true;
        let mut profile_expected = false;
        let mut complete = false;
        *token = self.next(env);
        while valid && !token.ends_directive() {
            if complete {
                Self::unexpected(token, env);
                valid = false;
            } else if profile_expected {
                if token.kind != Kind::Identifier || token.text != "es" {
                    env.diagnostics.error(token.loc, "invalid version directive", &token.text);
                    valid = false;
                }
                complete = true;
            } else if token.kind != Kind::Int {
                env.diagnostics.error(token.loc, "invalid version number", &token.text);
                valid = false;
            } else if let Some(value) = integer_value(&token.text).filter(|&v| i32::try_from(v).is_ok()) {
                version = value;
                profile_expected = version >= 300;
                complete = !profile_expected;
            } else {
                env.diagnostics.error(token.loc, "integer overflow", &token.text);
                valid = false;
            }
            *token = self.next(env);
        }
        if valid && !complete {
            env.diagnostics.error(token.loc, "invalid version directive", &token.text);
            valid = false;
        }
        if valid && version >= 300 && token.loc.line > 1 {
            env.diagnostics.error(
                token.loc,
                "#version directive must occur on the first line of the shader",
                &token.text,
            );
            valid = false;
        }
        if valid {
            self.version = version;
            self.handle_version(token.loc, env);
        }
    }

    fn handle_version(&mut self, loc: Loc, env: &mut Env<'_>) {
        super::predefine(env.macros, "__VERSION__", self.version);
        match self.version {
            100 => super::predefine(env.macros, EXTERNAL_IMAGE_EXTENSION, 1),
            300 | 310 | 320 => {
                if !self.settings.rejected_version {
                    env.diagnostics.error(loc, &format!("unsupported shader version {}", self.version), "");
                    self.settings.rejected_version = true;
                }
            }
            other => env.diagnostics.error(loc, "client/version number not supported", &other.to_string()),
        }
        self.handled_version = true;
    }

    fn line(&mut self, token: &mut Token, env: &mut Env<'_>) {
        let mut expander = Expander::new(Defined::Identifier);
        let mut valid = true;
        let mut line = 0;
        let mut file = None;
        *token = expander.lex(&mut self.scanner, env);
        if token.ends_directive() {
            env.diagnostics.error(token.loc, "invalid line directive", &token.text);
            valid = false;
        } else {
            let mut evaluation = Evaluation::new(&mut expander, &mut self.scanner, Operand::LineNumber, token.clone());
            line = evaluation.preset(env).unwrap_or(0);
            if !evaluation.token.ends_directive() && evaluation.valid {
                evaluation.operand = Operand::FileNumber;
                file = Some(evaluation.preset(env).unwrap_or(0));
            }
            valid &= evaluation.valid;
            *token = evaluation.token;
            drop(expander);
            if !token.ends_directive() {
                if valid {
                    Self::unexpected(token, env);
                    valid = false;
                }
                self.skip_directive(token, env);
            }
        }
        if valid {
            self.scanner.set_line(line);
            if let Some(file) = file {
                self.scanner.set_file(file);
            }
        }
    }
}

impl Source for DirectiveParser {
    fn lex(&mut self, env: &mut Env<'_>) -> Token {
        let token = loop {
            let mut token = self.next(env);
            if token.kind == Kind::Hash {
                token = self.directive(env);
                self.past_first_statement = true;
            } else if !token.ends_directive() && !self.skipping() {
                self.seen_token = true;
                if !self.handled_version {
                    self.handle_version(token.loc, env);
                }
            }
            if token.kind == Kind::Eof {
                if let Some(block) = self.conditionals.last() {
                    env.diagnostics.error(block.loc, "unexpected end of file found in conditional block", &block.name);
                }
                break token;
            }
            if !self.skipping() && token.kind != Kind::Newline {
                break token;
            }
        };
        self.past_first_statement = true;
        token
    }
}
