use super::super::diagnostics::Diagnostics;
use super::super::diagnostics::Loc;
use super::expand::{Env, Source};
use super::token::Kind;
use super::token::Punct;
use super::token::Token;

const MAX_TOKEN_SIZE: usize = 256;

pub(super) struct Scanner {
    /// The source with line continuations removed.
    text: Vec<u8>,
    /// Offsets into `text` at which a line continuation was removed.
    continuations: Vec<usize>,
    next_continuation: usize,
    pos: usize,
    line: i32,
    file: i32,
    line_start: bool,
}

impl Source for Scanner {
    fn lex(&mut self, env: &mut Env<'_>) -> Token {
        self.lex(env.diagnostics)
    }
}

impl Scanner {
    pub(super) fn new(source: &str) -> Self {
        // Blink replaces non-ASCII code units before ANGLE sees them, and ANGLE takes a C string.
        let mut bytes = Vec::with_capacity(source.len());
        for c in source.chars().take_while(|&c| c != '\0') {
            if c.is_ascii() {
                bytes.push(c as u8);
            } else {
                bytes.extend(std::iter::repeat_n(b'?', c.len_utf16()));
            }
        }
        let mut text = Vec::with_capacity(bytes.len());
        let mut continuations = Vec::new();
        let mut rest = bytes.as_slice();
        loop {
            match rest {
                [b'\\', b'\r', b'\n', tail @ ..] | [b'\\', b'\n' | b'\r', tail @ ..] => {
                    continuations.push(text.len());
                    rest = tail;
                }
                [byte, tail @ ..] => {
                    text.push(*byte);
                    rest = tail;
                }
                [] => break,
            }
        }
        Self { text, continuations, next_continuation: 0, pos: 0, line: 1, file: 0, line_start: true }
    }

    pub(super) fn set_line(&mut self, line: i32) {
        self.line = line;
    }

    pub(super) fn set_file(&mut self, file: i32) {
        self.file = file;
    }

    fn byte(&self, offset: usize) -> u8 {
        self.text.get(self.pos + offset).copied().unwrap_or(0)
    }

    fn here(&mut self) -> Loc {
        while self.continuations.get(self.next_continuation).is_some_and(|&at| at <= self.pos) {
            self.next_continuation += 1;
            self.line = self.line.saturating_add(1);
        }
        Loc { file: self.file, line: self.line }
    }

    fn newline_length(&self) -> usize {
        match (self.byte(0), self.byte(1)) {
            (b'\r', b'\n') => 2,
            (b'\r' | b'\n', _) => 1,
            _ => 0,
        }
    }

    /// Skip blanks and comments, reporting whether any were present.
    fn skip_blank(&mut self, diagnostics: &mut Diagnostics) -> bool {
        let mut skipped = false;
        loop {
            match (self.byte(0), self.byte(1)) {
                (b' ' | b'\t' | 0x0b | 0x0c, _) => self.pos += 1,
                (b'/', b'/') => {
                    while self.pos < self.text.len() && self.newline_length() == 0 {
                        self.pos += 1;
                    }
                }
                (b'/', b'*') => {
                    self.pos += 2;
                    loop {
                        if self.pos >= self.text.len() {
                            let loc = self.here();
                            diagnostics.error(loc, "unexpected end of file found in comment", "EOF while in a comment");
                            return skipped;
                        }
                        if self.byte(0) == b'*' && self.byte(1) == b'/' {
                            self.pos += 2;
                            break;
                        }
                        let newline = self.newline_length();
                        if newline == 0 {
                            self.pos += 1;
                        } else {
                            self.pos += newline;
                            self.line = self.line.saturating_add(1);
                        }
                    }
                }
                _ => return skipped,
            }
            skipped = true;
        }
    }

    fn run(&self, mut from: usize, accept: impl Fn(u8) -> bool) -> usize {
        while self.text.get(self.pos + from).copied().is_some_and(&accept) {
            from += 1;
        }
        from
    }

