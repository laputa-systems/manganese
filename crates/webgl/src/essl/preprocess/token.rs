use super::super::diagnostics::Loc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Punct {
    LeftBracket,
    RightBracket,
    Less,
    Greater,
    LeftParen,
    RightParen,
    LeftBrace,
    RightBrace,
    Dot,
    Plus,
    Minus,
    Slash,
    Star,
    Percent,
    Caret,
    Pipe,
    Ampersand,
    Tilde,
    Assign,
    Bang,
    Colon,
    Semicolon,
    Comma,
    Question,
    Increment,
    Decrement,
    ShiftLeft,
    ShiftRight,
    LessEqual,
    GreaterEqual,
    Equal,
    NotEqual,
    And,
    Xor,
    Or,
    AddAssign,
    SubAssign,
    MulAssign,
    DivAssign,
    ModAssign,
    ShiftLeftAssign,
    ShiftRightAssign,
    AndAssign,
    XorAssign,
    OrAssign,
}

impl Punct {
    /// Longest spellings come first so that the first prefix match wins.
    pub(super) const SPELLINGS: [(&'static str, Self); 45] = [
        ("<<=", Self::ShiftLeftAssign),
        (">>=", Self::ShiftRightAssign),
        ("++", Self::Increment),
        ("--", Self::Decrement),
        ("<<", Self::ShiftLeft),
        (">>", Self::ShiftRight),
        ("<=", Self::LessEqual),
        (">=", Self::GreaterEqual),
        ("==", Self::Equal),
        ("!=", Self::NotEqual),
        ("&&", Self::And),
        ("^^", Self::Xor),
        ("||", Self::Or),
        ("+=", Self::AddAssign),
        ("-=", Self::SubAssign),
        ("*=", Self::MulAssign),
        ("/=", Self::DivAssign),
        ("%=", Self::ModAssign),
        ("&=", Self::AndAssign),
        ("^=", Self::XorAssign),
        ("|=", Self::OrAssign),
        ("[", Self::LeftBracket),
        ("]", Self::RightBracket),
        ("<", Self::Less),
        (">", Self::Greater),
        ("(", Self::LeftParen),
        (")", Self::RightParen),
        ("{", Self::LeftBrace),
        ("}", Self::RightBrace),
        (".", Self::Dot),
        ("+", Self::Plus),
        ("-", Self::Minus),
        ("/", Self::Slash),
        ("*", Self::Star),
        ("%", Self::Percent),
        ("^", Self::Caret),
        ("|", Self::Pipe),
        ("&", Self::Ampersand),
        ("~", Self::Tilde),
        ("=", Self::Assign),
        ("!", Self::Bang),
        (":", Self::Colon),
        (";", Self::Semicolon),
        (",", Self::Comma),
        ("?", Self::Question),
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Identifier,
    Int,
    Float,
    /// A number-like spelling that is neither an integer nor a float constant.
    BadNumber,
    /// A character outside the language.
    Other,
    Hash,
    Punct(Punct),
    Newline,
    Eof,
}

#[derive(Clone, Debug)]
pub(crate) struct Token {
    pub kind: Kind,
    pub text: String,
    pub loc: Loc,
    pub leading_space: bool,
    pub(super) expansion_disabled: bool,
}

impl Token {
    pub(crate) fn eof(loc: Loc) -> Self {
        Self { kind: Kind::Eof, text: String::new(), loc, leading_space: false, expansion_disabled: false }
    }

    pub(super) fn ends_directive(&self) -> bool {
        matches!(self.kind, Kind::Newline | Kind::Eof)
    }

    pub(super) fn is(&self, punct: Punct) -> bool {
        self.kind == Kind::Punct(punct)
    }
}

/// The value of an integer spelling, if it fits in 32 bits.
pub(crate) fn integer_value(text: &str) -> Option<u32> {
    let digits = text.trim_end_matches(['u', 'U']);
    if let Some(hex) = digits.strip_prefix("0x").or_else(|| digits.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).ok()
    } else if let Some(octal) = digits.strip_prefix('0').filter(|rest| !rest.is_empty()) {
        u32::from_str_radix(octal, 8).ok()
    } else {
        digits.parse().ok()
    }
}
