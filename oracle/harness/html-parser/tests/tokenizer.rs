//! Compare the token streams from the pinned html5lib tokenizer tests.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;

use html5ever::tokenizer::{BufferQueue, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts};
use libweb_html_tokenizer::token::{TokenPayload, TokenType};
use libweb_html_tokenizer::tokenizer::{HtmlTokenizer, State};
use serde_json::{Map, Value, json};

#[path = "../.work/tmp/vanadium/entities.rs"]
mod entities;
#[path = "../.work/tmp/vanadium/token.rs"]
#[allow(dead_code, reason = "the private Vanadium tokenizer also includes tree-driven script and raw text helpers")]
mod token;

fn space(c: char) -> bool { c.is_ascii_whitespace() }
fn raw_text(tag: &str) -> bool { matches!(tag, "style" | "script" | "iframe") }

#[derive(Clone, Copy, Eq, PartialEq)]
enum Initial {
    Data,
    Plaintext,
    Rcdata,
    Rawtext,
    Script,
    Cdata,
}

impl Initial {
    fn parse(label: &str) -> Self {
        match label {
            "Data state" => Self::Data,
            "PLAINTEXT state" => Self::Plaintext,
            "RCDATA state" => Self::Rcdata,
            "RAWTEXT state" => Self::Rawtext,
            "Script data state" => Self::Script,
            "CDATA section state" => Self::Cdata,
            _ => panic!("unknown tokenizer state {label}"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Grade {
    Match,
    Different,
    Unsupported,
    NonScalar,
}

impl Grade {
    fn report(self) -> &'static str {
        match self {
            Self::Match => "match",
            Self::Different => "different",
            Self::Unsupported => "unsupported",
            Self::NonScalar => "non-scalar",
        }
    }
}

#[derive(Default)]
struct Tokens(Vec<Value>);

impl Tokens {
    fn text(&mut self, text: &str) {
        if let Some(last) = self.0.last_mut()
            && last[0] == "Character"
            && let Value::String(previous) = &mut last[1] {
                previous.push_str(text);
                return;
        }
        self.0.push(json!(["Character", text]));
    }

    fn start(&mut self, name: &str, attrs: Map<String, Value>, closed: bool) {
        let mut fields = vec![json!("StartTag"), json!(name), Value::Object(attrs)];
        if closed { fields.push(Value::Bool(true)); }
        self.0.push(Value::Array(fields));
    }
}

fn vanadium(input: &str, initial: Initial) -> Option<Tokens> {
    use token::Token::*;
    if initial != Initial::Data { return None; }
    let source = input.replace("\r\n", "\n").replace('\r', "\n");
    let mut remaining = source.as_str();
    let mut out = Tokens::default();
    while !remaining.is_empty() {
        let before = remaining.len();
        match token::next(&mut remaining).ok()? {
            Text(text) => out.text(&text),
            Comment(text) => out.0.push(json!(["Comment", text])),
            // The pinned tokenizer returns this unit variant only for a bare HTML doctype.
            Doctype => out.0.push(json!(["DOCTYPE", "html", null, null, true])),
            End(name) => out.0.push(json!(["EndTag", name])),
            Start(element) => {
                let attrs = element.attributes.as_slice().iter().map(|(k, v)| (k.clone(), json!(v))).collect();
                out.start(&element.tag, attrs, false);
            }
        }
        assert!(remaining.len() < before);
    }
    Some(out)
}

#[derive(Default)]
struct Sink(RefCell<Tokens>);

impl TokenSink for Sink {
    type Handle = ();

    fn process_token(&self, token: Token, _: u64) -> TokenSinkResult<()> {
        let mut out = self.0.borrow_mut();
        match token {
            Token::CharacterTokens(text) => out.text(&text),
            Token::NullCharacterToken => out.text("\0"),
            Token::CommentToken(text) => out.0.push(json!(["Comment", &*text])),
            Token::DoctypeToken(d) => out.0.push(json!(["DOCTYPE", d.name.as_deref(),
                d.public_id.as_deref(), d.system_id.as_deref(), !d.force_quirks])),
            Token::TagToken(t) if t.kind == TagKind::EndTag => out.0.push(json!(["EndTag", &*t.name])),
            Token::TagToken(t) => {
                let attrs = t.attrs.iter().map(|a| (a.name.local.to_string(), json!(&*a.value))).collect();
                out.start(&t.name, attrs, t.self_closing);
            }
            Token::EOFToken | Token::ParseError(_) => (),
        }
        TokenSinkResult::Continue
    }
}

fn ever(input: &str, initial: Initial, last: Option<&str>) -> Tokens {
    use html5ever::tokenizer::states::{RawKind, State::*};
    let state = match initial {
        Initial::Data => Data,
        Initial::Plaintext => Plaintext,
        Initial::Rcdata => RawData(RawKind::Rcdata),
        Initial::Rawtext => RawData(RawKind::Rawtext),
        Initial::Script => RawData(RawKind::ScriptData),
        Initial::Cdata => CdataSection,
    };
    let options = TokenizerOpts {
        discard_bom: false, initial_state: Some(state), last_start_tag_name: last.map(str::to_owned),
        ..Default::default()
    };
    let parser = Tokenizer::new(Sink::default(), options);
    let queue = BufferQueue::default();
    queue.push_back(input.into());
    let _ = parser.feed(&queue);
    assert!(queue.is_empty());
    parser.end();
    parser.sink.0.into_inner()
}

fn utf16(units: Vec<u16>) -> String { String::from_utf16(&units).unwrap() }

fn ladybird(input: &str, initial: Initial, last: Option<&str>) -> Tokens {
    let state = match initial {
        Initial::Data => State::Data,
        Initial::Plaintext => State::PLAINTEXT,
        Initial::Rcdata => State::RCDATA,
        Initial::Rawtext => State::RAWTEXT,
        Initial::Script => State::ScriptData,
        Initial::Cdata => State::CDATASection,
    };
    let source = last.map_or_else(|| input.to_owned(), |tag| format!("<{tag}>{input}"));
    let units: Vec<_> = source.encode_utf16().collect();
    let mut parser = HtmlTokenizer::new(ak::Utf16View::Utf16(&units));
    if let Some(tag) = last {
        let seed = parser.next_token(false, false).unwrap();
        assert_eq!(seed.token_type, TokenType::StartTag);
        assert!(seed.tag_name().equals(tag));
    }
    parser.switch_to(state);
    let mut out = Tokens::default();
    loop {
        let t = parser.next_token(false, false).expect("EOF token");
        match (t.token_type, t.payload) {
            (TokenType::Character, _) => out.text(&char::from_u32(t.code_point).unwrap().to_string()),
            (TokenType::Comment, TokenPayload::Comment(text)) => out.0.push(json!(["Comment", utf16(text.to_utf16())])),
            (TokenType::Doctype, TokenPayload::Doctype(d)) => out.0.push(json!(["DOCTYPE",
                (!d.missing_name).then(|| utf16(d.name.to_utf16())),
                (!d.missing_public_identifier).then(|| utf16(d.public_identifier.to_utf16())),
                (!d.missing_system_identifier).then(|| utf16(d.system_identifier.to_utf16())), !d.force_quirks])),
            (TokenType::EndTag, TokenPayload::Tag { tag_name, .. }) =>
                out.0.push(json!(["EndTag", utf16(tag_name.to_utf16())])),
            (TokenType::StartTag, TokenPayload::Tag { tag_name, attributes, self_closing, .. }) => {
                let attrs = attributes.iter().map(|a| (utf16(a.local_name.to_utf16()), json!(utf16(a.value.to_utf16())))).collect();
                out.start(&utf16(tag_name.to_utf16()), attrs, self_closing);
            }
            (TokenType::EndOfFile, _) => return out,
            _ => panic!("unexpected token {:?}", t.token_type),
        }
    }
}

fn unescape(text: &str) -> Option<String> {
    let mut parts = text.split("\\u");
    let mut units: Vec<_> = parts.next().unwrap().encode_utf16().collect();
    for part in parts {
        let (digits, tail) = part.split_at(4);
        units.push(u16::from_str_radix(digits, 16).unwrap());
        units.extend(tail.encode_utf16());
    }
    String::from_utf16(&units).ok()
}

fn unescape_output(value: &mut Value) {
    match value {
        Value::Array(values) => values.iter_mut().for_each(unescape_output),
        Value::Object(fields) => fields.values_mut().for_each(unescape_output),
        Value::String(text) => *text = unescape(text).unwrap(),
        _ => (),
    }
}

fn compare(test: &Value, initial: Initial) -> [Grade; 3] {
    let input = test["input"].as_str().unwrap();
    let mut expected = test["output"].clone();
    let decoded;
    let input = if test["doubleEscaped"] == true {
        let Some(text) = unescape(input) else { return [Grade::NonScalar; 3] };
        decoded = text;
        unescape_output(&mut expected);
        &decoded
    } else { input };
    let last = test["lastStartTag"].as_str();
    let grade = |tokens: Tokens| {
        if tokens.0 == *expected.as_array().unwrap() { Grade::Match } else { Grade::Different }
    };
    [
        vanadium(input, initial).map_or(Grade::Unsupported, grade),
        grade(ladybird(input, initial, last)),
        grade(ever(input, initial, last)),
    ]
}

#[test]
fn compare_token_streams() {
    let mut rows = BTreeMap::new();
    let mut tests = 0;
    let mut xml = 0;
    for file in fs::read_dir(".work/tmp/html5lib-tests/tokenizer").unwrap() {
        let file = file.unwrap().path();
        if file.extension().is_none_or(|ext| ext != "test") { continue; }
        let name = file.file_stem().unwrap().to_str().unwrap();
        let suite: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        if name == "xmlViolation" {
            xml += suite["xmlViolationTests"].as_array().unwrap().len();
            continue;
        }
        for (index, test) in suite["tests"].as_array().unwrap().iter().enumerate() {
            tests += 1;
            let default = json!(["Data state"]);
            let states = test.get("initialStates").unwrap_or(&default).as_array().unwrap();
            assert!(!states.is_empty());
            for state in states {
                let state = state.as_str().unwrap();
                let id = format!("{name}:{}:{state}", index + 1);
                let grades = compare(test, Initial::parse(state));
                assert!(rows.insert(id, grades.map(Grade::report)).is_none());
            }
        }
    }
    assert_eq!((tests, rows.len(), xml), (6820, 7046, 4));
    println!("{}", serde_json::to_string(&rows).unwrap());
}

#[test]
fn states_markup_and_errors_are_distinguishable() {
    use Grade::*;
    let html = json!({"input":"<!DoCtYpE HTML>", "output":[["DOCTYPE","html",null,null,true]]});
    assert_eq!(compare(&html, Initial::Data), [Match; 3]);
    let other = json!({"input":"<!DOCTYPE svg>", "output":[["DOCTYPE","svg",null,null,true]]});
    assert_eq!(compare(&other, Initial::Data), [Unsupported, Match, Match]);
    assert!(vanadium("<!DOCTYPE html SYSTEM 'about:legacy-compat'>", Initial::Data).is_none());
    assert!(vanadium("<!DOCTYPE html PUBLIC 'example'>", Initial::Data).is_none());
    let start = json!({"input":"<b A='a' a='b'>ab&amp;c", "output":[["StartTag","b",{"a":"a"}],["Character","ab&c"]]});
    assert_eq!(compare(&start, Initial::Data), [Match; 3]);
    let changed = json!({"input":"<b>A", "output":[["StartTag","b",{}],["Character","B"]]});
    assert_eq!(compare(&changed, Initial::Data), [Different; 3]);
    let raw = json!({"input":"&lt;</textarea>x", "lastStartTag":"textarea",
        "output":[["Character","<"],["EndTag","textarea"],["Character","x"]]});
    assert_eq!(compare(&raw, Initial::Rcdata), [Unsupported, Match, Match]);
    let escaped = json!({"input":"\\u0000","doubleEscaped":true,"output":[["Character","\\u0000"]]});
    assert_eq!(compare(&escaped, Initial::Data), [Match; 3]);
    let surrogate = json!({"input":"\\uD800","doubleEscaped":true,"output":[]});
    assert_eq!(compare(&surrogate, Initial::Data), [NonScalar; 3]);
}
