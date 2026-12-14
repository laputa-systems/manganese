use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;
use zeroize::{Zeroize, Zeroizing};

use crate::{Error, Extractability, KeyUsage};

/// The members of a JSON Web Key.
///
/// Members keep their JSON types, so a wrong type is reported when an algorithm
/// reads that member. Serialization orders members by name, as Chromium does.
#[derive(Clone, Default, Eq, PartialEq)]
pub struct JsonWebKey(BTreeMap<String, Value>);

impl std::fmt::Debug for JsonWebKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JsonWebKey").field("members", &self.0.keys()).finish()
    }
}

impl Drop for JsonWebKey {
    fn drop(&mut self) {
        for value in self.0.values_mut() {
            if let Value::String(text) = value {
                text.zeroize();
            }
        }
    }
}

const ENCRYPTION_OPERATIONS: &[&str] = &["encrypt", "decrypt", "wrapKey", "unwrapKey", "deriveKey", "deriveBits",
    "encapsulateKey", "encapsulateBits", "decapsulateKey", "decapsulateBits"];
const SIGNATURE_OPERATIONS: &[&str] = &["sign", "verify"];

/// The `kty` values of the supported algorithms.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JwkKeyType {
    Oct,
    Rsa,
    Ec,
    Okp,
    Akp,
}

impl JwkKeyType {
    pub fn name(self) -> &'static str {
        match self { Self::Oct => "oct", Self::Rsa => "RSA", Self::Ec => "EC", Self::Okp => "OKP", Self::Akp => "AKP" }
    }
}

/// The JSON type a member must have.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JsonType {
    String,
    List,
    Boolean,
}

impl JsonType {
    pub(crate) fn name(self) -> &'static str {
        match self { Self::String => "string", Self::List => "list", Self::Boolean => "boolean" }
    }
}

/// What an import requires of a key's policy members.
pub(crate) struct Expected<'a> {
    pub(crate) kty: JwkKeyType,
    pub(crate) extractable: Extractability,
    pub(crate) usages: &'a [KeyUsage],
}

impl JsonWebKey {
    /// Parses an unwrapped key with the JSON extensions Chromium accepts: a byte
    /// order mark, comments, `\x` escapes and unescaped line breaks in strings.
    pub fn from_json(bytes: &[u8]) -> Result<Self, Error> {
        let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
        let mut reader = serde_json_lenient::Deserializer::from_slice_with_options(bytes, false, true, false, false, true);
        reader.set_allow_comments(true);
        reader.set_ignore_trailing_commas(false);
        BTreeMap::deserialize(&mut reader)
            .and_then(|members| reader.end().map(|()| Self(members)))
            .map_err(|_| Error::JwkNotDictionary)
    }

