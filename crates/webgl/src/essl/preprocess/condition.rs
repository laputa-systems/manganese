use super::expand::Env;
use super::expand::Expander;
use super::expand::Source;
use super::token::Kind;
use super::token::Punct;
use super::token::Token;
use super::token::integer_value;

/// How an identifier left after macro expansion is reported.
#[derive(Clone, Copy)]
pub(super) enum Operand {
    Condition,
    LineNumber,
    FileNumber,
}

impl Operand {
    fn unexpected_identifier(self) -> &'static str {
        match self {
            Self::Condition => "unexpected token after conditional expression",
            Self::LineNumber => "invalid line number",
            Self::FileNumber => "invalid file number",
        }
    }
}

/// The failure has already been reported.
struct SyntaxError;

const MAX_CONDITION_DEPTH: usize = 256;
const MAX_CONDITION_TOKENS: usize = 4_194_304;

/// An integer expression in a directive. `token` holds the first token past the expression.
pub(super) struct Evaluation<'a, S> {
    pub expander: &'a mut Expander,
    pub source: &'a mut S,
    pub operand: Operand,
    pub token: Token,
    pub valid: bool,
    ignoring: u32,
    remaining_tokens: usize,
    budget_exceeded: bool,
}

impl<'a, S: Source> Evaluation<'a, S> {
    pub(super) fn new(expander: &'a mut Expander, source: &'a mut S, operand: Operand, token: Token) -> Self {
        Self {
            expander,
            source,
            operand,
            token,
            valid: true,
            ignoring: 0,
            remaining_tokens: MAX_CONDITION_TOKENS,
            budget_exceeded: false,
        }
    }

    pub(super) fn advance(&mut self, env: &mut Env<'_>) {
        if self.budget_exceeded || *env.budget_exceeded || env.diagnostics.capped() {
            self.budget_exceeded = true;
            self.valid = false;
            self.token = Token::eof(self.token.loc);
            return;
        }
        if self.remaining_tokens == 0 {
            self.budget_exceeded = true;
            self.valid = false;
            while !self.token.ends_directive() {
                self.token = self.source.lex(env);
            }
            return;
        }
        self.remaining_tokens -= 1;
        let prev_loc = self.token.loc;
        self.token = self.expander.lex(self.source, env);
        if *env.budget_exceeded {
            self.budget_exceeded = true;
            self.valid = false;
            self.token = self.source.lex(env);
            while !self.token.ends_directive() {
                self.token = self.source.lex(env);
            }
            self.token.loc = prev_loc;
            return;
        }
        self.observe(env);
    }

    /// Report what the expression lexer reports as soon as it reads `token`.
    fn observe(&mut self, env: &mut Env<'_>) {
        if self.token.kind != Kind::Int {
            return;
        }
        let fits = integer_value(&self.token.text).is_some_and(|value| {
            matches!(self.operand, Operand::Condition) || i32::try_from(value).is_ok()
        });
        if !fits {
            env.diagnostics.error(self.token.loc, "integer overflow", &self.token.text);
            self.valid = false;
        }
    }

    /// Evaluate starting at the current token. `None` follows a syntax error.
    pub(super) fn run(&mut self, env: &mut Env<'_>) -> Option<i32> {
        match self.binary(1, 0, env) {
            Ok(value) => Some(value),
            Err(SyntaxError) => {
                if self.budget_exceeded {
                    env.diagnostics.error(self.token.loc, "preprocessor conditional token limit exceeded", "");
                } else {
                    env.diagnostics.error(self.token.loc, "invalid expression", "syntax error");
                }
                None
            }
        }
    }

    /// Start with an already lexed token.
    pub(super) fn preset(&mut self, env: &mut Env<'_>) -> Option<i32> {
        self.observe(env);
        self.run(env)
    }

    fn precedence(&self) -> Option<(u8, Punct)> {
        let Kind::Punct(punct) = self.token.kind else { return None };
        let level = match punct {
            Punct::Or => 1,
            Punct::And => 2,
            Punct::Pipe => 3,
            Punct::Caret => 4,
            Punct::Ampersand => 5,
            Punct::Equal | Punct::NotEqual => 6,
            Punct::Less | Punct::Greater | Punct::LessEqual | Punct::GreaterEqual => 7,
            Punct::ShiftLeft | Punct::ShiftRight => 8,
            Punct::Plus | Punct::Minus => 9,
            Punct::Star | Punct::Slash | Punct::Percent => 10,
            _ => return None,
        };
        Some((level, punct))
    }

