//! Runs the `script.js` steps of the Web Crypto box against this backend.
//!
//! It stands in for the script binding: it converts the JSON arguments and adds
//! the prefix Blink puts on exceptions thrown before a promise is created.

use std::collections::HashMap;

use serde::Deserialize;
use serde_json::{Value, json};
use web_crypto::{
    CipherParameters, CryptoKey, DeriveParameters, DerivedKeyAlgorithm, EcAlgorithm, Error, ExportedKey, Extractability,
    GenerateAlgorithm, GeneratedKey, HashAlgorithm, HkdfParameters, ImportAlgorithm, JsonWebKey, KeyAlgorithm, KeyData,
    KeyFormat, KeyType, KeyUsage, NamedCurve, OkpAlgorithm, Pbkdf2Hash, Pbkdf2Parameters, RsaAlgorithm, SignatureAlgorithm,
    decrypt, derive_bits, derive_key, digest, encrypt, export_key, generate_key, get_random_values, import_key, public_key,
    sign, unwrap_key, verify, wrap_key,
};

#[derive(Clone, Copy, Deserialize)]
enum Name {
    #[serde(rename = "AES-CBC")]
    AesCbc,
    #[serde(rename = "AES-CTR")]
    AesCtr,
    #[serde(rename = "AES-GCM")]
    AesGcm,
    #[serde(rename = "AES-KW")]
    AesKw,
    #[serde(rename = "ChaCha20-Poly1305")]
    ChaCha20Poly1305,
    #[serde(rename = "HMAC")]
    Hmac,
    #[serde(rename = "HKDF")]
    Hkdf,
    #[serde(rename = "PBKDF2")]
    Pbkdf2,
    #[serde(rename = "ECDSA")]
    Ecdsa,
    #[serde(rename = "ECDH")]
    Ecdh,
    Ed25519,
    X25519,
    #[serde(rename = "RSA-PSS")]
    RsaPss,
    #[serde(rename = "RSASSA-PKCS1-v1_5")]
    RsaPkcs1v15,
    #[serde(rename = "RSA-OAEP")]
    RsaOaep,
    #[serde(rename = "SHA-1")]
    Sha1,
    #[serde(rename = "SHA-256")]
    Sha256,
    #[serde(rename = "SHA-384")]
    Sha384,
    #[serde(rename = "SHA-512")]
    Sha512,
}

#[derive(Clone, Copy, Deserialize)]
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

impl From<Hash> for HashAlgorithm {
    fn from(hash: Hash) -> Self {
        match hash { Hash::Sha1 => Self::Sha1, Hash::Sha256 => Self::Sha256, Hash::Sha384 => Self::Sha384, Hash::Sha512 => Self::Sha512 }
    }
}

impl From<Hash> for Pbkdf2Hash {
    fn from(hash: Hash) -> Self {
        match hash { Hash::Sha1 => Self::Sha1, Hash::Sha256 => Self::Sha256, Hash::Sha384 => Self::Sha384, Hash::Sha512 => Self::Sha512 }
    }
}

#[derive(Clone, Copy, Deserialize)]
enum Curve {
    #[serde(rename = "P-256")]
    P256,
    #[serde(rename = "P-384")]
    P384,
    #[serde(rename = "P-521")]
    P521,
}

impl From<Curve> for NamedCurve {
    fn from(curve: Curve) -> Self {
        match curve { Curve::P256 => Self::P256, Curve::P384 => Self::P384, Curve::P521 => Self::P521 }
    }
}

