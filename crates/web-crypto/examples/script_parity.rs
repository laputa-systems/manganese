//! Runs the `script.js` steps of the Web Crypto box against this backend.
//!
//! It stands in for the script binding: it converts the JSON arguments and adds
//! the prefix Blink puts on exceptions thrown before a promise is created.

use std::collections::HashMap;

use serde::Deserialize;
use serde_json::{Value, json};
use web_crypto::{
    AkpAlgorithm, AlgorithmName, CipherParameters, CryptoKey, DeriveParameters, DerivedKeyAlgorithm, EcAlgorithm, Error,
    ExportedKey, Extractability, GenerateAlgorithm, GeneratedKey, HashAlgorithm, HkdfParameters, ImportAlgorithm, JsonWebKey,
    KemAlgorithm, KeyAlgorithm, KeyData, KeyFormat, KeyType, KeyUsage, MlDsaAlgorithm, NamedCurve, OkpAlgorithm, Operation,
    Pbkdf2Hash, Pbkdf2Parameters, RsaAlgorithm, SignatureAlgorithm, decapsulate_bits, decapsulate_key, decrypt, derive_bits,
    derive_key, digest, encapsulate_bits, encapsulate_key, encrypt, export_key, generate_key, get_random_values, import_key,
    public_key, sign, supports, unwrap_key, verify, wrap_key,
};

const COMPLETE: &str = "the case provides every required algorithm member";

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
    #[serde(rename = "ML-KEM-768")]
    MlKem768,
    #[serde(rename = "ML-KEM-1024")]
    MlKem1024,
    #[serde(rename = "MLKEM768-X25519")]
    MlKem768X25519,
    #[serde(rename = "ML-DSA-44")]
    MlDsa44,
    #[serde(rename = "ML-DSA-65")]
    MlDsa65,
    #[serde(rename = "ML-DSA-87")]
    MlDsa87,
}

impl Name {
    fn digest(self) -> Option<HashAlgorithm> {
        match self {
            Self::Sha1 => Some(HashAlgorithm::Sha1),
            Self::Sha256 => Some(HashAlgorithm::Sha256),
            Self::Sha384 => Some(HashAlgorithm::Sha384),
            Self::Sha512 => Some(HashAlgorithm::Sha512),
            _ => None,
        }
    }

    fn kem(self) -> Option<KemAlgorithm> {
        match self {
            Self::MlKem768 => Some(KemAlgorithm::MlKem768),
            Self::MlKem1024 => Some(KemAlgorithm::MlKem1024),
            Self::MlKem768X25519 => Some(KemAlgorithm::MlKem768X25519),
            _ => None,
        }
    }

    fn ml_dsa(self) -> Option<MlDsaAlgorithm> {
        match self {
            Self::MlDsa44 => Some(MlDsaAlgorithm::MlDsa44),
            Self::MlDsa65 => Some(MlDsaAlgorithm::MlDsa65),
            Self::MlDsa87 => Some(MlDsaAlgorithm::MlDsa87),
            _ => None,
        }
    }

    fn akp(self) -> Option<AkpAlgorithm> {
        self.kem().map(AkpAlgorithm::Kem).or_else(|| self.ml_dsa().map(AkpAlgorithm::MlDsa))
    }

