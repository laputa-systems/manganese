use crate::{Error, Extractability, KeyUsage};
use zeroize::Zeroizing;

/// Members of a symmetric JSON Web Key, after Web IDL conversion.
#[derive(Clone, Default, Eq, PartialEq)]
pub struct JsonWebKey {
    pub kty: Option<String>,
    pub k: Option<String>,
    pub alg: Option<String>,
    pub key_use: Option<String>,
    pub key_ops: Option<Vec<String>>,
    pub ext: Option<bool>,
}

impl std::fmt::Debug for JsonWebKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JsonWebKey").field("kty", &self.kty).field("k", &self.k.as_ref().map(|_| "[REDACTED]"))
            .field("alg", &self.alg).field("key_use", &self.key_use).field("key_ops", &self.key_ops).field("ext", &self.ext).finish()
    }
}

pub(crate) fn import(jwk: &JsonWebKey, extractable: Extractability, usages: &[KeyUsage], key_use: &str) -> Result<Zeroizing<Vec<u8>>, Error> {
    if jwk.kty.as_deref() != Some("oct") { return Err(Error::Data); }
    let bytes = decode(jwk.k.as_deref().ok_or(Error::Data)?)?;
    validate_policy(jwk.key_use.as_deref(), jwk.key_ops.as_deref(), jwk.ext, extractable, usages, key_use)?;
    Ok(bytes)
}

pub(crate) fn validate_policy(declared_use: Option<&str>, key_ops: Option<&[String]>, ext: Option<bool>,
    extractable: Extractability, usages: &[KeyUsage], key_use: &str) -> Result<(), Error> {
    if !usages.is_empty() && declared_use.is_some_and(|value| value != key_use) { return Err(Error::Data); }
    if let Some(ops) = key_ops
        && (ops.iter().enumerate().any(|(i, op)| ops[..i].contains(op)) || usages.iter().any(|usage| !ops.iter().any(|op| op == usage.name()))) { return Err(Error::Data); }
    if ext == Some(false) && extractable == Extractability::Extractable { return Err(Error::Data); }
    Ok(())
}

pub(crate) fn export(bytes: &[u8], usages: &[KeyUsage], alg: &str) -> JsonWebKey {
    JsonWebKey { kty: Some("oct".into()), k: Some(encode(bytes)), alg: Some(alg.into()), key_use: None,
        key_ops: Some(usages.iter().map(|usage| usage.name().into()).collect()), ext: Some(true) }
}

impl KeyUsage {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Encrypt => "encrypt", Self::Decrypt => "decrypt", Self::WrapKey => "wrapKey", Self::UnwrapKey => "unwrapKey",
            Self::Sign => "sign", Self::Verify => "verify", Self::DeriveBits => "deriveBits", Self::DeriveKey => "deriveKey",
        }
    }
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

pub(crate) fn encode(bytes: &[u8]) -> String {
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let value = (u32::from(chunk[0]) << 16) | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8) | u32::from(*chunk.get(2).unwrap_or(&0));
        out.push(ALPHABET[((value >> 18) & 63) as usize] as char);
        out.push(ALPHABET[((value >> 12) & 63) as usize] as char);
        if chunk.len() > 1 { out.push(ALPHABET[((value >> 6) & 63) as usize] as char); }
        if chunk.len() > 2 { out.push(ALPHABET[(value & 63) as usize] as char); }
    }
    out
}

pub(crate) fn decode(text: &str) -> Result<Zeroizing<Vec<u8>>, Error> {
    if text.len() % 4 == 1 { return Err(Error::Data); }
    let mut out = Zeroizing::new(Vec::new());
    let mut value = 0u32;
    let mut bits = 0;
    for byte in text.bytes() {
        let digit = ALPHABET.iter().position(|item| *item == byte).ok_or(Error::Data)?;
        value = (value << 6) | digit as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((value >> bits) as u8);
        }
    }
    Ok(out)
}