    pub fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec(&self.0).expect("a map with string keys serializes")
    }

    pub fn string(&self, member: &str) -> Option<&str> {
        self.0.get(member).and_then(Value::as_str)
    }

    pub fn contains(&self, member: &str) -> bool {
        self.0.contains_key(member)
    }

    pub fn set_string(&mut self, member: &str, value: impl Into<String>) {
        self.0.insert(member.into(), Value::String(value.into()));
    }

    pub fn set_strings(&mut self, member: &str, values: impl IntoIterator<Item = impl Into<String>>) {
        self.0.insert(member.into(), values.into_iter().map(|value| Value::String(value.into())).collect());
    }

    pub fn set_bool(&mut self, member: &str, value: bool) {
        self.0.insert(member.into(), Value::Bool(value));
    }

    pub fn remove(&mut self, member: &str) {
        self.0.remove(member);
    }

    pub(crate) fn exported(kty: JwkKeyType, usages: &[KeyUsage]) -> Self {
        let mut jwk = Self::default();
        jwk.set_string("kty", kty.name());
        jwk.set_strings("key_ops", usages.iter().map(|usage| usage.name()));
        jwk.set_bool("ext", true);
        jwk
    }

    pub(crate) fn set_bytes(&mut self, member: &str, bytes: &[u8]) {
        self.set_string(member, encode(bytes));
    }

    /// Checks `kty`, `ext`, `use` and `key_ops`, in Chromium's order.
    pub(crate) fn check_policy(&self, expected: Expected<'_>) -> Result<(), Error> {
        if self.required_string("kty")? != expected.kty.name() {
            return Err(Error::JwkUnexpectedKty(expected.kty));
        }
        let extractable = expected.extractable == Extractability::Extractable;
        match self.0.get("ext") {
            Some(Value::Bool(false)) if extractable => return Err(Error::JwkExtInconsistent),
            Some(Value::Bool(_)) | None => {}
            Some(_) => return Err(Error::JwkMemberWrongType { member: "ext", expected: JsonType::Boolean }),
        }
        let operations = self.key_operations()?;
        if let Some(operations) = &operations
            && expected.usages.iter().any(|usage| !operations.contains(&usage.name()))
        {
            return Err(Error::JwkKeyOpsInconsistent);
        }
        let permitted = match self.optional_string("use")? {
            None => return Ok(()),
            Some("enc") => ENCRYPTION_OPERATIONS,
            Some("sig") => SIGNATURE_OPERATIONS,
            Some(_) => return Err(Error::JwkUnrecognizedUse),
        };
        if expected.usages.iter().any(|usage| !permitted.contains(&usage.name())) {
            return Err(Error::JwkUseInconsistent);
        }
        let conflicts = |name: &&str| ENCRYPTION_OPERATIONS.iter().chain(SIGNATURE_OPERATIONS).any(|known| known == name) && !permitted.contains(name);
        if operations.is_some_and(|operations| operations.iter().any(conflicts)) {
            return Err(Error::JwkUseAndKeyOpsInconsistent);
        }
        Ok(())
    }

    fn key_operations(&self) -> Result<Option<Vec<&str>>, Error> {
        let values = match self.0.get("key_ops") {
            None => return Ok(None),
            Some(Value::Array(values)) => values,
            Some(_) => return Err(Error::JwkMemberWrongType { member: "key_ops", expected: JsonType::List }),
        };
        let mut operations = Vec::with_capacity(values.len());
        for (index, value) in values.iter().enumerate() {
            let operation = value.as_str().ok_or(Error::JwkKeyOpWrongType { index })?;
            if operations.contains(&operation) {
                return Err(Error::JwkDuplicateKeyOps);
            }
            operations.push(operation);
        }
        Ok(Some(operations))
    }

    /// Rejects an `alg` member other than one of `accepted`.
    pub(crate) fn check_algorithm(&self, accepted: &[&str]) -> Result<(), Error> {
        match self.optional_string("alg")? {
            Some(alg) if !accepted.contains(&alg) => Err(Error::JwkAlgorithmInconsistent),
            _ => Ok(()),
        }
    }

    pub(crate) fn optional_string(&self, member: &'static str) -> Result<Option<&str>, Error> {
        match self.0.get(member) {
            None => Ok(None),
            Some(Value::String(text)) => Ok(Some(text)),
            Some(_) => Err(Error::JwkMemberWrongType { member, expected: JsonType::String }),
        }
    }

    pub(crate) fn required_string(&self, member: &'static str) -> Result<&str, Error> {
        self.optional_string(member)?.ok_or(Error::JwkMemberMissing(member))
    }

    pub(crate) fn bytes(&self, member: &'static str) -> Result<Zeroizing<Vec<u8>>, Error> {
        decode(self.required_string(member)?).ok_or(Error::JwkBase64(member))
    }

    pub(crate) fn octets(&self, member: &'static str, expected: usize) -> Result<Zeroizing<Vec<u8>>, Error> {
        let bytes = self.bytes(member)?;
        if bytes.len() != expected {
            return Err(Error::JwkOctetStringLength { member, expected, actual: bytes.len() });
        }
        Ok(bytes)
    }

    pub(crate) fn integer(&self, member: &'static str) -> Result<Zeroizing<Vec<u8>>, Error> {
        let bytes = self.bytes(member)?;
        match bytes.as_slice() {
            [] => Err(Error::JwkEmptyInteger(member)),
            [0, _, ..] => Err(Error::JwkIntegerLeadingZero(member)),
            _ => Ok(bytes),
        }
    }
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let value = (u32::from(chunk[0]) << 16) | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8) | u32::from(*chunk.get(2).unwrap_or(&0));
        out.push(ALPHABET[((value >> 18) & 63) as usize] as char);
        out.push(ALPHABET[((value >> 12) & 63) as usize] as char);
        if chunk.len() > 1 { out.push(ALPHABET[((value >> 6) & 63) as usize] as char); }
        if chunk.len() > 2 { out.push(ALPHABET[(value & 63) as usize] as char); }
    }
    out
}

fn decode(text: &str) -> Option<Zeroizing<Vec<u8>>> {
    if text.len() % 4 == 1 { return None; }
    let mut out = Zeroizing::new(Vec::new());
    let mut value = 0u32;
    let mut bits = 0;
    for byte in text.bytes() {
        let digit = ALPHABET.iter().position(|item| *item == byte)?;
        value = (value << 6) | digit as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((value >> bits) as u8);
        }
    }
    Some(out)
}