    /// The algorithm of the keys this name can have; a digest has none.
    fn key_algorithm(self) -> Option<AlgorithmName> {
        Some(match self {
            Self::AesCbc => AlgorithmName::AesCbc,
            Self::AesCtr => AlgorithmName::AesCtr,
            Self::AesGcm => AlgorithmName::AesGcm,
            Self::AesKw => AlgorithmName::AesKw,
            Self::ChaCha20Poly1305 => AlgorithmName::ChaCha20Poly1305,
            Self::Hmac => AlgorithmName::Hmac,
            Self::Hkdf => AlgorithmName::Hkdf,
            Self::Pbkdf2 => AlgorithmName::Pbkdf2,
            Self::Ecdsa => AlgorithmName::Ecdsa,
            Self::Ecdh => AlgorithmName::Ecdh,
            Self::Ed25519 => AlgorithmName::Ed25519,
            Self::X25519 => AlgorithmName::X25519,
            Self::RsaPss => AlgorithmName::RsaPss,
            Self::RsaPkcs1v15 => AlgorithmName::RsaPkcs1v15,
            Self::RsaOaep => AlgorithmName::RsaOaep,
            Self::Sha1 | Self::Sha256 | Self::Sha384 | Self::Sha512 => return None,
            Self::MlKem768 | Self::MlKem1024 | Self::MlKem768X25519 | Self::MlDsa44 | Self::MlDsa65 | Self::MlDsa87 => {
                self.akp()?.into()
            }
        })
    }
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
    Ref { r#ref: usize, member: Option<String>, take: Option<usize>, append: Option<Vec<u8>> },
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
    context: Option<Data>,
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

    fn hash(&self) -> Option<Hash> {
        self.get(|parameters| parameters.hash)
    }

    fn curve(&self) -> Option<NamedCurve> {
        self.get(|parameters| parameters.named_curve).map(NamedCurve::from)
    }

    fn length_u16(&self) -> Option<u16> {
        u16::try_from(self.get(|parameters| parameters.length)?).ok()
    }

    fn rsa(&self) -> Option<RsaAlgorithm> {
        let hash = self.hash()?.into();
        match self.name() {
            Name::RsaPss => Some(RsaAlgorithm::Pss(hash)),
            Name::RsaPkcs1v15 => Some(RsaAlgorithm::Pkcs1v15(hash)),
            Name::RsaOaep => Some(RsaAlgorithm::Oaep(hash)),
            _ => None,
        }
    }

    fn import(&self) -> Option<ImportAlgorithm> {
        Some(match self.name() {
            Name::AesCbc => ImportAlgorithm::AesCbc,
            Name::AesCtr => ImportAlgorithm::AesCtr,
            Name::AesGcm => ImportAlgorithm::AesGcm,
            Name::AesKw => ImportAlgorithm::AesKw,
            Name::ChaCha20Poly1305 => ImportAlgorithm::ChaCha20Poly1305,
            Name::Hmac => ImportAlgorithm::Hmac { hash: self.hash()?.into(), length_bits: self.get(|p| p.length) },
            Name::Hkdf => ImportAlgorithm::Hkdf,
            Name::Pbkdf2 => ImportAlgorithm::Pbkdf2,
            Name::Ecdsa => ImportAlgorithm::Ec(EcAlgorithm::Ecdsa(self.curve()?)),
            Name::Ecdh => ImportAlgorithm::Ec(EcAlgorithm::Ecdh(self.curve()?)),
            Name::Ed25519 => ImportAlgorithm::Okp(OkpAlgorithm::Ed25519),
            Name::X25519 => ImportAlgorithm::Okp(OkpAlgorithm::X25519),
            Name::RsaPss | Name::RsaPkcs1v15 | Name::RsaOaep => ImportAlgorithm::Rsa(self.rsa()?),
            Name::Sha1 | Name::Sha256 | Name::Sha384 | Name::Sha512 => return None,
            Name::MlKem768 | Name::MlKem1024 | Name::MlKem768X25519 | Name::MlDsa44 | Name::MlDsa65 | Name::MlDsa87 => {
                ImportAlgorithm::Akp(self.name().akp()?)
            }
        })
    }

    fn derived(&self) -> Option<DerivedKeyAlgorithm> {
        Some(match self.name() {
            Name::AesCbc => DerivedKeyAlgorithm::AesCbc(self.length_u16()?),
            Name::AesCtr => DerivedKeyAlgorithm::AesCtr(self.length_u16()?),
            Name::AesGcm => DerivedKeyAlgorithm::AesGcm(self.length_u16()?),
            Name::AesKw => DerivedKeyAlgorithm::AesKw(self.length_u16()?),
            Name::ChaCha20Poly1305 => DerivedKeyAlgorithm::ChaCha20Poly1305,
            Name::Hmac => DerivedKeyAlgorithm::Hmac { hash: self.hash()?.into(), length_bits: self.get(|p| p.length) },
            Name::Hkdf => DerivedKeyAlgorithm::Hkdf,
            Name::Pbkdf2 => DerivedKeyAlgorithm::Pbkdf2,
            _ => return None,
        })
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
    EncapsulateBits { alg: Algorithm, key: String },
    EncapsulateKey { r#as: String, alg: Algorithm, key: String, shared: Algorithm, extractable: bool, usages: Vec<String> },
    DecapsulateBits { alg: Algorithm, key: String, data: Data },
    DecapsulateKey { r#as: String, alg: Algorithm, key: String, data: Data, shared: Algorithm, extractable: bool, usages: Vec<String> },
    Supports { operation: String, alg: Value, extra: Option<Value> },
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
        KeyAlgorithm::ChaCha20Poly1305 | KeyAlgorithm::Hkdf | KeyAlgorithm::Pbkdf2 | KeyAlgorithm::Okp(_)
        | KeyAlgorithm::Akp(_) => {}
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

const RANDOM_MEMBERS: [&str; 9] = ["k", "x", "y", "d", "n", "pub", "priv", "ciphertext", "sharedKey"];

/// Keeps the shape of a random value and drops its content.
fn redact(value: Value) -> Value {
    match value {
        Value::Array(items) => json!(items.len()),
        Value::Object(members) => members.into_iter().map(|(name, member)| match member {
            Value::String(text) if RANDOM_MEMBERS.contains(&name.as_str()) => (name, json!(text.len())),
            Value::Array(items) if RANDOM_MEMBERS.contains(&name.as_str()) => (name, json!(items.len())),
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
            Data::Ref { r#ref, member, take, append } => {
                let result = self.value(*r#ref);
                let source = member.as_ref().map_or(result, |member| &result[member]);
                let mut bytes: Vec<u8> = serde_json::from_value(source.clone()).expect("the referenced result is bytes");
                if let Some(take) = take { bytes.truncate(*take); }
                bytes.extend(append.iter().flatten());
                bytes
            }
        }
    }

    fn optional_bytes(&self, data: Option<&Data>) -> Vec<u8> {
        data.map(|data| self.bytes(data)).unwrap_or_default()
    }

    fn import_data(&self, format: KeyFormat, data: &Value) -> (Option<JsonWebKey>, Vec<u8>) {
        if format != KeyFormat::Jwk {
            let data = serde_json::from_value(data.clone()).expect("non-JWK key data is bytes");
            return (None, self.bytes(&data));
        }
        let resolved = match data.get("ref").and_then(Value::as_u64) {
            None => data.clone(),
            Some(index) => {
                let mut members = self.value(usize::try_from(index).expect("a step index fits")).clone();
                let object = members.as_object_mut().expect("the referenced result is a JWK");
                if let Some(set) = data.get("set").and_then(Value::as_object) {
                    object.extend(set.clone());
                }
                for name in data.get("omit").and_then(Value::as_array).into_iter().flatten() {
                    object.remove(name.as_str().expect("a member name"));
                }
                members
            }
        };
        let json = serde_json::to_vec(&resolved).expect("JSON serializes");
        (Some(JsonWebKey::from_json(&json).expect("a JWK argument is an object")), Vec::new())
    }

    fn store(&mut self, name: &str, key: CryptoKey) -> Value {
        let description = describe(&key);
        self.keys.insert(name.to_string(), key);
        description
    }

    fn with_cipher<T>(&self, algorithm: &Algorithm, operate: impl FnOnce(CipherParameters<'_>) -> T) -> Option<T> {
        let required = |member: fn(&Parameters) -> Option<&Data>| {
            algorithm.parameters().and_then(member).map(|data| self.bytes(data))
        };
        let additional_data = self.optional_bytes(algorithm.parameters().and_then(|p| p.additional_data.as_ref()));
        let label = self.optional_bytes(algorithm.parameters().and_then(|p| p.label.as_ref()));
        let tag_length = algorithm.get(|p| p.tag_length);
        let (iv, counter);
        let parameters = match algorithm.name() {
            Name::AesCbc => { iv = required(|p| p.iv.as_ref())?; CipherParameters::AesCbc { iv: &iv } }
            Name::AesCtr => {
                counter = required(|p| p.counter.as_ref())?;
                let length = u8::try_from(algorithm.get(|p| p.length)?).ok()?;
                CipherParameters::AesCtr { counter: &counter, length }
            }
            Name::AesGcm => {
                iv = required(|p| p.iv.as_ref())?;
                CipherParameters::AesGcm { iv: &iv, additional_data: &additional_data, tag_length }
            }
            Name::AesKw => CipherParameters::AesKw,
            Name::ChaCha20Poly1305 => {
                iv = required(|p| p.iv.as_ref())?;
                CipherParameters::ChaCha20Poly1305 { iv: &iv, additional_data: &additional_data, tag_length }
            }
            Name::RsaOaep => CipherParameters::RsaOaep { label: &label },
            _ => return None,
        };
        Some(operate(parameters))
    }

    fn with_derivation<T>(&self, algorithm: &Algorithm, operate: impl FnOnce(DeriveParameters<'_>) -> T) -> Option<T> {
        let required = |member: fn(&Parameters) -> Option<&Data>| {
            algorithm.parameters().and_then(member).map(|data| self.bytes(data))
        };
        let public = || algorithm.get(|p| p.public.as_ref().map(|name| self.key(name)));
        let (salt, info);
        let parameters = match algorithm.name() {
            Name::Hkdf => {
                salt = required(|p| p.salt.as_ref())?;
                info = required(|p| p.info.as_ref())?;
                DeriveParameters::Hkdf(HkdfParameters { hash: algorithm.hash()?.into(), salt: &salt, info: &info })
            }
            Name::Pbkdf2 => {
                salt = required(|p| p.salt.as_ref())?;
                DeriveParameters::Pbkdf2(Pbkdf2Parameters {
                    hash: algorithm.hash()?.into(),
                    salt: &salt,
                    iterations: algorithm.get(|p| p.iterations)?,
                })
            }
            Name::Ecdh => DeriveParameters::Ecdh { public: public()? },
            Name::X25519 => DeriveParameters::X25519 { public: public()? },
            _ => return None,
        };
        Some(operate(parameters))
    }

    fn with_signature<T>(&self, algorithm: &Algorithm, operate: impl FnOnce(SignatureAlgorithm<'_>) -> T) -> Option<T> {
        let context = self.optional_bytes(algorithm.parameters().and_then(|p| p.context.as_ref()));
        Some(operate(match algorithm.name() {
            Name::Hmac => SignatureAlgorithm::Hmac,
            Name::Ecdsa => SignatureAlgorithm::Ecdsa { hash: algorithm.hash()?.into() },
            Name::Ed25519 => SignatureAlgorithm::Ed25519,
            Name::RsaPkcs1v15 => SignatureAlgorithm::RsaPkcs1v15,
            Name::RsaPss => SignatureAlgorithm::RsaPss { salt_length: algorithm.get(|p| p.salt_length)? },
            name => SignatureAlgorithm::MlDsa { algorithm: name.ml_dsa()?, context: &context },
        }))
    }

    fn with_generation<T>(algorithm: &Algorithm, operate: impl FnOnce(GenerateAlgorithm<'_>) -> T) -> Option<T> {
        let exponent;
        Some(operate(match algorithm.name() {
            Name::AesCbc => GenerateAlgorithm::AesCbc { length: algorithm.length_u16()? },
            Name::AesCtr => GenerateAlgorithm::AesCtr { length: algorithm.length_u16()? },
            Name::AesGcm => GenerateAlgorithm::AesGcm { length: algorithm.length_u16()? },
            Name::AesKw => GenerateAlgorithm::AesKw { length: algorithm.length_u16()? },
            Name::ChaCha20Poly1305 => GenerateAlgorithm::ChaCha20Poly1305,
            Name::Hmac => GenerateAlgorithm::Hmac { hash: algorithm.hash()?.into(), length_bits: algorithm.get(|p| p.length) },
            Name::Ecdsa => GenerateAlgorithm::Ec(EcAlgorithm::Ecdsa(algorithm.curve()?)),
            Name::Ecdh => GenerateAlgorithm::Ec(EcAlgorithm::Ecdh(algorithm.curve()?)),
            Name::Ed25519 => GenerateAlgorithm::Okp(OkpAlgorithm::Ed25519),
            Name::X25519 => GenerateAlgorithm::Okp(OkpAlgorithm::X25519),
            Name::RsaPss | Name::RsaPkcs1v15 | Name::RsaOaep => {
                exponent = algorithm.get(|p| p.public_exponent.clone())?;
                GenerateAlgorithm::Rsa {
                    algorithm: algorithm.rsa()?,
                    modulus_bits: algorithm.get(|p| p.modulus_length)?,
                    public_exponent: &exponent,
                }
            }
            name => GenerateAlgorithm::Akp(name.akp()?),
        }))
    }

    /// An algorithm that does not normalize is unsupported, as is an unknown operation.
    fn supported(&self, operation: &str, algorithm: &Value, extra: Option<&Value>) -> bool {
        if operation == "getPublicKey" {
            let name = algorithm.get("name").unwrap_or(algorithm);
            return serde_json::from_value::<Name>(name.clone()).ok().and_then(Name::key_algorithm)
                .is_some_and(|name| supports(Operation::GetPublicKey(name)));
        }
        let Ok(algorithm) = serde_json::from_value::<Algorithm>(algorithm.clone()) else { return false; };
        let length = extra.and_then(Value::as_u64).and_then(|length| usize::try_from(length).ok());
        let answer = match operation {
            "digest" => algorithm.name().digest().map(|hash| supports(Operation::Digest(hash))),
            "encrypt" => self.with_cipher(&algorithm, |p| supports(Operation::Encrypt(p))),
            "decrypt" => self.with_cipher(&algorithm, |p| supports(Operation::Decrypt(p))),
            "wrapKey" => self.with_cipher(&algorithm, |p| supports(Operation::WrapKey(p))),
            "unwrapKey" => self.with_cipher(&algorithm, |p| supports(Operation::UnwrapKey(p))),
            "sign" => self.with_signature(&algorithm, |a| supports(Operation::Sign(a))),
            "verify" => self.with_signature(&algorithm, |a| supports(Operation::Verify(a))),
            "generateKey" => Self::with_generation(&algorithm, |a| supports(Operation::GenerateKey(a))),
            "importKey" => algorithm.import().map(|a| supports(Operation::ImportKey(a))),
            "exportKey" => algorithm.name().key_algorithm().map(|a| supports(Operation::ExportKey(a))),
            "deriveBits" => self.with_derivation(&algorithm, |p| supports(Operation::DeriveBits(p, length))),
            "deriveKey" => {
                let derived = match extra {
                    None | Some(Value::Null) => Some(None),
                    Some(value) => serde_json::from_value::<Algorithm>(value.clone()).ok()
                        .and_then(|algorithm| algorithm.derived()).map(Some),
                };
                derived.and_then(|derived| self.with_derivation(&algorithm, |p| supports(Operation::DeriveKey(p, derived))))
            }
            "encapsulateKey" | "encapsulateBits" => algorithm.name().kem().map(|a| supports(Operation::Encapsulate(a))),
            "decapsulateKey" | "decapsulateBits" => algorithm.name().kem().map(|a| supports(Operation::Decapsulate(a))),
            _ => None,
        };
        answer.unwrap_or(false)
    }

    fn observe(&mut self, action: &Action) -> Result<Value, Error> {
        Ok(match action {
            Action::Import { r#as, format, data, alg, extractable, usages: names } => {
                let format = KeyFormat::parse(format)?;
                let (jwk, bytes) = self.import_data(format, data);
                let data = jwk.as_ref().map_or(KeyData::Bytes(&bytes), KeyData::Jwk);
                let key = import_key(format, data, alg.import().expect(COMPLETE), policy(*extractable), &usages(names)?)?;
                self.store(r#as, key)
            }
            Action::Generate { r#as, alg, extractable, usages: names } => {
                let usages = usages(names)?;
                let generated = Self::with_generation(alg, |algorithm| generate_key(algorithm, policy(*extractable), &usages))
                    .expect(COMPLETE)?;
                match generated {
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
                let key = self.key(key);
                let usages = if key.key_type() == KeyType::Private { usages(names)? } else { Vec::new() };
                let key = public_key(key, &usages)?;
                self.store(r#as, key)
            }
            Action::Digest { alg, data } => json!(digest(alg.name().digest().expect(COMPLETE), &self.bytes(data))),
            Action::Encrypt { alg, key, data } => json!(
                self.with_cipher(alg, |parameters| encrypt(parameters, self.key(key), &self.bytes(data))).expect(COMPLETE)?
            ),
            Action::Decrypt { alg, key, data } => json!(
                self.with_cipher(alg, |parameters| decrypt(parameters, self.key(key), &self.bytes(data))).expect(COMPLETE)?
            ),
            Action::Sign { alg, key, data } => json!(
                self.with_signature(alg, |algorithm| sign(algorithm, self.key(key), &self.bytes(data))).expect(COMPLETE)?
            ),
            Action::Verify { alg, key, signature, data } => json!(
                self.with_signature(alg, |algorithm| verify(algorithm, self.key(key), &self.bytes(signature), &self.bytes(data)))
                    .expect(COMPLETE)?
            ),
            Action::DeriveBits { alg, key, length } => json!(
                self.with_derivation(alg, |parameters| derive_bits(parameters, self.key(key), *length)).expect(COMPLETE)?
            ),
            Action::DeriveKey { r#as, alg, key, derived, extractable, usages: names } => {
                let usages = usages(names)?;
                let derived = derived.derived().expect(COMPLETE);
                let key = self.with_derivation(alg, |parameters| {
                    derive_key(parameters, self.key(key), derived, policy(*extractable), &usages)
                }).expect(COMPLETE)?;
                self.store(r#as, key)
            }
            Action::Wrap { format, key, wrapping, alg } => {
                let format = KeyFormat::parse(format)?;
                json!(self.with_cipher(alg, |parameters| wrap_key(format, self.key(key), self.key(wrapping), parameters))
                    .expect(COMPLETE)?)
            }
            Action::Unwrap { r#as, format, data, unwrapping, alg, key_alg, extractable, usages: names } => {
                let format = KeyFormat::parse(format)?;
                let usages = usages(names)?;
                let key_algorithm = key_alg.import().expect(COMPLETE);
                let key = self.with_cipher(alg, |parameters| {
                    unwrap_key(format, &self.bytes(data), self.key(unwrapping), parameters, key_algorithm, policy(*extractable), &usages)
                }).expect(COMPLETE)?;
                self.store(r#as, key)
            }
            Action::RandomValues { length } => {
                get_random_values(&mut vec![0; *length])?;
                json!(length)
            }
            Action::EncapsulateBits { alg, key } => {
                let sent = encapsulate_bits(alg.name().kem().expect(COMPLETE), self.key(key))?;
                json!({"sharedKey": *sent.shared_key, "ciphertext": sent.ciphertext})
            }
            Action::EncapsulateKey { r#as, alg, key, shared, extractable, usages: names } => {
                let (algorithm, shared, usages) = (alg.name().kem().expect(COMPLETE), shared.import().expect(COMPLETE), usages(names)?);
                let sent = encapsulate_key(algorithm, self.key(key), shared, policy(*extractable), &usages)?;
                json!({"sharedKey": self.store(r#as, sent.shared_key), "ciphertext": sent.ciphertext})
            }
            Action::DecapsulateBits { alg, key, data } => {
                json!(*decapsulate_bits(alg.name().kem().expect(COMPLETE), self.key(key), &self.bytes(data))?)
            }
            Action::DecapsulateKey { r#as, alg, key, data, shared, extractable, usages: names } => {
                let (algorithm, shared, usages) = (alg.name().kem().expect(COMPLETE), shared.import().expect(COMPLETE), usages(names)?);
                let key = decapsulate_key(algorithm, self.key(key), &self.bytes(data), shared, policy(*extractable), &usages)?;
                self.store(r#as, key)
            }
            Action::Supports { operation, alg, extra } => json!(self.supported(operation, alg, extra.as_ref())),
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
        (Action::EncapsulateKey { .. }, Error::InvalidKeyUsages) => Some("encapsulateKey"),
        (Action::DecapsulateKey { .. }, Error::InvalidKeyUsages) => Some("decapsulateKey"),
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
