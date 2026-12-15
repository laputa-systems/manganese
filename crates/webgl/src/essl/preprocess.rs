mod condition;
mod directive;
mod expand;
mod scanner;
mod token;

pub(crate) use token::Kind;
pub(crate) use token::Token;
pub(crate) use token::integer_value;

use super::diagnostics::Diagnostics;
use super::diagnostics::Loc;
use directive::DirectiveParser;
use expand::Defined;
use expand::Env;
use expand::Expander;
use expand::Macro;
use expand::Macros;
use expand::Shape;
use scanner::Scanner;
use std::rc::Rc;

/// The behavior a shader has given an extension.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) enum Behavior {
    Require,
    Enable,
    Warn,
    Disable,
    #[default]
    Undeclared,
}

impl Behavior {
    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "require" => Self::Require,
            "enable" => Self::Enable,
            "warn" => Self::Warn,
            "disable" => Self::Disable,
            _ => return None,
        })
    }
}

fn predefine(macros: &mut Macros, name: &str, value: u32) {
    let body = vec![Token {
        kind: Kind::Int,
        text: value.to_string(),
        loc: Loc::default(),
        leading_space: false,
        expansion_disabled: false,
    }];
    macros.insert(name.to_owned(), Rc::new(Macro::new(name.to_owned(), Shape::Object, body, true)));
}

const MAX_PREPROCESS_WORK: usize = 1_000_000;

pub(crate) struct Preprocessor {
    directives: DirectiveParser,
    expander: Expander,
    macros: Macros,
    delivered: bool,
    work_remaining: usize,
    budget_exceeded: bool,
}

impl Preprocessor {
    pub(crate) fn new(source: &str) -> Self {
        let mut macros = Macros::new();
        for (name, value) in [("__LINE__", 0), ("__FILE__", 0), ("GL_ES", 1), ("GL_FRAGMENT_PRECISION_HIGH", 1)] {
            predefine(&mut macros, name, value);
        }
        Self {
            directives: DirectiveParser::new(Scanner::new(source)),
            expander: Expander::new(Defined::Identifier),
            macros,
            delivered: false,
            work_remaining: MAX_PREPROCESS_WORK,
            budget_exceeded: false,
        }
    }

    /// Whether `#pragma STDGL invariant(all)` was seen in this shader.
    pub(crate) fn invariant_all(&self) -> bool {
        self.directives.settings.invariant_all
    }

    pub(crate) fn budget_exceeded(&self) -> bool {
        self.budget_exceeded
    }

    /// The next token the grammar sees.
    pub(crate) fn next(&mut self, diagnostics: &mut Diagnostics) -> Token {
        loop {
            if self.budget_exceeded || diagnostics.capped() {
                return Token::eof(Loc::default());
            }
            let mut env = Env {
                macros: &mut self.macros,
                diagnostics,
                work_remaining: &mut self.work_remaining,
                budget_exceeded: &mut self.budget_exceeded,
            };
            let mut token = self.expander.lex(&mut self.directives, &mut env);
            if self.budget_exceeded {
                if !diagnostics.failed() {
                    diagnostics.error(token.loc, "out of memory", &token.text);
                }
                return Token::eof(Loc::default());
            }
            if diagnostics.capped() {
                return Token::eof(Loc::default());
            }
            // ANGLE stops the stream after refusing the version, and its end has no position.
            if self.directives.settings.rejected_version {
                return Token::eof(Loc::default());
            }
            match token.kind {
                Kind::BadNumber => diagnostics.error(token.loc, "invalid number", &token.text),
                Kind::Other => diagnostics.error(token.loc, "invalid character", &token.text),
                Kind::Eof => {
                    // With nothing before it, ANGLE places the end in a second source string.
                    if !self.delivered {
                        token.loc = Loc { file: 1, line: 1 };
                    }
                    return token;
                }
                _ => {
                    self.delivered = true;
                    return token;
                }
            }
        }
    }
}
