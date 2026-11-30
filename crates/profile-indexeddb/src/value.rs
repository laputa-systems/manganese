//! The value bytes IndexedDB stores: a V8 `ValueSerializer` payload inside Blink's
//! `SerializedScriptValue` envelope.
//!
//! Only the shapes of Chromium 156's wire format (Blink version 21, V8 version 16) that
//! [`Value`] models are read and written: `undefined`, `null`, booleans, numbers, strings, dates,
//! dense arrays without extra properties and plain objects with string keys that are not array
//! indices. Anything else is declined with a [`ValueError`] instead of being misread, including
//! blob-wrapped and Snappy-compressed values, values with a trailer, older wire formats, object
//! back-references, sparse arrays, maps, sets, regular expressions, primitive wrappers, BigInts,
//! array buffers and views, errors and every Blink host object (blobs, files, images, keys).

use std::fmt;

pub const BLINK_WIRE_FORMAT_VERSION: u32 = 21;
pub const V8_WIRE_FORMAT_VERSION: u32 = 16;

const VERSION_TAG: u8 = 0xff;
const TRAILER_OFFSET_TAG: u8 = 0xfe;
const REQUIRES_PROCESSING_PSEUDO_VERSION: u8 = 17;
const REPLACE_WITH_BLOB: u8 = 1;
const COMPRESSED_WITH_SNAPPY: u8 = 2;

const PADDING: u8 = b'\0';
const UNDEFINED: u8 = b'_';
const NULL: u8 = b'0';
const TRUE: u8 = b'T';
const FALSE: u8 = b'F';
const INT32: u8 = b'I';
const DOUBLE: u8 = b'N';
const ONE_BYTE_STRING: u8 = b'"';
const TWO_BYTE_STRING: u8 = b'c';
const BEGIN_OBJECT: u8 = b'o';
const END_OBJECT: u8 = b'{';
const BEGIN_DENSE_ARRAY: u8 = b'A';
const END_DENSE_ARRAY: u8 = b'$';
const DATE: u8 = b'D';

const SMI_MIN: f64 = -1_073_741_824.0;
const SMI_MAX: f64 = 1_073_741_823.0;
const MAXIMUM_DEPTH: usize = 1000;

/// A structured-clone value of the shapes this store reads and writes.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Date(f64),
    Array(Vec<Value>),
    Object(Vec<(String, Value)>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueError {
    Truncated,
    WrappedInBlob,
    CompressedWithSnappy,
    UnsupportedBlinkVersion(u32),
    UnsupportedV8Version(u32),
    Trailer,
    UnsupportedTag(u8),
    InvalidString,
    UnpairedSurrogate,
    NonStringPropertyKey,
    IndexPropertyKey,
    DuplicatePropertyKey,
    ArrayHole,
    ArrayProperties,
    CountMismatch,
    TrailingBytes,
    TooDeep,
}

impl fmt::Display for ValueError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ValueError::Truncated => formatter.write_str("the value ends early"),
            ValueError::WrappedInBlob => formatter.write_str("the value is wrapped in a blob"),
            ValueError::CompressedWithSnappy => formatter.write_str("the value is Snappy-compressed"),
            ValueError::UnsupportedBlinkVersion(version) => write!(formatter, "Blink wire format {version} is not supported"),
            ValueError::UnsupportedV8Version(version) => write!(formatter, "V8 wire format {version} is not supported"),
            ValueError::Trailer => formatter.write_str("the value has a trailer naming required interfaces"),
            ValueError::UnsupportedTag(tag) => write!(formatter, "serialization tag 0x{tag:02x} is not supported"),
            ValueError::InvalidString => formatter.write_str("a two-byte string has an odd byte length"),
            ValueError::UnpairedSurrogate => formatter.write_str("a string holds an unpaired surrogate"),
            ValueError::NonStringPropertyKey => formatter.write_str("an object property key is not a string"),
            ValueError::IndexPropertyKey => formatter.write_str("an object property key is an array index"),
            ValueError::DuplicatePropertyKey => formatter.write_str("an object property key repeats"),
            ValueError::ArrayHole => formatter.write_str("a dense array has a hole"),
            ValueError::ArrayProperties => formatter.write_str("an array has named properties"),
            ValueError::CountMismatch => formatter.write_str("a property count or array length disagrees with the contents"),
            ValueError::TrailingBytes => formatter.write_str("bytes follow the value"),
            ValueError::TooDeep => formatter.write_str("the value nests too deeply"),
        }
    }
}

impl std::error::Error for ValueError {}

fn is_array_index(key: &str) -> bool {
    key == "0" || (!key.starts_with('0') && key.bytes().all(|byte| byte.is_ascii_digit()) && key.parse::<u32>().is_ok_and(|index| index != u32::MAX))
}

fn write_var_int(value: u64, into: &mut Vec<u8>) {
    let mut remaining = value;
    loop {
        let byte = (remaining & 0x7f) as u8;
        remaining >>= 7;
        if remaining == 0 {
            into.push(byte);
            break;
        }
        into.push(byte | 0x80);
    }
}

