use serde::Deserialize;
use serde_json::{Value, json};
use web_crypto::{AesCbcKey, AesGcmKey, DerivedKeyAlgorithm, Error, ExportedKey, Extractability::*, HashAlgorithm, HkdfKey,
    HkdfParameters, HmacKey, KeyFormat, KeyUsage, Pbkdf2Hash, Pbkdf2Key, Pbkdf2Parameters, export_key, random_uuid};

#[derive(Deserialize)]
enum Algorithm {
    #[serde(rename = "AES-CBC")]
    Cbc,
    #[serde(rename = "AES-GCM")]
    Gcm,
    #[serde(rename = "HKDF")]
    Hkdf,
    #[serde(rename = "PBKDF2")]
    Pbkdf2,
}

#[derive(Deserialize)]
enum Target {
    #[serde(rename = "AES-CBC")]
    Cbc,
    #[serde(rename = "AES-CTR")]
    Ctr,
    #[serde(rename = "AES-GCM")]
    Gcm,
    #[serde(rename = "AES-KW")]
    Kw,
    #[serde(rename = "HMAC")]
    Hmac,
}

#[derive(Deserialize)]
enum Hash {
    #[serde(rename = "SHA-1")]
    Sha1,
    #[serde(rename = "SHA-256")]
    Sha256,
    #[serde(rename = "SHA-384")]
    Sha384,
    #[serde(rename = "SHA-512")]
    Sha512,
}

#[derive(Clone, Copy, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Operation {
    Encrypt,
    Decrypt,
    Wrap,
    DeriveBits,
    DeriveKey,
    Uuid,
}

#[derive(Deserialize)]
struct Case {
    name: Algorithm,
    operation: Operation,
    key: Vec<u8>,
    input: Vec<u8>,
    iv: Vec<u8>,
    aad: Vec<u8>,
    tag: u16,
    hash: Hash,
    bits: Option<u16>,
    target: Target,
}

/// The DOMException name a case rejects with.
struct Rejection(&'static str);

impl From<Error> for Rejection {
    fn from(error: Error) -> Self {
        Self(error.name())
    }
}

fn target_key(bytes: &[u8]) -> Result<HmacKey, Error> {
    HmacKey::import_raw(bytes, HashAlgorithm::Sha256, Extractable, &[KeyUsage::Sign])
}

fn observe(case: Case) -> Result<Value, Rejection> {
    use KeyUsage::{Decrypt, DeriveBits, DeriveKey, Encrypt, Sign, UnwrapKey, WrapKey};
    if case.operation == Operation::Uuid {
        let uuid = random_uuid()?;
        let bytes = uuid.as_bytes();
        let valid = bytes.len() == 36 && bytes[14] == b'4' && b"89ab".contains(&bytes[19])
            && bytes.iter().enumerate().all(|(index, byte)| match index {
                8 | 13 | 18 | 23 => *byte == b'-',
                _ => byte.is_ascii_digit() || (b'a'..=b'f').contains(byte),
            });
        return Ok(json!(valid));
    }
    let (hash, pbkdf_hash) = match case.hash {
        Hash::Sha1 => (HashAlgorithm::Sha1, Pbkdf2Hash::Sha1),
        Hash::Sha256 => (HashAlgorithm::Sha256, Pbkdf2Hash::Sha256),
        Hash::Sha384 => (HashAlgorithm::Sha384, Pbkdf2Hash::Sha384),
        Hash::Sha512 => (HashAlgorithm::Sha512, Pbkdf2Hash::Sha512),
    };
    match case.name {
        Algorithm::Gcm => {
            if case.operation == Operation::Wrap {
                let key = AesGcmKey::import_raw(&case.key, Extractable, &[WrapKey, UnwrapKey])?;
                let target = target_key(&case.input)?.export_raw()?;
                let wrapped = key.wrap_key(&case.iv, &case.aad, case.tag, &target)?;
                let imported = target_key(&key.unwrap_key(&case.iv, &case.aad, case.tag, &wrapped)?)?;
                return Ok(json!([wrapped, imported.export_raw()?]));
            }
            let key = AesGcmKey::import_raw(&case.key, Extractable, &[Encrypt, Decrypt])?;
            if case.operation == Operation::Decrypt {
                return Ok(json!(key.decrypt(&case.iv, &case.aad, case.tag, &case.input)?));
            }
            let encrypted = key.encrypt(&case.iv, &case.aad, case.tag, &case.input)?;
            let decrypted = key.decrypt(&case.iv, &case.aad, case.tag, &encrypted)?;
            let mut rejected = encrypted.clone();
            *rejected.last_mut().expect("GCM output includes a tag") ^= 1;
            let tampered = match key.decrypt(&case.iv, &case.aad, case.tag, &rejected) {
                Ok(_) => true,
                Err(Error::Operation) => false,
                Err(other) => return Err(other.into()),
            };
            Ok(json!([encrypted, decrypted, tampered]))
        }
        Algorithm::Cbc => {
            let key = AesCbcKey::import_raw(&case.key, Extractable, &[WrapKey, UnwrapKey])?;
            let target = target_key(&case.input)?.export_raw()?;
            let wrapped = key.wrap_key(&case.iv, &target)?;
            let imported = target_key(&key.unwrap_key(&case.iv, &wrapped)?)?;
            Ok(json!([wrapped, imported.export_raw()?]))
        }
        Algorithm::Hkdf | Algorithm::Pbkdf2 => {
            let params = HkdfParameters { hash, salt: &case.aad, info: &case.input };
            if case.operation == Operation::DeriveBits {
                let key = HkdfKey::import_raw(&case.key, NonExtractable, &[DeriveBits])?;
                return Ok(json!(key.derive_bits(params, case.bits.map(usize::from))?));
            }
            // Web IDL rejects an AES derived key algorithm without its required `length`.
            let aes_length = || case.bits.ok_or(Rejection("TypeError"));
            let (algorithm, usage) = match case.target {
                Target::Cbc => (DerivedKeyAlgorithm::AesCbc(aes_length()?), Encrypt),
                Target::Ctr => (DerivedKeyAlgorithm::AesCtr(aes_length()?), Encrypt),
                Target::Gcm => (DerivedKeyAlgorithm::AesGcm(aes_length()?), Encrypt),
                Target::Kw => (DerivedKeyAlgorithm::AesKw(aes_length()?), WrapKey),
                Target::Hmac => (DerivedKeyAlgorithm::Hmac { hash, length_bits: case.bits.map(u32::from) }, Sign),
            };
            let result = match case.name {
                Algorithm::Hkdf => HkdfKey::import_raw(&case.key, NonExtractable, &[DeriveKey])?
                    .derive_key(params, algorithm, Extractable, &[usage])?,
                Algorithm::Pbkdf2 => {
                    let params = Pbkdf2Parameters { hash: pbkdf_hash, salt: &case.aad, iterations: 2 };
                    Pbkdf2Key::import_raw(&case.key, NonExtractable, &[DeriveKey])?
                        .derive_key(params, algorithm, Extractable, &[usage])?
                }
                _ => unreachable!("expected KDF"),
            };
            let ExportedKey::Bytes(raw) = export_key(KeyFormat::Raw, &result)? else { unreachable!("raw export yields bytes") };
            Ok(json!(raw))
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cases: Vec<Case> = serde_json::from_reader(std::io::stdin().lock())?;
    let results: Vec<_> = cases.into_iter().map(|case| match observe(case) {
        Ok(value) => json!({"ok": value}),
        Err(Rejection(name)) => json!({"error": name}),
    }).collect();
    serde_json::to_writer(std::io::stdout().lock(), &results)?;
    Ok(())
}
