use std::cmp::Ordering;
use std::fmt;

use crate::coding;
use crate::value::Value;

const MAXIMUM_DEPTH: usize = 2000;

/// An IndexedDB key path as the backing store records it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyPath {
    None,
    String(String),
    Array(Vec<String>),
}

/// A valid IndexedDB key. Strings are well-formed UTF-16; a stored string key with an unpaired
/// surrogate is declined with [`KeyError::UnpairedSurrogate`].
#[derive(Clone, Debug)]
pub enum Key {
    Number(f64),
    Date(f64),
    String(String),
    Binary(Vec<u8>),
    Array(Vec<Key>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyError {
    Malformed,
    NotAValidKey,
    UnpairedSurrogate,
    TooDeep,
}

impl fmt::Display for KeyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KeyError::Malformed => formatter.write_str("the encoded key is malformed"),
            KeyError::NotAValidKey => formatter.write_str("the encoded key is not a valid key (null, min or a NaN number)"),
            KeyError::UnpairedSurrogate => formatter.write_str("the string key holds an unpaired surrogate, which this store declines"),
            KeyError::TooDeep => formatter.write_str("the array key nests too deeply"),
        }
    }
}

impl std::error::Error for KeyError {}

impl Key {
    /// # Panics
    ///
    /// Panics if the key is not valid: a NaN number or date, or arrays nested beyond Chromium's
    /// maximum depth.
    pub fn encode(&self) -> Vec<u8> {
        let mut encoded = Vec::new();
        self.encode_into(&mut encoded, 0);
        encoded
    }

    fn encode_into(&self, into: &mut Vec<u8>, depth: usize) {
        assert!(depth <= MAXIMUM_DEPTH, "array keys nest at most {MAXIMUM_DEPTH} deep");
        match self {
            Key::Array(items) => {
                into.push(coding::KEY_ARRAY_TYPE);
                coding::encode_var_int(items.len() as i64, into);
                for item in items {
                    item.encode_into(into, depth + 1);
                }
            }
            Key::Binary(bytes) => {
                into.push(coding::KEY_BINARY_TYPE);
                coding::encode_binary(bytes, into);
            }
            Key::String(text) => {
                into.push(coding::KEY_STRING_TYPE);
                coding::encode_string_with_length(&coding::utf16(text), into);
            }
            Key::Date(time) => {
                assert!(!time.is_nan(), "a date key needs a valid time");
                into.push(coding::KEY_DATE_TYPE);
                coding::encode_double(*time, into);
            }
            Key::Number(number) => {
                assert!(!number.is_nan(), "a number key cannot be NaN");
                into.push(coding::KEY_NUMBER_TYPE);
                coding::encode_double(*number, into);
            }
        }
    }

    /// Decodes one key from the front of `slice`.
    ///
    /// # Errors
    ///
    /// Fails when the bytes are malformed, when they hold the null or min markers, which are not
    /// valid keys, and when a string key is not well-formed UTF-16.
    pub fn decode(slice: &mut &[u8]) -> Result<Key, KeyError> {
        Key::decode_at(slice, 0)
    }

    /// Decodes a whole encoded key, rejecting trailing bytes.
    ///
    /// # Errors
    ///
    /// As [`Key::decode`], and also when bytes follow the key.
    pub fn decode_exact(mut encoded: &[u8]) -> Result<Key, KeyError> {
        let key = Key::decode(&mut encoded)?;
        if encoded.is_empty() { Ok(key) } else { Err(KeyError::Malformed) }
    }

    fn decode_at(slice: &mut &[u8], depth: usize) -> Result<Key, KeyError> {
        if depth > MAXIMUM_DEPTH {
            return Err(KeyError::TooDeep);
        }
        match coding::decode_byte(slice).ok_or(KeyError::Malformed)? {
            coding::KEY_ARRAY_TYPE => {
                let length = coding::decode_var_int(slice).filter(|length| *length >= 0).ok_or(KeyError::Malformed)?;
                let mut items = Vec::new();
                for _ in 0..length {
                    items.push(Key::decode_at(slice, depth + 1)?);
                }
                Ok(Key::Array(items))
            }
            coding::KEY_BINARY_TYPE => coding::decode_binary(slice).map(Key::Binary).ok_or(KeyError::Malformed),
            coding::KEY_STRING_TYPE => {
                let units = coding::decode_string_with_length(slice).ok_or(KeyError::Malformed)?;
                coding::decode_utf16(&units).map(Key::String).ok_or(KeyError::UnpairedSurrogate)
            }
            coding::KEY_DATE_TYPE => coding::decode_double(slice).map(Key::Date).ok_or(KeyError::Malformed),
            coding::KEY_NUMBER_TYPE => coding::decode_double(slice).map(Key::Number).ok_or(KeyError::Malformed),
            coding::KEY_NULL_TYPE | coding::KEY_MIN_TYPE => Err(KeyError::NotAValidKey),
            _ => Err(KeyError::Malformed),
        }
    }