fn var_int_length(value: u64) -> usize {
    let mut length = 1;
    let mut remaining = value >> 7;
    while remaining != 0 {
        length += 1;
        remaining >>= 7;
    }
    length
}

impl Value {
    /// Serializes the value as Blink and V8 write it for IndexedDB.
    ///
    /// # Errors
    ///
    /// Fails for object keys that are array indices or repeat, whose order or identity a
    /// structured clone would not keep.
    pub fn encode(&self) -> Result<Vec<u8>, ValueError> {
        let mut bits = vec![VERSION_TAG];
        write_var_int(u64::from(BLINK_WIRE_FORMAT_VERSION), &mut bits);
        bits.push(TRAILER_OFFSET_TAG);
        bits.extend_from_slice(&[0; 12]);
        bits.push(VERSION_TAG);
        write_var_int(u64::from(V8_WIRE_FORMAT_VERSION), &mut bits);
        self.write(&mut bits, 0)?;
        Ok(bits)
    }

    fn write(&self, into: &mut Vec<u8>, depth: usize) -> Result<(), ValueError> {
        if depth > MAXIMUM_DEPTH {
            return Err(ValueError::TooDeep);
        }
        match self {
            Value::Undefined => into.push(UNDEFINED),
            Value::Null => into.push(NULL),
            Value::Bool(true) => into.push(TRUE),
            Value::Bool(false) => into.push(FALSE),
            Value::Number(number) => write_number(*number, into),
            Value::String(text) => write_string(text, into),
            Value::Date(time) => {
                into.push(DATE);
                into.extend_from_slice(&time.to_le_bytes());
            }
            Value::Array(items) => {
                into.push(BEGIN_DENSE_ARRAY);
                write_var_int(items.len() as u64, into);
                for item in items {
                    item.write(into, depth + 1)?;
                }
                into.push(END_DENSE_ARRAY);
                write_var_int(0, into);
                write_var_int(items.len() as u64, into);
            }
            Value::Object(properties) => {
                into.push(BEGIN_OBJECT);
                for (index, (key, value)) in properties.iter().enumerate() {
                    if is_array_index(key) {
                        return Err(ValueError::IndexPropertyKey);
                    }
                    if properties[..index].iter().any(|(earlier, _)| earlier == key) {
                        return Err(ValueError::DuplicatePropertyKey);
                    }
                    write_string(key, into);
                    value.write(into, depth + 1)?;
                }
                into.push(END_OBJECT);
                write_var_int(properties.len() as u64, into);
            }
        }
        Ok(())
    }

    /// Reads a value from the bytes IndexedDB stores after the record's version.
    ///
    /// # Errors
    ///
    /// Fails with a [`ValueError`] for every shape and format outside this module's scope.
    pub fn decode(bits: &[u8]) -> Result<Value, ValueError> {
        if bits.len() >= 3 && bits[0] == VERSION_TAG && bits[1] == REQUIRES_PROCESSING_PSEUDO_VERSION {
            match bits[2] {
                REPLACE_WITH_BLOB => return Err(ValueError::WrappedInBlob),
                COMPRESSED_WITH_SNAPPY => return Err(ValueError::CompressedWithSnappy),
                _ => {}
            }
        }
        let mut reader = Reader { bits, position: 0 };
        if reader.peek() != Some(VERSION_TAG) {
            return Err(ValueError::UnsupportedBlinkVersion(0));
        }
        reader.position += 1;
        let blink_version = reader.var_int_u32()?;
        if blink_version != BLINK_WIRE_FORMAT_VERSION {
            return Err(ValueError::UnsupportedBlinkVersion(blink_version));
        }
        let trailer = reader.take(13)?;
        if trailer[1..].iter().any(|byte| *byte != 0) {
            return Err(ValueError::Trailer);
        }
        if reader.peek() != Some(VERSION_TAG) {
            return Err(ValueError::UnsupportedV8Version(0));
        }
        reader.position += 1;
        let v8_version = reader.var_int_u32()?;
        if v8_version != V8_WIRE_FORMAT_VERSION {
            return Err(ValueError::UnsupportedV8Version(v8_version));
        }
        let value = reader.value(0)?;
        if reader.position != bits.len() {
            return Err(ValueError::TrailingBytes);
        }
        Ok(value)
    }
}

fn write_number(number: f64, into: &mut Vec<u8>) {
    let is_smi = number.fract() == 0.0 && (SMI_MIN..=SMI_MAX).contains(&number) && !(number == 0.0 && number.is_sign_negative());
    if is_smi {
        into.push(INT32);
        let value = number as i32;
        write_var_int(u64::from(((value << 1) ^ (value >> 31)) as u32), into);
    } else {
        into.push(DOUBLE);
        into.extend_from_slice(&number.to_le_bytes());
    }
}

fn write_string(text: &str, into: &mut Vec<u8>) {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.iter().all(|unit| *unit <= 0xff) {
        into.push(ONE_BYTE_STRING);
        write_var_int(units.len() as u64, into);
        into.extend(units.iter().map(|unit| *unit as u8));
        return;
    }
    let byte_length = units.len() * 2;
    if (into.len() + 1 + var_int_length(byte_length as u64)) & 1 != 0 {
        into.push(PADDING);
    }
    into.push(TWO_BYTE_STRING);
    write_var_int(byte_length as u64, into);
    for unit in units {
        into.extend_from_slice(&unit.to_le_bytes());
    }
}

