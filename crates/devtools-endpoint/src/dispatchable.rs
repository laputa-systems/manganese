use crate::cbor::Token;
use crate::cbor::Tokenizer;
use crate::status::Error;
use crate::status::Status;

/// The envelope of a DevTools command (`id`, `method`, `params`, `sessionId`), parsed the way crdtp does.
#[derive(Debug)]
pub struct Dispatchable<'a> {
    call_id: Option<i32>,
    method: &'a [u8],
    session_id: &'a [u8],
    params: Option<&'a [u8]>,
}

impl<'a> Dispatchable<'a> {
    pub fn call_id(&self) -> Option<i32> {
        self.call_id
    }

    pub fn method(&self) -> &'a [u8] {
        self.method
    }

    pub fn session_id(&self) -> &'a [u8] {
        self.session_id
    }

    pub fn params(&self) -> Option<&'a [u8]> {
        self.params
    }

    /// On failure, the call id seen before the error, if any, with the error.
    pub fn parse(cbor: &'a [u8]) -> Result<Self, (Option<i32>, Status)> {
        let mut parsed = Dispatchable { call_id: None, method: &[], session_id: &[], params: None };
        let mut params_seen = false;
        let fail = |parsed: &Dispatchable, error: Error, position: usize| Err((parsed.call_id, Status { error, position }));
        if cbor.first() != Some(&0xd8) {
            return fail(&parsed, Error::MessageMustBeAnObject, 0);
        }
        let mut tokenizer = Tokenizer::new(cbor);
        tokenizer.enter_envelope();
        if tokenizer.token() != Token::MapStart {
            return fail(&parsed, Error::MessageMustBeAnObject, tokenizer.position());
        }
        tokenizer.next();
        while tokenizer.token() != Token::Stop {
            if tokenizer.token() != Token::String8 {
                return fail(&parsed, Error::CborInvalidMapKey, tokenizer.position());
            }
            let key_position = tokenizer.position();
            let key = tokenizer.string8();
            tokenizer.next();
            match key {
                b"id" => {
                    if parsed.call_id.is_some() {
                        return fail(&parsed, Error::CborDuplicateMapKey, key_position);
                    }
                    let Token::Int32(id) = tokenizer.token() else {
                        return fail(&parsed, Error::MessageMustHaveIntegerIdProperty, tokenizer.position());
                    };
                    parsed.call_id = Some(id);
                }
                b"method" => {
                    if !parsed.method.is_empty() {
                        return fail(&parsed, Error::CborDuplicateMapKey, key_position);
                    }
                    if tokenizer.token() != Token::String8 {
                        return fail(&parsed, Error::MessageMustHaveStringMethodProperty, tokenizer.position());
                    }
                    parsed.method = tokenizer.string8();
                }
                b"params" => {
                    if params_seen {
                        return fail(&parsed, Error::CborDuplicateMapKey, key_position);
                    }
                    params_seen = true;
                    match tokenizer.token() {
                        Token::Null => {}
                        Token::Envelope => parsed.params = Some(tokenizer.envelope()),
                        _ => return fail(&parsed, Error::MessageMayHaveObjectParamsProperty, tokenizer.position()),
                    }
                }
                b"sessionId" => {
                    if !parsed.session_id.is_empty() {
                        return fail(&parsed, Error::CborDuplicateMapKey, key_position);
                    }
                    if tokenizer.token() != Token::String8 {
                        return fail(&parsed, Error::MessageMayHaveStringSessionIdProperty, tokenizer.position());
                    }
                    parsed.session_id = tokenizer.string8();
                }
                _ => return fail(&parsed, Error::MessageHasUnknownProperty, key_position),
            }
            tokenizer.next();
        }
        tokenizer.next();
        if parsed.call_id.is_none() {
            return fail(&parsed, Error::MessageMustHaveIntegerIdProperty, tokenizer.position());
        }
        if parsed.method.is_empty() {
            return fail(&parsed, Error::MessageMustHaveStringMethodProperty, tokenizer.position());
        }
        Ok(parsed)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldKind {
    /// One JSON data value, including null, nested at most 64 levels.
    Json,
    String,
    Utf16,
    Bool,
    Int,
    Double,
    Array,
    Object,
    ArrayOf(&'static FieldKind),
    ObjectWith(&'static [Field]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field {
    pub name: &'static str,
    pub kind: FieldKind,
    pub optional: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FieldValue {
    /// JSON text with lone UTF-16 surrogates escaped for the receiving realm.
    Json(String),
    String(String),
    Utf16(Vec<u16>),
    Bool(bool),
    Int(i32),
    Double(f64),
    Array(Vec<u8>),
    Object(Vec<u8>),
    List(Vec<FieldValue>),
    Record(Vec<Option<FieldValue>>),
}

fn failure(path: &[&str], status: Status) -> String {
    let mut message = String::from("Failed to deserialize params");
    for name in path {
        message.push('.');
        message.push_str(name);
    }
    format!("{message} - {}", status.describe())
}

/// Port of crdtp's DeserializerDescriptor. Unrecognized fields are skipped.
/// The error is the `data` string of the -32602 reply.
pub fn deserialize_params(params: Option<&[u8]>, fields: &[Field]) -> Result<Vec<Option<FieldValue>>, String> {
    let mut tokenizer = Tokenizer::new(params.unwrap_or_default());
    if tokenizer.token() == Token::Done && !fields.iter().any(|field| !field.optional) {
        return Ok(vec![None; fields.len()]);
    }
    deserialize_fields(&mut tokenizer, fields, &mut Vec::new())
}

fn enter(tokenizer: &mut Tokenizer<'_>) {
    if tokenizer.token() == Token::Envelope {
        tokenizer.enter_envelope();
    }
}

fn deserialize_fields(tokenizer: &mut Tokenizer<'_>, fields: &[Field], path: &mut Vec<&'static str>)
    -> Result<Vec<Option<FieldValue>>, String>
{
    let mut values = vec![None; fields.len()];
    enter(tokenizer);
    if tokenizer.token() != Token::MapStart {
        return Err(failure(path, tokenizer.status(Error::CborMapStartExpected)));
    }
    tokenizer.next();
    while tokenizer.token() != Token::Stop {
        if tokenizer.token() != Token::String8 {
            return Err(failure(path, tokenizer.status(Error::CborInvalidMapKey)));
        }
        let key = tokenizer.string8();
        tokenizer.next();
        if let Some(index) = fields.iter().position(|field| field.name.as_bytes() == key) {
            let field = fields[index];
            path.push(field.name);
            values[index] = Some(deserialize_field(tokenizer, field.kind, path)?);
            path.pop();
        }
        tokenizer.next();
    }
    if let Some((field, _)) = fields.iter().zip(&values).find(|(field, value)| !field.optional && value.is_none()) {
        path.push(field.name);
        return Err(failure(path, tokenizer.status(Error::BindingsMandatoryFieldMissing)));
    }
    Ok(values)
}

/// Decode a JSON key without advancing or replacing isolated UTF-16 surrogates.
pub fn read_json_key(tokens: &Tokenizer<'_>) -> Result<Vec<u16>, Status> {
    Ok(match tokens.token() {
        Token::String8 => std::str::from_utf8(tokens.string8()).map_err(|_| tokens.status(Error::JsonInvalidString))?
            .encode_utf16().collect(),
        Token::String16 => tokens.string16_units(),
        _ => return Err(tokens.status(Error::CborInvalidMapKey)),
    })
}

/// Read one member of a CBOR map and advance to its next field or stop
/// token. Preserve UTF-16 names and return values as standalone JSON.
pub fn read_json_member(tokens: &mut Tokenizer<'_>) -> Result<(Vec<u16>, String), Status> {
    let key = read_json_key(tokens)?;
    tokens.next();
    let value = read_json_value(tokens)?;
    tokens.next();
    Ok((key, value))
}

fn read_json_value(tokens: &mut Tokenizer<'_>) -> Result<String, Status> {
    let mut value = String::new();
    json_value(tokens, &mut value, 0)?;
    Ok(value)
}

fn json_value(tokens: &mut Tokenizer<'_>, out: &mut String, depth: u8) -> Result<(), Status> {
    if depth > 64 { return Err(tokens.status(Error::JsonStackLimitExceeded)); }
    enter(tokens);
    match tokens.token() {
        Token::Null => out.push_str("null"),
        Token::True => out.push_str("true"),
        Token::False => out.push_str("false"),
        Token::Int32(value) => out.push_str(&value.to_string()),
        Token::Double(value) if value.is_finite() => out.push_str(&value.to_string()),
        Token::Double(_) => return Err(tokens.status(Error::JsonInvalidNumber)),
        Token::String8 => {
            let text = std::str::from_utf8(tokens.string8()).map_err(|_| tokens.status(Error::JsonInvalidString))?;
            crate::json::protocol_string(text, out);
        }
        Token::String16 => crate::json::protocol_utf16(&tokens.string16_units(), out),
        Token::ArrayStart | Token::MapStart => {
            let map = tokens.token() == Token::MapStart;
            out.push(if map { '{' } else { '[' });
            tokens.next();
            let mut first = true;
            while tokens.token() != Token::Stop {
                if !first { out.push(','); }
                first = false;
                if map {
                    if !matches!(tokens.token(), Token::String8 | Token::String16) {
                        return Err(tokens.status(Error::CborInvalidMapKey));
                    }
                    json_value(tokens, out, depth + 1)?;
                    out.push(':');
                    tokens.next();
                }
                json_value(tokens, out, depth + 1)?;
                tokens.next();
            }
            out.push(if map { '}' } else { ']' });
        }
        _ => return Err(tokens.status(Error::JsonValueExpected)),
    }
    Ok(())
}

fn deserialize_field(tokenizer: &mut Tokenizer<'_>, kind: FieldKind, path: &mut Vec<&'static str>)
    -> Result<FieldValue, String>
{
    let bad = |tokenizer: &Tokenizer<'_>, error| Err(failure(path, tokenizer.status(error)));
    Ok(match (kind, tokenizer.token()) {
        (FieldKind::Json, _) => FieldValue::Json(read_json_value(tokenizer).map_err(|error| failure(path, error))?),
        (FieldKind::String, Token::String8) => FieldValue::String(String::from_utf8_lossy(tokenizer.string8()).into_owned()),
        (FieldKind::String, Token::String16) => FieldValue::String(tokenizer.string16()),
        (FieldKind::Utf16, Token::String8) => FieldValue::Utf16(String::from_utf8_lossy(tokenizer.string8()).encode_utf16().collect()),
        (FieldKind::Utf16, Token::String16) => FieldValue::Utf16(tokenizer.string16_units()),
        (FieldKind::String | FieldKind::Utf16, _) => return bad(tokenizer, Error::BindingsStringValueExpected),
        (FieldKind::Bool, Token::True) => FieldValue::Bool(true),
        (FieldKind::Bool, Token::False) => FieldValue::Bool(false),
        (FieldKind::Bool, _) => return bad(tokenizer, Error::BindingsBoolValueExpected),
        (FieldKind::Int, Token::Int32(value)) => FieldValue::Int(value),
        (FieldKind::Int, _) => return bad(tokenizer, Error::BindingsInt32ValueExpected),
        (FieldKind::Double, Token::Double(value)) => FieldValue::Double(value),
        (FieldKind::Double, Token::Int32(value)) => FieldValue::Double(f64::from(value)),
        (FieldKind::Double, _) => return bad(tokenizer, Error::BindingsDoubleValueExpected),
        (FieldKind::Array | FieldKind::Object, token) => {
            let (expected, error) = match kind {
                FieldKind::Array => (Token::ArrayStart, Error::BindingsArrayValueExpected),
                _ => (Token::MapStart, Error::CborMapStartExpected),
            };
            if token != Token::Envelope {
                return bad(tokenizer, error);
            }
            let bytes = tokenizer.envelope();
            let mut nested = Tokenizer::new(bytes);
            nested.enter_envelope();
            if nested.token() != expected {
                return bad(tokenizer, error);
            }
            match kind {
                FieldKind::Array => FieldValue::Array(bytes.to_vec()),
                _ => FieldValue::Object(bytes.to_vec()),
            }
        }
        (FieldKind::ObjectWith(fields), _) => FieldValue::Record(deserialize_fields(tokenizer, fields, path)?),
        (FieldKind::ArrayOf(item), _) => {
            enter(tokenizer);
            if tokenizer.token() != Token::ArrayStart {
                return bad(tokenizer, Error::CborArrayStartExpected);
            }
            tokenizer.next();
            let mut values = Vec::new();
            while tokenizer.token() != Token::Stop {
                values.push(deserialize_field(tokenizer, *item, path)?);
                tokenizer.next();
            }
            FieldValue::List(values)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json_parser::to_cbor;

    type Failure = (Option<i32>, String);

    fn dispatch(json: &str) -> Result<(Option<i32>, Vec<u8>), Failure> {
        let cbor = to_cbor(json.as_bytes()).expect("valid JSON");
        match Dispatchable::parse(&cbor) {
            Ok(parsed) => Ok((parsed.call_id(), parsed.method().to_vec())),
            Err((id, status)) => Err((id, status.error.message().to_owned())),
        }
    }

    #[test]
    fn json_members_keep_lone_surrogates_and_nested_maps() {
        let input = to_cbor(br#"{"\ud800":[{},1],"name":null}"#).unwrap();
        let mut tokens = Tokenizer::new(&input);
        tokens.enter_envelope();
        assert_eq!(tokens.token(), Token::MapStart);
        tokens.next();
        assert_eq!(read_json_member(&mut tokens).unwrap(), (vec![0xd800], "[{},1]".into()));
        assert_eq!(read_json_member(&mut tokens).unwrap(), ("name".encode_utf16().collect(), "null".into()));
        assert_eq!(tokens.token(), Token::Stop);
        assert!(read_json_member(&mut tokens).is_err());
    }

    #[test]
    fn json_arguments_preserve_data_and_the_next_field() {
        let fields = [
            Field { name: "value", kind: FieldKind::Json, optional: true },
            Field { name: "after", kind: FieldKind::Int, optional: false },
        ];
        let decode = |value: &str| {
            let params = to_cbor(format!(r#"{{"value":{value},"after":3}}"#).as_bytes()).unwrap();
            deserialize_params(Some(&params), &fields)
        };
        for value in [
            r#"{"__proto__":[null,true,false,{},[]],"x":{"\u00e9":"\ud800"}}"#,
            r#"["\"\\",-3,1.5,4294967296]"#, "null", "false", r#""\udfff""#,
        ] {
            assert_eq!(decode(value).unwrap(), [Some(FieldValue::Json(value.into())), Some(FieldValue::Int(3))]);
        }
        let params = to_cbor(br#"{"after":3}"#).unwrap();
        assert_eq!(deserialize_params(Some(&params), &fields).unwrap()[0], None);
        let nested = |n| format!("{}0{}", "[".repeat(n), "]".repeat(n));
        assert!(decode(&nested(64)).is_ok());
        assert!(decode(&nested(65)).is_err());
    }

    #[test]
    fn commands_need_an_integer_id_and_a_string_method() {
        assert_eq!(dispatch(r#"{"id":1,"method":"A.b"}"#), Ok((Some(1), b"A.b".to_vec())));
        assert_eq!(dispatch(r#"{"method":"A.b"}"#).unwrap_err().1, "Message must have integer 'id' property");
        assert_eq!(dispatch(r#"{"id":"a","method":"A.b"}"#).unwrap_err(), (None, "Message must have integer 'id' property".to_owned()));
        assert_eq!(dispatch(r#"{"id":2}"#).unwrap_err(), (Some(2), "Message must have string 'method' property".to_owned()));
        assert_eq!(dispatch(r#"{"id":2,"x":1}"#).unwrap_err().0, Some(2));
        assert_eq!(dispatch("[]").unwrap_err().1, "Message must be an object");
        assert_eq!(dispatch("1").unwrap_err().1, "Message must be an object");
    }

    #[test]
    fn missing_mandatory_params_are_reported_at_the_end_of_the_object() {
        let cbor = to_cbor(br#"{"id":7,"method":"Target.activateTarget","params":{}}"#).expect("valid JSON");
        let parsed = Dispatchable::parse(&cbor).expect("a command");
        let fields = [Field { name: "targetId", kind: FieldKind::String, optional: false }];
        assert_eq!(
            deserialize_params(parsed.params(), &fields),
            Err("Failed to deserialize params.targetId - BINDINGS: mandatory field missing at position 8".to_owned())
        );
    }
}