    fn type_rank(&self) -> u8 {
        match self {
            Key::Number(_) => 0,
            Key::Date(_) => 1,
            Key::String(_) => 2,
            Key::Binary(_) => 3,
            Key::Array(_) => 4,
        }
    }

    /// Compares two keys as the IndexedDB specification's "compare two keys" does.
    pub fn compare(&self, other: &Key) -> Ordering {
        match (self, other) {
            (Key::Number(a), Key::Number(b)) | (Key::Date(a), Key::Date(b)) => a.partial_cmp(b).unwrap_or(Ordering::Equal),
            (Key::String(a), Key::String(b)) => a.encode_utf16().cmp(b.encode_utf16()),
            (Key::Binary(a), Key::Binary(b)) => a.cmp(b),
            (Key::Array(a), Key::Array(b)) => {
                for (left, right) in a.iter().zip(b) {
                    let ordering = left.compare(right);
                    if ordering != Ordering::Equal {
                        return ordering;
                    }
                }
                a.len().cmp(&b.len())
            }
            _ => self.type_rank().cmp(&other.type_rank()),
        }
    }

    /// Converts a value to a key as the specification's "convert a value to a key" does, for the
    /// value shapes [`Value`] models.
    pub fn from_value(value: &Value) -> Option<Key> {
        Key::from_value_at(value, 0)
    }

    fn from_value_at(value: &Value, depth: usize) -> Option<Key> {
        match value {
            Value::Number(number) if !number.is_nan() => Some(Key::Number(*number)),
            Value::Date(time) if !time.is_nan() => Some(Key::Date(*time)),
            Value::String(text) => Some(Key::String(text.clone())),
            Value::Array(items) if depth < MAXIMUM_DEPTH => {
                let mut keys = Vec::new();
                for item in items {
                    keys.push(Key::from_value_at(item, depth + 1)?);
                }
                Some(Key::Array(keys))
            }
            _ => None,
        }
    }
}

impl PartialEq for Key {
    fn eq(&self, other: &Key) -> bool {
        self.compare(other) == Ordering::Equal
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeyPathError {
    ArrayPathUnsupported,
}

fn evaluate_identifier_path<'a>(value: &'a Value, path: &str) -> Option<Evaluated<'a>> {
    if path.is_empty() {
        return Some(Evaluated::Value(value));
    }
    let mut current = Evaluated::Value(value);
    for identifier in path.split('.') {
        let Evaluated::Value(container) = current else { return None };
        current = match container {
            Value::String(text) if identifier == "length" => Evaluated::Length(text.encode_utf16().count()),
            Value::Array(items) if identifier == "length" => Evaluated::Length(items.len()),
            Value::Object(properties) => {
                Evaluated::Value(properties.iter().find(|(name, _)| name == identifier).map(|(_, value)| value)?)
            }
            _ => return None,
        };
    }
    Some(current)
}

enum Evaluated<'a> {
    Value(&'a Value),
    Length(usize),
}

impl Evaluated<'_> {
    fn to_key(&self) -> Option<Key> {
        match self {
            Evaluated::Value(value) => Key::from_value(value),
            Evaluated::Length(length) => Some(Key::Number(*length as f64)),
        }
    }
}

pub(crate) fn key_from_key_path(value: &Value, key_path: &KeyPath) -> Option<Key> {
    match key_path {
        KeyPath::None => None,
        KeyPath::String(path) => evaluate_identifier_path(value, path)?.to_key(),
        KeyPath::Array(paths) => {
            let mut keys = Vec::new();
            for path in paths {
                keys.push(evaluate_identifier_path(value, path)?.to_key()?);
            }
            Some(Key::Array(keys))
        }
    }
}

pub(crate) fn index_keys(value: &Value, key_path: &KeyPath, multi_entry: bool) -> Result<Vec<Key>, KeyPathError> {
    if !multi_entry {
        return Ok(key_from_key_path(value, key_path).into_iter().collect());
    }
    let KeyPath::String(path) = key_path else { return Err(KeyPathError::ArrayPathUnsupported) };
    let Some(selected) = evaluate_identifier_path(value, path) else { return Ok(Vec::new()) };
    let Evaluated::Value(Value::Array(items)) = selected else { return Ok(selected.to_key().into_iter().collect()) };
    let mut keys: Vec<Key> = Vec::new();
    for item in items {
        if let Some(key) = Key::from_value(item)
            && !keys.contains(&key)
        {
            keys.push(key);
        }
    }
    Ok(keys)
}
