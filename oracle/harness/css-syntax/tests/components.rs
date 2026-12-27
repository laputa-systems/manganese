//! Small independent expectations for syntax shared by both donors.
use cssparser::{BasicParseErrorKind, ParseError, Parser, Token};
use libweb_css_syntax::component_value::{ComponentKind, ComponentValue, consume_a_list_of_component_values};
use libweb_css_syntax::css_tokenizer::{ParserString, ParserTokenKind as Kind, tokenize_for_parser};

#[derive(Debug, PartialEq)]
enum Part {
    Ident(String),
    Id(String),
    Text(String),
    Url(String),
    BadUrl,
    BadString,
    Dimension(f64, String),
    Space,
    Punct(char),
    Call(String, Vec<Part>),
    Block(char, Vec<Part>),
}

use Part::{BadString, BadUrl, Block, Call, Dimension, Id, Ident, Punct, Space, Text, Url};

fn text(name: &ParserString) -> String { String::from_utf16(name.as_ref()).unwrap() }

fn bird(values: &[ComponentValue]) -> Vec<Part> {
    values.iter().map(|value| match &value.kind {
        ComponentKind::Function { name, values } => Call(text(name), bird(values)),
        ComponentKind::SimpleBlock { opening, values } => {
            let open = match opening {
                Kind::OpenSquare => '[',
                Kind::OpenParen => '(',
                Kind::OpenCurly => '{',
                other => panic!("unexpected block {other:?}"),
            };
            Block(open, bird(values))
        }
        ComponentKind::Token(token) => match token {
            Kind::Ident(name) => Ident(text(name)),
            Kind::Hash { value, is_id: true } => Id(text(value)),
            Kind::String(value) => Text(text(value)),
            Kind::Url(url) => Url(text(url)),
            Kind::BadUrl => BadUrl,
            Kind::BadString => BadString,
            Kind::Dimension { value, unit, .. } => Dimension(*value, text(unit)),
            Kind::Whitespace => Space,
            Kind::Delim(code) => Punct(char::from_u32(*code).unwrap()),
            Kind::Colon => Punct(':'),
            Kind::Comma => Punct(','),
            Kind::Semicolon => Punct(';'),
            other => panic!("unexpected token {other:?}"),
        },
    }).collect()
}

fn servo(input: &mut Parser<'_>) -> Result<Vec<Part>, ParseError<()>> {
    let mut parts = Vec::new();
    loop {
        let token = match input.next_including_whitespace() {
            Ok(token) => token.clone(),
            Err(error) if matches!(error.kind, BasicParseErrorKind::EndOfInput) => return Ok(parts),
            Err(error) => return Err(error.into()),
        };
        parts.push(match token {
            Token::Ident(name) => Ident(name.to_string()),
            Token::IDHash(value) => Id(value.to_string()),
            Token::QuotedString(value) => Text(value.to_string()),
            Token::UnquotedUrl(url) => Url(url.to_string()),
            Token::BadUrl(_) => BadUrl,
            Token::BadString(_) => BadString,
            Token::Dimension { value, unit, .. } => Dimension(value.into(), unit.to_string()),
            Token::WhiteSpace(_) => Space,
            Token::Delim(c) => Punct(c),
            Token::Colon => Punct(':'),
            Token::Comma => Punct(','),
            Token::Semicolon => Punct(';'),
            Token::Function(name) => Call(name.to_string(), input.parse_nested_block(servo)?),
            Token::SquareBracketBlock => Block('[', input.parse_nested_block(servo)?),
            Token::ParenthesisBlock => Block('(', input.parse_nested_block(servo)?),
            Token::CurlyBracketBlock => Block('{', input.parse_nested_block(servo)?),
            other => panic!("unexpected token {other:?}"),
        });
    }
}

fn check(css: &str, expected: Vec<Part>) {
    let units: Vec<_> = css.encode_utf16().collect();
    let tokens = tokenize_for_parser(units.as_slice());
    let components = consume_a_list_of_component_values(tokens).unwrap();
    let parsed = servo(&mut Parser::new(css)).unwrap();
    assert_eq!(bird(&components), expected, "Ladybird {css:?}");
    assert_eq!(parsed, expected, "cssparser {css:?}");
}