struct Reader<'a> {
    bits: &'a [u8],
    position: usize,
}

impl<'a> Reader<'a> {
    fn peek(&self) -> Option<u8> {
        self.bits.get(self.position).copied()
    }

    fn byte(&mut self) -> Result<u8, ValueError> {
        let byte = self.peek().ok_or(ValueError::Truncated)?;
        self.position += 1;
        Ok(byte)
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8], ValueError> {
        let end = self.position.checked_add(length).ok_or(ValueError::Truncated)?;
        let bytes = self.bits.get(self.position..end).ok_or(ValueError::Truncated)?;
        self.position = end;
        Ok(bytes)
    }

    fn var_int_u32(&mut self) -> Result<u32, ValueError> {
        let mut value: u32 = 0;
        let mut shift = 0u32;
        loop {
            let byte = self.byte()?;
            if shift < 32 {
                value |= u32::from(byte & 0x7f) << shift;
            }
            shift += 7;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
    }

    fn tag(&mut self) -> Result<u8, ValueError> {
        loop {
            let tag = self.byte()?;
            if tag != PADDING {
                return Ok(tag);
            }
        }
    }

    fn peek_tag(&self) -> Result<u8, ValueError> {
        self.bits[self.position..].iter().copied().find(|tag| *tag != PADDING).ok_or(ValueError::Truncated)
    }

    fn double(&mut self) -> Result<f64, ValueError> {
        let bytes = self.take(8)?;
        Ok(f64::from_le_bytes(bytes.try_into().expect("take returned eight bytes")))
    }

    fn string_after_tag(&mut self, tag: u8) -> Result<String, ValueError> {
        let byte_length = self.var_int_u32()? as usize;
        let bytes = self.take(byte_length)?;
        match tag {
            ONE_BYTE_STRING => Ok(bytes.iter().map(|byte| char::from(*byte)).collect()),
            TWO_BYTE_STRING => {
                if byte_length % 2 != 0 {
                    return Err(ValueError::InvalidString);
                }
                let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
                String::from_utf16(&units).map_err(|_| ValueError::UnpairedSurrogate)
            }
            _ => Err(ValueError::UnsupportedTag(tag)),
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value, ValueError> {
        if depth > MAXIMUM_DEPTH {
            return Err(ValueError::TooDeep);
        }
        let tag = self.tag()?;
        match tag {
            UNDEFINED => Ok(Value::Undefined),
            NULL => Ok(Value::Null),
            TRUE => Ok(Value::Bool(true)),
            FALSE => Ok(Value::Bool(false)),
            INT32 => {
                let zigzag = self.var_int_u32()?;
                let value = ((zigzag >> 1) as i32) ^ -((zigzag & 1) as i32);
                Ok(Value::Number(f64::from(value)))
            }
            DOUBLE => self.double().map(Value::Number),
            ONE_BYTE_STRING | TWO_BYTE_STRING => self.string_after_tag(tag).map(Value::String),
            DATE => self.double().map(Value::Date),
            BEGIN_DENSE_ARRAY => {
                let length = self.var_int_u32()?;
                if length as usize > self.bits.len() - self.position {
                    return Err(ValueError::Truncated);
                }
                let mut items = Vec::new();
                for _ in 0..length {
                    if self.peek_tag()? == b'-' {
                        return Err(ValueError::ArrayHole);
                    }
                    items.push(self.value(depth + 1)?);
                }
                if self.tag()? != END_DENSE_ARRAY {
                    return Err(ValueError::ArrayProperties);
                }
                let properties = self.var_int_u32()?;
                let expected_length = self.var_int_u32()?;
                if properties != 0 || expected_length != length {
                    return Err(ValueError::CountMismatch);
                }
                Ok(Value::Array(items))
            }
            BEGIN_OBJECT => {
                let mut properties: Vec<(String, Value)> = Vec::new();
                loop {
                    let key_tag = self.tag()?;
                    if key_tag == END_OBJECT {
                        break;
                    }
                    if key_tag != ONE_BYTE_STRING && key_tag != TWO_BYTE_STRING {
                        return Err(match key_tag {
                            INT32 | DOUBLE => ValueError::NonStringPropertyKey,
                            other => ValueError::UnsupportedTag(other),
                        });
                    }
                    let key = self.string_after_tag(key_tag)?;
                    if is_array_index(&key) {
                        return Err(ValueError::IndexPropertyKey);
                    }
                    if properties.iter().any(|(earlier, _)| *earlier == key) {
                        return Err(ValueError::DuplicatePropertyKey);
                    }
                    let value = self.value(depth + 1)?;
                    properties.push((key, value));
                }
                if self.var_int_u32()? as usize != properties.len() {
                    return Err(ValueError::CountMismatch);
                }
                Ok(Value::Object(properties))
            }
            other => Err(ValueError::UnsupportedTag(other)),
        }
    }
}