    fn binary(&mut self, minimum: u8, depth: usize, env: &mut Env<'_>) -> Result<i32, SyntaxError> {
        if self.budget_exceeded {
            return Err(SyntaxError);
        }
        let mut left = self.unary(depth, env)?;
        while let Some((level, punct)) = self.precedence() {
            if self.budget_exceeded {
                return Err(SyntaxError);
            }
            if level < minimum {
                break;
            }
            let short_circuit = match punct {
                Punct::Or => left != 0,
                Punct::And => left == 0,
                _ => false,
            };
            self.ignoring += u32::from(short_circuit);
            self.advance(env);
            let right = self.binary(level + 1, depth + 1, env)?;
            self.ignoring -= u32::from(short_circuit);
            left = self.apply(punct, left, right, env);
        }
        Ok(left)
    }

    fn apply(&mut self, punct: Punct, left: i32, right: i32, env: &mut Env<'_>) -> i32 {
        match punct {
            Punct::Or => i32::from(left != 0 || right != 0),
            Punct::And => i32::from(left != 0 && right != 0),
            Punct::Pipe => left | right,
            Punct::Caret => left ^ right,
            Punct::Ampersand => left & right,
            Punct::Equal => i32::from(left == right),
            Punct::NotEqual => i32::from(left != right),
            Punct::Less => i32::from(left < right),
            Punct::Greater => i32::from(left > right),
            Punct::LessEqual => i32::from(left <= right),
            Punct::GreaterEqual => i32::from(left >= right),
            Punct::Plus => left.wrapping_add(right),
            Punct::Minus => left.wrapping_sub(right),
            Punct::Star => left.wrapping_mul(right),
            Punct::ShiftLeft | Punct::ShiftRight => {
                let Some(shift) = u32::try_from(right).ok().filter(|&shift| shift <= 31) else {
                    let operator = if punct == Punct::ShiftLeft { "<<" } else { ">>" };
                    self.arithmetic_error("shift exponent is negative or undefined", left, operator, right, env);
                    return 0;
                };
                match punct {
                    Punct::ShiftLeft => (left.cast_unsigned() << shift).cast_signed(),
                    _ if left < 0 => (left.cast_unsigned() >> shift).cast_signed(),
                    _ => left >> shift,
                }
            }
            Punct::Slash | Punct::Percent => {
                if right == 0 {
                    let operator = if punct == Punct::Slash { "/" } else { "%" };
                    self.arithmetic_error("division by zero", left, operator, right, env);
                    0
                } else if punct == Punct::Slash {
                    left.checked_div(right).unwrap_or(i32::MAX)
                } else {
                    left.checked_rem(right).unwrap_or(0)
                }
            }
            _ => unreachable!("not a binary operator"),
        }
    }

    fn arithmetic_error(&mut self, reason: &str, left: i32, operator: &str, right: i32, env: &mut Env<'_>) {
        if self.ignoring == 0 {
            env.diagnostics.error(self.token.loc, reason, &format!("{left} {operator} {right}"));
            self.valid = false;
        }
    }

    fn unary(&mut self, depth: usize, env: &mut Env<'_>) -> Result<i32, SyntaxError> {
        if depth > MAX_CONDITION_DEPTH || self.budget_exceeded { return Err(SyntaxError); }
        match self.token.kind {
            Kind::Int => {
                let value = integer_value(&self.token.text).map_or(0, u32::cast_signed);
                self.advance(env);
                Ok(value)
            }
            Kind::Identifier => {
                if self.ignoring == 0 {
                    let reason = self.operand.unexpected_identifier();
                    env.diagnostics.error(self.token.loc, reason, &self.token.text);
                    self.valid = false;
                }
                self.advance(env);
                Ok(-1)
            }
            Kind::Punct(punct @ (Punct::Bang | Punct::Tilde | Punct::Minus | Punct::Plus)) => {
                self.advance(env);
                let value = self.unary(depth + 1, env)?;
                Ok(match punct {
                    Punct::Bang => i32::from(value == 0),
                    Punct::Tilde => !value,
                    Punct::Minus => value.wrapping_neg(),
                    _ => value,
                })
            }
            Kind::Punct(Punct::LeftParen) => {
                self.advance(env);
                let value = self.binary(1, depth + 1, env)?;
                if !self.token.is(Punct::RightParen) {
                    return Err(SyntaxError);
                }
                self.advance(env);
                Ok(value)
            }
            _ => Err(SyntaxError),
        }
    }
}