fn id(name: &str) -> Part { Ident(name.to_owned()) }

#[test]
fn escapes_comments_and_selector_boundaries() {
    check(r"#\70 robe.\62 ox", vec![Id("probe".into()), Punct('.'), id("box")]);
    check(r"p:is(.box,#probe)", vec![id("p"), Punct(':'), Call("is".into(),
        vec![Punct('.'), id("box"), Punct(','), Id("probe".into())])]);
    check(r"c\6flor:\72 ed", vec![id("color"), Punct(':'), id("red")]);
    check("p/**/.box", vec![id("p"), Punct('.'), id("box")]);
    check("r/**/ed", vec![id("r"), id("ed")]);
    check("p\r\n.box", vec![id("p"), Space, Punct('.'), id("box")]);
    check("a\0中", vec![id("a�中")]);
    check(r"2.5p\78", vec![Dimension(2.5, "px".into())]);
}

#[test]
fn component_values_keep_nested_declaration_boundaries() {
    check(r"--Ink:var(--x,[red;blue]);color:red", vec![
        id("--Ink"), Punct(':'), Call("var".into(), vec![id("--x"), Punct(','),
            Block('[', vec![id("red"), Punct(';'), id("blue")])]),
        Punct(';'), id("color"), Punct(':'), id("red"),
    ]);
    check("p{--a:('};');color:red}", vec![id("p"), Block('{', vec![
        id("--a"), Punct(':'), Block('(', vec![Text("};".into())]),
        Punct(';'), id("color"), Punct(':'), id("red"),
    ])]);
    check("url(a\\ b)", vec![Url("a b".into())]);
    check("url('a b')", vec![Call("url".into(), vec![Text("a b".into())])]);
}

#[test]
fn malformed_values_resume_at_the_next_boundary() {
    check("url(a b);color:red", vec![BadUrl, Punct(';'), id("color"), Punct(':'), id("red")]);
    check("'x\n;color:red", vec![BadString, Space, Punct(';'), id("color"), Punct(':'), id("red")]);
    check("p{color:red", vec![id("p"), Block('{', vec![id("color"), Punct(':'), id("red")])]);
    check("p/*", vec![id("p")]);
}

struct Properties;

type Declaration = (String, Vec<Part>);

impl<'i> cssparser::DeclarationParser<'i> for Properties {
    type Declaration = Declaration;
    type Error = ();

    fn parse_value(&mut self, name: cssparser::CowRcStr<'i>, input: &mut Parser<'i>, _: &cssparser::ParserState)
        -> Result<Declaration, ParseError<()>> {
        Ok((name.to_string(), servo(input)?))
    }
}

impl cssparser::AtRuleParser<'_> for Properties {
    type Prelude = ();
    type AtRule = Declaration;
    type Error = ();
}

impl cssparser::QualifiedRuleParser<'_> for Properties {
    type Prelude = ();
    type QualifiedRule = Declaration;
    type Error = ();
}

impl cssparser::RuleBodyItemParser<'_, Declaration, ()> for Properties {
    fn parse_declarations(&self) -> bool { true }
    fn parse_qualified(&self) -> bool { false }
}

#[test]
fn cssparser_splits_declarations_and_resumes_after_a_missing_colon() {
    let mut parser = Parser::new(r"--Ink:[a;b];bad;c\6flor:\72 ed");
    let mut properties = Properties;
    let mut body = cssparser::RuleBodyParser::new(&mut parser, &mut properties);
    assert_eq!(body.next().unwrap().unwrap(), ("--Ink".into(),
        vec![Block('[', vec![id("a"), Punct(';'), id("b")])]));
    assert!(body.next().unwrap().is_err());
    assert_eq!(body.next().unwrap().unwrap(), ("color".into(), vec![id("red")]));
    assert!(body.next().is_none());
}