#[derive(Clone, Deserialize)]
#[serde(untagged)]
enum Data {
    Bytes(Vec<u8>),
    Ref { r#ref: usize },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Parameters {
    name: Name,
    hash: Option<Hash>,
    length: Option<u32>,
    named_curve: Option<Curve>,
    iv: Option<Data>,
    counter: Option<Data>,
    additional_data: Option<Data>,
    label: Option<Data>,
    salt: Option<Data>,
    info: Option<Data>,
    iterations: Option<u32>,
    tag_length: Option<u16>,
    salt_length: Option<u32>,
    modulus_length: Option<usize>,
    public_exponent: Option<Vec<u8>>,
    public: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Algorithm {
    Name(Name),
    Parameters(Box<Parameters>),
}

impl Algorithm {
    fn name(&self) -> Name {
        match self { Self::Name(name) => *name, Self::Parameters(parameters) => parameters.name }
    }

    fn parameters(&self) -> Option<&Parameters> {
        match self { Self::Name(_) => None, Self::Parameters(parameters) => Some(parameters) }
    }

    fn get<T>(&self, member: impl FnOnce(&Parameters) -> Option<T>) -> Option<T> {
        self.parameters().and_then(member)
    }

    fn require<T>(&self, member: impl FnOnce(&Parameters) -> Option<T>) -> T {
        self.get(member).expect("the case provides every required algorithm member")
    }

    fn hash(&self) -> Hash {
        self.require(|parameters| parameters.hash)
    }

    fn curve(&self) -> NamedCurve {
        self.require(|parameters| parameters.named_curve).into()
    }

    fn length_u16(&self) -> u16 {
        u16::try_from(self.require(|parameters| parameters.length)).expect("the case names an unsigned short length")
    }

    fn rsa(&self) -> RsaAlgorithm {
        let hash = self.hash().into();
        match self.name() {
            Name::RsaPss => RsaAlgorithm::Pss(hash),
            Name::RsaPkcs1v15 => RsaAlgorithm::Pkcs1v15(hash),
            Name::RsaOaep => RsaAlgorithm::Oaep(hash),
            _ => unreachable!("not an RSA algorithm"),
        }
    }

    fn import(&self) -> ImportAlgorithm {
        match self.name() {
            Name::AesCbc => ImportAlgorithm::AesCbc,
            Name::AesCtr => ImportAlgorithm::AesCtr,
            Name::AesGcm => ImportAlgorithm::AesGcm,
            Name::AesKw => ImportAlgorithm::AesKw,
            Name::ChaCha20Poly1305 => ImportAlgorithm::ChaCha20Poly1305,
            Name::Hmac => ImportAlgorithm::Hmac { hash: self.hash().into(), length_bits: self.get(|p| p.length) },
            Name::Hkdf => ImportAlgorithm::Hkdf,
            Name::Pbkdf2 => ImportAlgorithm::Pbkdf2,
            Name::Ecdsa => ImportAlgorithm::Ec(EcAlgorithm::Ecdsa(self.curve())),
            Name::Ecdh => ImportAlgorithm::Ec(EcAlgorithm::Ecdh(self.curve())),
            Name::Ed25519 => ImportAlgorithm::Okp(OkpAlgorithm::Ed25519),
            Name::X25519 => ImportAlgorithm::Okp(OkpAlgorithm::X25519),
            Name::RsaPss | Name::RsaPkcs1v15 | Name::RsaOaep => ImportAlgorithm::Rsa(self.rsa()),
            Name::Sha1 | Name::Sha256 | Name::Sha384 | Name::Sha512 => unreachable!("a digest has no keys"),
        }
    }

    fn derived(&self) -> DerivedKeyAlgorithm {
        match self.name() {
            Name::AesCbc => DerivedKeyAlgorithm::AesCbc(self.length_u16()),
            Name::AesCtr => DerivedKeyAlgorithm::AesCtr(self.length_u16()),
            Name::AesGcm => DerivedKeyAlgorithm::AesGcm(self.length_u16()),
            Name::AesKw => DerivedKeyAlgorithm::AesKw(self.length_u16()),
            Name::ChaCha20Poly1305 => DerivedKeyAlgorithm::ChaCha20Poly1305,
            Name::Hmac => DerivedKeyAlgorithm::Hmac { hash: self.hash().into(), length_bits: self.get(|p| p.length) },
            Name::Hkdf => DerivedKeyAlgorithm::Hkdf,
            Name::Pbkdf2 => DerivedKeyAlgorithm::Pbkdf2,
            _ => unreachable!("not a derived key algorithm"),
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "do", rename_all = "camelCase", rename_all_fields = "camelCase")]
enum Action {
    Import { r#as: String, format: String, data: Value, alg: Algorithm, extractable: bool, usages: Vec<String> },
    Generate { r#as: String, alg: Algorithm, extractable: bool, usages: Vec<String> },
    Export { key: String, format: String },
    PublicKey { r#as: String, key: String, usages: Vec<String> },
    Digest { alg: Algorithm, data: Data },
    Encrypt { alg: Algorithm, key: String, data: Data },
    Decrypt { alg: Algorithm, key: String, data: Data },
    Sign { alg: Algorithm, key: String, data: Data },
    Verify { alg: Algorithm, key: String, signature: Data, data: Data },
    DeriveBits { alg: Algorithm, key: String, length: Option<usize> },
    DeriveKey { r#as: String, alg: Algorithm, key: String, derived: Algorithm, extractable: bool, usages: Vec<String> },
    Wrap { format: String, key: String, wrapping: String, alg: Algorithm },
    Unwrap { r#as: String, format: String, data: Data, unwrapping: String, alg: Algorithm, key_alg: Algorithm, extractable: bool, usages: Vec<String> },
    RandomValues { length: usize },
}

#[derive(Deserialize)]
struct Step {
    #[serde(flatten)]
    action: Action,
    #[serde(default)]
    opaque: bool,
}

#[derive(Default)]
struct Session {
    keys: HashMap<String, CryptoKey>,
    results: Vec<Value>,
}

fn usages(names: &[String]) -> Result<Vec<KeyUsage>, Error> {
    names.iter().map(|name| KeyUsage::parse(name)).collect()
}

fn policy(extractable: bool) -> Extractability {
    if extractable { Extractability::Extractable } else { Extractability::NonExtractable }
}

fn hash_name(hash: HashAlgorithm) -> &'static str {
    match hash { HashAlgorithm::Sha1 => "SHA-1", HashAlgorithm::Sha256 => "SHA-256", HashAlgorithm::Sha384 => "SHA-384", HashAlgorithm::Sha512 => "SHA-512" }
}

fn describe(key: &CryptoKey) -> Value {
    let algorithm = key.algorithm();
    let mut shape = json!({"name": algorithm.name().name()});
    match algorithm {
        KeyAlgorithm::AesCbc { length } | KeyAlgorithm::AesCtr { length } | KeyAlgorithm::AesGcm { length }
        | KeyAlgorithm::AesKw { length } => shape["length"] = json!(length),
        KeyAlgorithm::Hmac { hash, length } => {
            shape["hash"] = json!(hash_name(hash));
            shape["length"] = json!(length);
        }
        KeyAlgorithm::Ec(algorithm) => shape["namedCurve"] = json!(algorithm.curve().name()),
        KeyAlgorithm::Rsa { algorithm, modulus_length, public_exponent } => {
            let (RsaAlgorithm::Pss(hash) | RsaAlgorithm::Pkcs1v15(hash) | RsaAlgorithm::Oaep(hash)) = algorithm;
            shape["hash"] = json!(hash_name(hash));
            shape["modulusLength"] = json!(modulus_length);
            shape["publicExponent"] = json!(public_exponent);
        }
        KeyAlgorithm::ChaCha20Poly1305 | KeyAlgorithm::Hkdf | KeyAlgorithm::Pbkdf2 | KeyAlgorithm::Okp(_) => {}
    }
    let kind = match key.key_type() { KeyType::Secret => "secret", KeyType::Public => "public", KeyType::Private => "private" };
    json!({
        "type": kind,
        "extractable": key.extractability() == Extractability::Extractable,
        "usages": key.usages().iter().map(|usage| usage.name()).collect::<Vec<_>>(),
        "algorithm": shape,
    })
}

fn jwk_value(jwk: &JsonWebKey) -> Value {
    serde_json::from_slice(&jwk.to_json()).expect("an exported JWK is JSON")
}

/// Keeps the shape of a random value and drops its content.
fn redact(value: Value) -> Value {
    match value {
        Value::Array(items) => json!(items.len()),
        Value::Object(members) => members.into_iter().map(|(name, member)| match member {
            Value::String(text) if ["k", "x", "y", "d", "n"].contains(&name.as_str()) => (name, json!(text.len())),
            member => (name, member),
        }).collect(),
        other => other,
    }
}

impl Session {
    fn key(&self, name: &str) -> &CryptoKey {
        self.keys.get(name).expect("the case creates a key before using it")
    }

    fn value(&self, index: usize) -> &Value {
        &self.results[index]
    }

    fn bytes(&self, data: &Data) -> Vec<u8> {
        match data {
            Data::Bytes(bytes) => bytes.clone(),
            Data::Ref { r#ref } => serde_json::from_value(self.value(*r#ref).clone()).expect("the referenced result is bytes"),
        }
    }

    fn optional_bytes(&self, data: Option<&Data>) -> Vec<u8> {
        data.map(|data| self.bytes(data)).unwrap_or_default()
    }

    fn import_data(&self, format: KeyFormat, data: &Value) -> (Option<JsonWebKey>, Vec<u8>) {
        let resolved = data.get("ref").and_then(Value::as_u64)
            .map(|index| self.value(usize::try_from(index).expect("a step index fits")).clone())
            .unwrap_or_else(|| data.clone());
        if format == KeyFormat::Jwk {
            let json = serde_json::to_vec(&resolved).expect("JSON serializes");
            (Some(JsonWebKey::from_json(&json).expect("a JWK argument is an object")), Vec::new())
        } else {
            (None, serde_json::from_value(resolved).expect("non-JWK key data is bytes"))
        }
    }

    fn store(&mut self, name: &str, key: CryptoKey) -> Value {
        let description = describe(&key);
        self.keys.insert(name.to_string(), key);
        description
    }

    fn with_cipher<T>(&self, algorithm: &Algorithm, operate: impl FnOnce(CipherParameters<'_>) -> T) -> T {
        let iv = self.optional_bytes(algorithm.parameters().and_then(|p| p.iv.as_ref()));
        let counter = self.optional_bytes(algorithm.parameters().and_then(|p| p.counter.as_ref()));
        let additional_data = self.optional_bytes(algorithm.parameters().and_then(|p| p.additional_data.as_ref()));
        let label = self.optional_bytes(algorithm.parameters().and_then(|p| p.label.as_ref()));
        let tag_length = algorithm.get(|p| p.tag_length);
        operate(match algorithm.name() {
            Name::AesCbc => CipherParameters::AesCbc { iv: &iv },
            Name::AesCtr => CipherParameters::AesCtr {
                counter: &counter,
                length: u8::try_from(algorithm.require(|p| p.length)).expect("the case names an octet counter length"),
            },
            Name::AesGcm => CipherParameters::AesGcm { iv: &iv, additional_data: &additional_data, tag_length },
            Name::AesKw => CipherParameters::AesKw,
            Name::ChaCha20Poly1305 => CipherParameters::ChaCha20Poly1305 { iv: &iv, additional_data: &additional_data, tag_length },
            Name::RsaOaep => CipherParameters::RsaOaep { label: &label },
            _ => unreachable!("not a cipher algorithm"),
        })
    }

    fn with_derivation<T>(&self, algorithm: &Algorithm, operate: impl FnOnce(DeriveParameters<'_>) -> T) -> T {
        let salt = self.optional_bytes(algorithm.parameters().and_then(|p| p.salt.as_ref()));
        let info = self.optional_bytes(algorithm.parameters().and_then(|p| p.info.as_ref()));
        let public = || self.key(&algorithm.require(|p| p.public.clone()));
        operate(match algorithm.name() {
            Name::Hkdf => DeriveParameters::Hkdf(HkdfParameters { hash: algorithm.hash().into(), salt: &salt, info: &info }),
            Name::Pbkdf2 => DeriveParameters::Pbkdf2(Pbkdf2Parameters {
                hash: algorithm.hash().into(),
                salt: &salt,
                iterations: algorithm.require(|p| p.iterations),
            }),
            Name::Ecdh => DeriveParameters::Ecdh { public: public() },
            Name::X25519 => DeriveParameters::X25519 { public: public() },
            _ => unreachable!("not a derivation algorithm"),
        })
    }

    fn signature(algorithm: &Algorithm) -> SignatureAlgorithm {
        match algorithm.name() {
            Name::Hmac => SignatureAlgorithm::Hmac,
            Name::Ecdsa => SignatureAlgorithm::Ecdsa { hash: algorithm.hash().into() },
            Name::Ed25519 => SignatureAlgorithm::Ed25519,
            Name::RsaPkcs1v15 => SignatureAlgorithm::RsaPkcs1v15,
            Name::RsaPss => SignatureAlgorithm::RsaPss { salt_length: algorithm.require(|p| p.salt_length) },
            _ => unreachable!("not a signature algorithm"),
        }
    }

    fn observe(&mut self, action: &Action) -> Result<Value, Error> {
        Ok(match action {
            Action::Import { r#as, format, data, alg, extractable, usages: names } => {
                let format = KeyFormat::parse(format)?;
                let (jwk, bytes) = self.import_data(format, data);
                let data = jwk.as_ref().map_or(KeyData::Bytes(&bytes), KeyData::Jwk);
                let key = import_key(format, data, alg.import(), policy(*extractable), &usages(names)?)?;
                self.store(r#as, key)
            }
            Action::Generate { r#as, alg, extractable, usages: names } => {
                let exponent = alg.get(|p| p.public_exponent.clone()).unwrap_or_default();
                let algorithm = match alg.name() {
                    Name::AesCbc => GenerateAlgorithm::AesCbc { length: alg.length_u16() },
                    Name::AesCtr => GenerateAlgorithm::AesCtr { length: alg.length_u16() },
                    Name::AesGcm => GenerateAlgorithm::AesGcm { length: alg.length_u16() },
                    Name::AesKw => GenerateAlgorithm::AesKw { length: alg.length_u16() },
                    Name::ChaCha20Poly1305 => GenerateAlgorithm::ChaCha20Poly1305,
                    Name::Hmac => GenerateAlgorithm::Hmac { hash: alg.hash().into(), length_bits: alg.get(|p| p.length) },
                    Name::Ecdsa => GenerateAlgorithm::Ec(EcAlgorithm::Ecdsa(alg.curve())),
                    Name::Ecdh => GenerateAlgorithm::Ec(EcAlgorithm::Ecdh(alg.curve())),
                    Name::Ed25519 => GenerateAlgorithm::Okp(OkpAlgorithm::Ed25519),
                    Name::X25519 => GenerateAlgorithm::Okp(OkpAlgorithm::X25519),
                    Name::RsaPss | Name::RsaPkcs1v15 | Name::RsaOaep => GenerateAlgorithm::Rsa {
                        algorithm: alg.rsa(),
                        modulus_bits: alg.require(|p| p.modulus_length),
                        public_exponent: &exponent,
                    },
                    _ => unreachable!("not a key generation algorithm"),
                };
                match generate_key(algorithm, policy(*extractable), &usages(names)?)? {
                    GeneratedKey::Secret(key) => self.store(r#as, key),
                    GeneratedKey::Pair { public_key, private_key } => json!([
                        self.store(&format!("{as}.public", as = r#as), public_key),
                        self.store(&format!("{as}.private", as = r#as), private_key),
                    ]),
                }
            }
            Action::Export { key, format } => match export_key(KeyFormat::parse(format)?, self.key(key))? {
                ExportedKey::Bytes(bytes) => json!(bytes),
                ExportedKey::Jwk(jwk) => jwk_value(&jwk),
            },
            Action::PublicKey { r#as, key, usages: names } => {
                let key = public_key(self.key(key), &usages(names)?)?;
                self.store(r#as, key)
            }
            Action::Digest { alg, data } => {
                let hash = match alg.name() {
                    Name::Sha1 => HashAlgorithm::Sha1,
                    Name::Sha256 => HashAlgorithm::Sha256,
                    Name::Sha384 => HashAlgorithm::Sha384,
                    Name::Sha512 => HashAlgorithm::Sha512,
                    _ => unreachable!("not a digest algorithm"),
                };
                json!(digest(hash, &self.bytes(data)))
            }
            Action::Encrypt { alg, key, data } => {
                json!(self.with_cipher(alg, |parameters| encrypt(parameters, self.key(key), &self.bytes(data)))?)
            }
            Action::Decrypt { alg, key, data } => {
                json!(self.with_cipher(alg, |parameters| decrypt(parameters, self.key(key), &self.bytes(data)))?)
            }
            Action::Sign { alg, key, data } => json!(sign(Self::signature(alg), self.key(key), &self.bytes(data))?),
            Action::Verify { alg, key, signature, data } => {
                json!(verify(Self::signature(alg), self.key(key), &self.bytes(signature), &self.bytes(data))?)
            }
            Action::DeriveBits { alg, key, length } => {
                json!(self.with_derivation(alg, |parameters| derive_bits(parameters, self.key(key), *length))?)
            }
            Action::DeriveKey { r#as, alg, key, derived, extractable, usages: names } => {
                let usages = usages(names)?;
                let key = self.with_derivation(alg, |parameters| {
                    derive_key(parameters, self.key(key), derived.derived(), policy(*extractable), &usages)
                })?;
                self.store(r#as, key)
            }
            Action::Wrap { format, key, wrapping, alg } => {
                let format = KeyFormat::parse(format)?;
                json!(self.with_cipher(alg, |parameters| wrap_key(format, self.key(key), self.key(wrapping), parameters))?)
            }
            Action::Unwrap { r#as, format, data, unwrapping, alg, key_alg, extractable, usages: names } => {
                let format = KeyFormat::parse(format)?;
                let usages = usages(names)?;
                let key = self.with_cipher(alg, |parameters| {
                    unwrap_key(format, &self.bytes(data), self.key(unwrapping), parameters, key_alg.import(), policy(*extractable), &usages)
                })?;
                self.store(r#as, key)
            }
            Action::RandomValues { length } => {
                get_random_values(&mut vec![0; *length])?;
                json!(length)
            }
        })
    }
}

/// Blink's prefix for the exceptions a method throws before returning a promise.
fn message(action: &Action, error: &Error) -> String {
    let method = match (action, error) {
        (Action::Import { .. }, Error::InvalidKeyFormat(_) | Error::InvalidKeyUsages) => Some("importKey"),
        (Action::Export { .. }, Error::InvalidKeyFormat(_) | Error::NotExtractable | Error::KdfExport(_)) => Some("exportKey"),
        (Action::PublicKey { .. }, Error::PublicKeyOfSymmetricKey | Error::PublicKeyOfPublicKey | Error::InvalidKeyUsages) => Some("getPublicKey"),
        (Action::Generate { .. }, Error::InvalidKeyUsages) => Some("generateKey"),
        (Action::DeriveKey { .. }, Error::InvalidKeyUsages) => Some("deriveKey"),
        (Action::Wrap { .. }, Error::InvalidKeyFormat(_)) => Some("wrapKey"),
        (Action::Unwrap { .. }, Error::InvalidKeyFormat(_) | Error::InvalidKeyUsages) => Some("unwrapKey"),
        (Action::RandomValues { .. }, Error::QuotaExceeded { .. }) => {
            return format!("Failed to execute 'getRandomValues' on 'Crypto': {}", error.message());
        }
        _ => None,
    };
    match method {
        Some(method) => format!("Failed to execute '{method}' on 'SubtleCrypto': {}", error.message()),
        None => error.message().into_owned(),
    }
}

fn run(steps: &[Step]) -> Vec<Value> {
    let mut session = Session::default();
    let mut observations = Vec::new();
    for step in steps {
        match session.observe(&step.action) {
            Ok(value) => {
                session.results.push(value.clone());
                observations.push(json!({"ok": if step.opaque { redact(value) } else { value }}));
            }
            Err(error) => {
                observations.push(json!({"error": error.name(), "message": message(&step.action, &error)}));
                break;
            }
        }
    }
    observations
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cases: Vec<Vec<Step>> = serde_json::from_reader(std::io::stdin().lock())?;
    let results: Vec<_> = cases.iter().map(|steps| run(steps)).collect();
    serde_json::to_writer(std::io::stdout().lock(), &results)?;
    Ok(())
}