    fn integer_length(&self) -> usize {
        let digits = match (self.byte(0), self.byte(1)) {
            (b'0', b'x' | b'X') if self.byte(2).is_ascii_hexdigit() => self.run(2, |b| b.is_ascii_hexdigit()),
            (b'0', _) => self.run(1, |b| (b'0'..=b'7').contains(&b)),
            (b'1'..=b'9', _) => self.run(1, |b| b.is_ascii_digit()),
            _ => return 0,
        };
        let suffixed = |length: usize| length + usize::from(matches!(self.byte(length), b'u' | b'U'));
        suffixed(suffixed(digits))
    }

    fn exponent_length(&self, from: usize) -> usize {
        if !matches!(self.byte(from), b'e' | b'E') {
            return 0;
        }
        let digits = from + 1 + usize::from(matches!(self.byte(from + 1), b'+' | b'-'));
        if !self.byte(digits).is_ascii_digit() {
            return 0;
        }
        self.run(digits, |b| b.is_ascii_digit()) - from
    }

    fn float_length(&self) -> usize {
        let whole = self.run(0, |b| b.is_ascii_digit());
        let mut length = if self.byte(whole) == b'.' {
            let end = self.run(whole + 1, |b| b.is_ascii_digit());
            if whole == 0 && end == whole + 1 {
                return 0;
            }
            end + self.exponent_length(end)
        } else {
            let exponent = self.exponent_length(whole);
            if whole == 0 || exponent == 0 {
                return 0;
            }
            whole + exponent
        };
        length += usize::from(matches!(self.byte(length), b'f' | b'F'));
        length
    }

    fn word_length(&mut self) -> (Kind, usize) {
        let first = self.byte(0);
        if first.is_ascii_alphabetic() || first == b'_' {
            return (Kind::Identifier, self.run(1, |b| b.is_ascii_alphanumeric() || b == b'_'));
        }
        if first.is_ascii_digit() || (first == b'.' && self.byte(1).is_ascii_digit()) {
            let start = usize::from(first == b'.');
            let number = self.run(start, |b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.');
            let integer = self.integer_length();
            let float = self.float_length();
            return if integer >= float && integer >= number {
                (Kind::Int, integer)
            } else if float >= number {
                (Kind::Float, float)
            } else {
                (Kind::BadNumber, number)
            };
        }
        if first == b'#' {
            return (if self.line_start { Kind::Hash } else { Kind::Other }, 1);
        }
        let rest = &self.text[self.pos..];
        Punct::SPELLINGS
            .iter()
            .find(|(spelling, _)| rest.starts_with(spelling.as_bytes()))
            .map_or((Kind::Other, 1), |&(spelling, punct)| (Kind::Punct(punct), spelling.len()))
    }

    pub(super) fn lex(&mut self, diagnostics: &mut Diagnostics) -> Token {
        let leading_space = self.skip_blank(diagnostics);
        if self.pos >= self.text.len() {
            let loc = self.here();
            return Token::eof(loc);
        }
        let newline = self.newline_length();
        let (kind, length) = if newline == 0 { self.word_length() } else { (Kind::Newline, newline) };
        let mut text = if newline == 0 {
            String::from_utf8_lossy(&self.text[self.pos..self.pos + length]).into_owned()
        } else {
            "\n".to_owned()
        };
        // The generated lexer has read one character past the token when it takes the line number.
        self.pos += length;
        let loc = self.here();
        if newline != 0 {
            self.line = self.line.saturating_add(1);
        }
        self.line_start = kind == Kind::Newline;
        if text.len() > MAX_TOKEN_SIZE {
            diagnostics.error(loc, "token too long", &text);
            text.truncate(MAX_TOKEN_SIZE);
        }
        Token { kind, text, loc, leading_space, expansion_disabled: false }
    }
}
