//! The `SubtleCrypto` operations over any supported key.
//!
//! Each operation rejects in the order Chromium does: the key's algorithm, then
//! its usages, then the operation's parameters.

use zeroize::Zeroizing;

use crate::{
    AesCbcKey, AesCtrKey, AesGcmKey, AesKwKey, ChaCha20Poly1305Key, EcAlgorithm, EcKeyPair, EcPrivateKey, EcPublicKey,
    Error, Extractability, HashAlgorithm, HkdfKey, HkdfParameters, HmacKey, JsonWebKey, KdfAlgorithm, KeyFormat, KeyUsage,
    OkpAlgorithm, OkpKeyPair, OkpPrivateKey, OkpPublicKey, Pbkdf2Key, Pbkdf2Parameters, RsaAlgorithm, RsaKeyPair,
    RsaPrivateKey, RsaPublicKey, RsaSignatureParameters,
};

/// Any key the backend holds, as a `CryptoKey`.
#[derive(Debug)]
pub enum CryptoKey {
    AesCbc(AesCbcKey),
    AesCtr(AesCtrKey),
    AesGcm(AesGcmKey),
    AesKw(AesKwKey),
    ChaCha20Poly1305(ChaCha20Poly1305Key),
    Hmac(HmacKey),
    Hkdf(HkdfKey),
    Pbkdf2(Pbkdf2Key),
    EcPrivate(EcPrivateKey),
    EcPublic(EcPublicKey),
    OkpPrivate(OkpPrivateKey),
    OkpPublic(OkpPublicKey),
    RsaPrivate(RsaPrivateKey),
    RsaPublic(RsaPublicKey),
}

/// `CryptoKey.type`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeyType {
    Secret,
    Public,
    Private,
}

/// A registered algorithm name.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AlgorithmName {
    AesCbc,
    AesCtr,
    AesGcm,
    AesKw,
    ChaCha20Poly1305,
    Hmac,
    Hkdf,
    Pbkdf2,
    Ecdsa,
    Ecdh,
    Ed25519,
    X25519,
    RsaPss,
    RsaPkcs1v15,
    RsaOaep,
}

impl AlgorithmName {
    pub fn name(self) -> &'static str {
        match self {
            Self::AesCbc => "AES-CBC", Self::AesCtr => "AES-CTR", Self::AesGcm => "AES-GCM", Self::AesKw => "AES-KW",
            Self::ChaCha20Poly1305 => "ChaCha20-Poly1305", Self::Hmac => "HMAC", Self::Hkdf => "HKDF",
            Self::Pbkdf2 => "PBKDF2", Self::Ecdsa => "ECDSA", Self::Ecdh => "ECDH", Self::Ed25519 => "Ed25519",
            Self::X25519 => "X25519", Self::RsaPss => "RSA-PSS", Self::RsaPkcs1v15 => "RSASSA-PKCS1-v1_5",
            Self::RsaOaep => "RSA-OAEP",
        }
    }
}

/// `CryptoKey.algorithm`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum KeyAlgorithm {
    AesCbc { length: usize },
    AesCtr { length: usize },
    AesGcm { length: usize },
    AesKw { length: usize },
    ChaCha20Poly1305,
    Hmac { hash: HashAlgorithm, length: usize },
    Hkdf,
    Pbkdf2,
    Ec(EcAlgorithm),
    Okp(OkpAlgorithm),
    Rsa { algorithm: RsaAlgorithm, modulus_length: usize, public_exponent: Vec<u8> },
}

impl KeyAlgorithm {
    pub fn name(&self) -> AlgorithmName {
        match self {
            Self::AesCbc { .. } => AlgorithmName::AesCbc,
            Self::AesCtr { .. } => AlgorithmName::AesCtr,
            Self::AesGcm { .. } => AlgorithmName::AesGcm,
            Self::AesKw { .. } => AlgorithmName::AesKw,
            Self::ChaCha20Poly1305 => AlgorithmName::ChaCha20Poly1305,
            Self::Hmac { .. } => AlgorithmName::Hmac,
            Self::Hkdf => AlgorithmName::Hkdf,
            Self::Pbkdf2 => AlgorithmName::Pbkdf2,
            Self::Ec(EcAlgorithm::Ecdsa(_)) => AlgorithmName::Ecdsa,
            Self::Ec(EcAlgorithm::Ecdh(_)) => AlgorithmName::Ecdh,
            Self::Okp(OkpAlgorithm::Ed25519) => AlgorithmName::Ed25519,
            Self::Okp(OkpAlgorithm::X25519) => AlgorithmName::X25519,
            Self::Rsa { algorithm: RsaAlgorithm::Pss(_), .. } => AlgorithmName::RsaPss,
            Self::Rsa { algorithm: RsaAlgorithm::Pkcs1v15(_), .. } => AlgorithmName::RsaPkcs1v15,
            Self::Rsa { algorithm: RsaAlgorithm::Oaep(_), .. } => AlgorithmName::RsaOaep,
        }
    }
}

impl CryptoKey {
    pub fn key_type(&self) -> KeyType {
        match self {
            Self::AesCbc(_) | Self::AesCtr(_) | Self::AesGcm(_) | Self::AesKw(_) | Self::ChaCha20Poly1305(_)
            | Self::Hmac(_) | Self::Hkdf(_) | Self::Pbkdf2(_) => KeyType::Secret,
            Self::EcPrivate(_) | Self::OkpPrivate(_) | Self::RsaPrivate(_) => KeyType::Private,
            Self::EcPublic(_) | Self::OkpPublic(_) | Self::RsaPublic(_) => KeyType::Public,
        }
    }

    pub fn extractability(&self) -> Extractability {
        match self {
            Self::AesCbc(key) => key.extractability(),
            Self::AesCtr(key) => key.extractability(),
            Self::AesGcm(key) => key.extractability(),
            Self::AesKw(key) => key.extractability(),
            Self::ChaCha20Poly1305(key) => key.extractability(),
            Self::Hmac(key) => key.extractability(),
            Self::Hkdf(_) | Self::Pbkdf2(_) => Extractability::NonExtractable,
            Self::EcPrivate(key) => key.extractability(),
            Self::EcPublic(key) => key.extractability(),
            Self::OkpPrivate(key) => key.extractability(),
            Self::OkpPublic(key) => key.extractability(),
            Self::RsaPrivate(key) => key.extractability(),
            Self::RsaPublic(key) => key.extractability(),
        }
    }

    pub fn usages(&self) -> &[KeyUsage] {
        match self {
            Self::AesCbc(key) => key.usages(),
            Self::AesCtr(key) => key.usages(),
            Self::AesGcm(key) => key.usages(),
            Self::AesKw(key) => key.usages(),
            Self::ChaCha20Poly1305(key) => key.usages(),
            Self::Hmac(key) => key.usages(),
            Self::Hkdf(key) => key.usages(),
            Self::Pbkdf2(key) => key.usages(),
            Self::EcPrivate(key) => key.usages(),
            Self::EcPublic(key) => key.usages(),
            Self::OkpPrivate(key) => key.usages(),
            Self::OkpPublic(key) => key.usages(),
            Self::RsaPrivate(key) => key.usages(),
            Self::RsaPublic(key) => key.usages(),
        }
    }

    pub fn algorithm(&self) -> KeyAlgorithm {
        match self {
            Self::AesCbc(key) => KeyAlgorithm::AesCbc { length: key.length_bits() },
            Self::AesCtr(key) => KeyAlgorithm::AesCtr { length: key.length_bits() },
            Self::AesGcm(key) => KeyAlgorithm::AesGcm { length: key.length_bits() },
            Self::AesKw(key) => KeyAlgorithm::AesKw { length: key.length_bits() },
            Self::ChaCha20Poly1305(_) => KeyAlgorithm::ChaCha20Poly1305,
            Self::Hmac(key) => KeyAlgorithm::Hmac { hash: key.hash(), length: key.length_bits() },
            Self::Hkdf(_) => KeyAlgorithm::Hkdf,
            Self::Pbkdf2(_) => KeyAlgorithm::Pbkdf2,
            Self::EcPrivate(key) => KeyAlgorithm::Ec(key.algorithm()),
            Self::EcPublic(key) => KeyAlgorithm::Ec(key.algorithm()),
            Self::OkpPrivate(key) => KeyAlgorithm::Okp(key.algorithm()),
            Self::OkpPublic(key) => KeyAlgorithm::Okp(key.algorithm()),
            Self::RsaPrivate(key) => KeyAlgorithm::Rsa { algorithm: key.algorithm(), modulus_length: key.modulus_bits(), public_exponent: key.public_exponent() },
            Self::RsaPublic(key) => KeyAlgorithm::Rsa { algorithm: key.algorithm(), modulus_length: key.modulus_bits(), public_exponent: key.public_exponent() },
        }
    }

    fn require_algorithm(&self, name: AlgorithmName) -> Result<(), Error> {
        if self.algorithm().name() == name { Ok(()) } else { Err(Error::AlgorithmMismatch) }
    }
}

/// The algorithm of an `importKey` or `unwrapKey` call.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImportAlgorithm {
    AesCbc,
    AesCtr,
    AesGcm,
    AesKw,
    ChaCha20Poly1305,
    Hmac { hash: HashAlgorithm, length_bits: Option<u32> },
    Hkdf,
    Pbkdf2,
    Ec(EcAlgorithm),
    Okp(OkpAlgorithm),
    Rsa(RsaAlgorithm),
}

/// The key data of an `importKey` call.
#[derive(Clone, Copy)]
pub enum KeyData<'a> {
    Bytes(&'a [u8]),
    Jwk(&'a JsonWebKey),
}

/// The result of an `exportKey` call.
#[derive(Eq, PartialEq)]
pub enum ExportedKey {
    Bytes(Vec<u8>),
    Jwk(JsonWebKey),
}

impl std::fmt::Debug for KeyData<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Bytes(bytes) => f.debug_struct("Bytes").field("len", &bytes.len()).finish(),
            Self::Jwk(jwk) => f.debug_tuple("Jwk").field(jwk).finish(),
        }
    }
}

impl std::fmt::Debug for ExportedKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Bytes(bytes) => KeyData::Bytes(bytes).fmt(f),
            Self::Jwk(jwk) => KeyData::Jwk(jwk).fmt(f),
        }
    }
}

/// The algorithm of a `generateKey` call.
#[derive(Clone, Copy, Debug)]
pub enum GenerateAlgorithm<'a> {
    AesCbc { length: u16 },
    AesCtr { length: u16 },
    AesGcm { length: u16 },
    AesKw { length: u16 },
    ChaCha20Poly1305,
    Hmac { hash: HashAlgorithm, length_bits: Option<u32> },
    Ec(EcAlgorithm),
    Okp(OkpAlgorithm),
    Rsa { algorithm: RsaAlgorithm, modulus_bits: usize, public_exponent: &'a [u8] },
}

/// The result of a `generateKey` call.
#[derive(Debug)]
pub enum GeneratedKey {
    Secret(CryptoKey),
    Pair { public_key: CryptoKey, private_key: CryptoKey },
}

/// The algorithm of an encryption or key-wrapping operation.
#[derive(Clone, Copy, Debug)]
pub enum CipherParameters<'a> {
    AesCbc { iv: &'a [u8] },
    AesCtr { counter: &'a [u8], length: u8 },
    AesGcm { iv: &'a [u8], additional_data: &'a [u8], tag_length: Option<u16> },
    AesKw,
    ChaCha20Poly1305 { iv: &'a [u8], additional_data: &'a [u8], tag_length: Option<u16> },
    RsaOaep { label: &'a [u8] },
}

impl CipherParameters<'_> {
    fn name(self) -> AlgorithmName {
        match self {
            Self::AesCbc { .. } => AlgorithmName::AesCbc,
            Self::AesCtr { .. } => AlgorithmName::AesCtr,
            Self::AesGcm { .. } => AlgorithmName::AesGcm,
            Self::AesKw => AlgorithmName::AesKw,
            Self::ChaCha20Poly1305 { .. } => AlgorithmName::ChaCha20Poly1305,
            Self::RsaOaep { .. } => AlgorithmName::RsaOaep,
        }
    }
}

/// The algorithm of a signature operation.
#[derive(Clone, Copy, Debug)]
pub enum SignatureAlgorithm {
    Hmac,
    Ecdsa { hash: HashAlgorithm },
    Ed25519,
    RsaPkcs1v15,
    RsaPss { salt_length: u32 },
}

impl SignatureAlgorithm {
    fn name(self) -> AlgorithmName {
        match self {
            Self::Hmac => AlgorithmName::Hmac,
            Self::Ecdsa { .. } => AlgorithmName::Ecdsa,
            Self::Ed25519 => AlgorithmName::Ed25519,
            Self::RsaPkcs1v15 => AlgorithmName::RsaPkcs1v15,
            Self::RsaPss { .. } => AlgorithmName::RsaPss,
        }
    }

    fn rsa(self) -> RsaSignatureParameters {
        match self {
            Self::RsaPss { salt_length } => RsaSignatureParameters::Pss { salt_length },
            Self::Hmac | Self::Ecdsa { .. } | Self::Ed25519 | Self::RsaPkcs1v15 => RsaSignatureParameters::Pkcs1v15,
        }
    }
}

/// The algorithm of a `deriveBits` or `deriveKey` call.
#[derive(Clone, Copy, Debug)]
pub enum DeriveParameters<'a> {
    Hkdf(HkdfParameters<'a>),
    Pbkdf2(Pbkdf2Parameters<'a>),
    Ecdh { public: &'a CryptoKey },
    X25519 { public: &'a CryptoKey },
}

impl<'a> DeriveParameters<'a> {
    fn name(self) -> AlgorithmName {
        match self {
            Self::Hkdf(_) => AlgorithmName::Hkdf,
            Self::Pbkdf2(_) => AlgorithmName::Pbkdf2,
            Self::Ecdh { .. } => AlgorithmName::Ecdh,
            Self::X25519 { .. } => AlgorithmName::X25519,
        }
    }
}

fn ecdh_peer(public: &CryptoKey) -> Result<&EcPublicKey, Error> {
    match public {
        CryptoKey::EcPublic(peer) => Ok(peer),
        _ => Err(Error::EcdhPeerNotPublic),
    }
}

fn x25519_peer(public: &CryptoKey) -> Result<&OkpPublicKey, Error> {
    match public {
        CryptoKey::OkpPublic(peer) => Ok(peer),
        _ if public.key_type() == KeyType::Public => Err(Error::X25519PeerAlgorithm),
        _ => Err(Error::X25519PeerNotPublic),
    }
}

/// The algorithm of the key that a `deriveKey` call creates.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DerivedKeyAlgorithm {
    AesCbc(u16),
    AesCtr(u16),
    AesGcm(u16),
    AesKw(u16),
    ChaCha20Poly1305,
    Hmac { hash: HashAlgorithm, length_bits: Option<u32> },
    Hkdf,
    Pbkdf2,
}

impl DerivedKeyAlgorithm {
    /// The number of bits to derive, or `None` for all that the base key yields.
    fn derived_bits(self) -> Result<Option<usize>, Error> {
        Ok(match self {
            Self::AesCbc(bits) | Self::AesCtr(bits) | Self::AesGcm(bits) | Self::AesKw(bits) => match bits {
                128 | 256 => Some(usize::from(bits)),
                192 => return Err(Error::Aes192Unsupported),
                _ => return Err(Error::AesKeyLength),
            },
            Self::ChaCha20Poly1305 => Some(256),
            Self::Hmac { length_bits: Some(0), .. } => return Err(Error::HmacDerivedLengthZero),
            Self::Hmac { length_bits: Some(bits), .. } => Some(usize::try_from(bits).map_err(|_| Error::Operation)?),
            Self::Hmac { hash: HashAlgorithm::Sha1 | HashAlgorithm::Sha256, length_bits: None } => Some(512),
            Self::Hmac { hash: HashAlgorithm::Sha384 | HashAlgorithm::Sha512, length_bits: None } => Some(1024),
            Self::Hkdf | Self::Pbkdf2 => None,
        })
    }

    fn import_algorithm(self) -> ImportAlgorithm {
        match self {
            Self::AesCbc(_) => ImportAlgorithm::AesCbc,
            Self::AesCtr(_) => ImportAlgorithm::AesCtr,
            Self::AesGcm(_) => ImportAlgorithm::AesGcm,
            Self::AesKw(_) => ImportAlgorithm::AesKw,
            Self::ChaCha20Poly1305 => ImportAlgorithm::ChaCha20Poly1305,
            Self::Hmac { hash, length_bits } => ImportAlgorithm::Hmac { hash, length_bits },
            Self::Hkdf => ImportAlgorithm::Hkdf,
            Self::Pbkdf2 => ImportAlgorithm::Pbkdf2,
        }
    }
}

pub(crate) fn derived_key(algorithm: DerivedKeyAlgorithm, extractable: Extractability, usages: &[KeyUsage],
    derive: impl FnOnce(Option<usize>) -> Result<Zeroizing<Vec<u8>>, Error>) -> Result<CryptoKey, Error> {
    let bytes = derive(algorithm.derived_bits()?)?;
    import_key(KeyFormat::RawSecret, KeyData::Bytes(&bytes), algorithm.import_algorithm(), extractable, usages)
}

/// Performs `importKey`.
pub fn import_key(format: KeyFormat, data: KeyData<'_>, algorithm: ImportAlgorithm, extractable: Extractability,
    usages: &[KeyUsage]) -> Result<CryptoKey, Error> {
    use ImportAlgorithm as A;
    use KeyData::{Bytes, Jwk};
    use KeyFormat as F;
    match (format, data) {
        (F::Jwk, Bytes(_)) => return Err(Error::KeyDataNotJwk),
        (F::Raw | F::RawPublic | F::RawPrivate | F::RawSeed | F::RawSecret | F::Pkcs8 | F::Spki, Jwk(_)) => {
            return Err(Error::KeyDataNotBufferSource);
        }
        _ => {}
    }
    macro_rules! symmetric {
        ($key:ty, $variant:ident, $($raw:pat_param)|+) => {
            match (format, data) {
                ($($raw)|+, Bytes(bytes)) => <$key>::import_raw(bytes, extractable, usages).map(CryptoKey::$variant),
                (F::Jwk, Jwk(jwk)) => <$key>::import_jwk(jwk, extractable, usages).map(CryptoKey::$variant),
                _ => Err(Error::UnsupportedImportFormat),
            }
        };
    }
    match algorithm {
        A::AesCbc => symmetric!(AesCbcKey, AesCbc, F::Raw | F::RawSecret),
        A::AesCtr => symmetric!(AesCtrKey, AesCtr, F::Raw | F::RawSecret),
        A::AesGcm => symmetric!(AesGcmKey, AesGcm, F::Raw | F::RawSecret),
        A::AesKw => symmetric!(AesKwKey, AesKw, F::Raw | F::RawSecret),
        A::ChaCha20Poly1305 => symmetric!(ChaCha20Poly1305Key, ChaCha20Poly1305, F::RawSecret),
        A::Hmac { hash, length_bits } => match (format, data) {
            (F::Raw | F::RawSecret, Bytes(bytes)) => HmacKey::import_raw_with_length(bytes, hash, length_bits, extractable, usages),
            (F::Jwk, Jwk(jwk)) => HmacKey::import_jwk_with_length(jwk, hash, length_bits, extractable, usages),
            _ => Err(Error::UnsupportedImportFormat),
        }.map(CryptoKey::Hmac),
        A::Hkdf => match (format, data) {
            (F::Raw | F::RawSecret, Bytes(bytes)) => HkdfKey::import_raw(bytes, extractable, usages).map(CryptoKey::Hkdf),
            _ => Err(Error::UnsupportedImportFormat),
        },
        A::Pbkdf2 => match (format, data) {
            (F::Raw | F::RawSecret, Bytes(bytes)) => Pbkdf2Key::import_raw(bytes, extractable, usages).map(CryptoKey::Pbkdf2),
            _ => Err(Error::UnsupportedImportFormat),
        },
        A::Ec(algorithm) => match (format, data) {
            (F::Raw | F::RawPublic, Bytes(bytes)) => EcPublicKey::import_raw(algorithm, bytes, extractable, usages).map(CryptoKey::EcPublic),
            (F::Spki, Bytes(der)) => EcPublicKey::import_spki(algorithm, der, extractable, usages).map(CryptoKey::EcPublic),
            (F::Pkcs8, Bytes(der)) => EcPrivateKey::import_pkcs8(algorithm, der, extractable, usages).map(CryptoKey::EcPrivate),
            (F::Jwk, Jwk(jwk)) if jwk.contains("d") => EcPrivateKey::import_jwk(algorithm, jwk, extractable, usages).map(CryptoKey::EcPrivate),
            (F::Jwk, Jwk(jwk)) => EcPublicKey::import_jwk(algorithm, jwk, extractable, usages).map(CryptoKey::EcPublic),
            _ => Err(Error::UnsupportedImportFormat),
        },
        A::Okp(algorithm) => match (format, data) {
            (F::Raw | F::RawPublic, Bytes(bytes)) => OkpPublicKey::import_raw(algorithm, bytes, extractable, usages).map(CryptoKey::OkpPublic),
            (F::Spki, Bytes(der)) => OkpPublicKey::import_spki(algorithm, der, extractable, usages).map(CryptoKey::OkpPublic),
            (F::Pkcs8, Bytes(der)) => OkpPrivateKey::import_pkcs8(algorithm, der, extractable, usages).map(CryptoKey::OkpPrivate),
            (F::Jwk, Jwk(jwk)) if jwk.contains("d") => OkpPrivateKey::import_jwk(algorithm, jwk, extractable, usages).map(CryptoKey::OkpPrivate),
            (F::Jwk, Jwk(jwk)) => OkpPublicKey::import_jwk(algorithm, jwk, extractable, usages).map(CryptoKey::OkpPublic),
            _ => Err(Error::UnsupportedImportFormat),
        },
        A::Rsa(algorithm) => match (format, data) {
            (F::Spki, Bytes(der)) => RsaPublicKey::import_spki(algorithm, der, extractable, usages).map(CryptoKey::RsaPublic),
            (F::Pkcs8, Bytes(der)) => RsaPrivateKey::import_pkcs8(algorithm, der, extractable, usages).map(CryptoKey::RsaPrivate),
            (F::Jwk, Jwk(jwk)) if jwk.contains("d") => RsaPrivateKey::import_jwk(algorithm, jwk, extractable, usages).map(CryptoKey::RsaPrivate),
            (F::Jwk, Jwk(jwk)) => RsaPublicKey::import_jwk(algorithm, jwk, extractable, usages).map(CryptoKey::RsaPublic),
            _ => Err(Error::UnsupportedImportFormat),
        },
    }
}

/// Performs `exportKey`.
pub fn export_key(format: KeyFormat, key: &CryptoKey) -> Result<ExportedKey, Error> {
    use CryptoKey as K;
    use ExportedKey::{Bytes, Jwk};
    use KeyFormat as F;
    match key {
        K::Hkdf(_) => return Err(Error::KdfExport(KdfAlgorithm::Hkdf)),
        K::Pbkdf2(_) => return Err(Error::KdfExport(KdfAlgorithm::Pbkdf2)),
        _ if key.extractability() == Extractability::NonExtractable => return Err(Error::NotExtractable),
        _ => {}
    }
    match (format, key) {
        (F::Raw | F::RawSecret, K::AesCbc(key)) => key.export_raw().map(Bytes),
        (F::Raw | F::RawSecret, K::AesCtr(key)) => key.export_raw().map(Bytes),
        (F::Raw | F::RawSecret, K::AesGcm(key)) => key.export_raw().map(Bytes),
        (F::Raw | F::RawSecret, K::AesKw(key)) => key.export_raw().map(Bytes),
        (F::Raw | F::RawSecret, K::Hmac(key)) => key.export_raw().map(Bytes),
        (F::RawSecret, K::ChaCha20Poly1305(key)) => key.export_raw().map(Bytes),
        (F::Jwk, K::AesCbc(key)) => key.export_jwk().map(Jwk),
        (F::Jwk, K::AesCtr(key)) => key.export_jwk().map(Jwk),
        (F::Jwk, K::AesGcm(key)) => key.export_jwk().map(Jwk),
        (F::Jwk, K::AesKw(key)) => key.export_jwk().map(Jwk),
        (F::Jwk, K::ChaCha20Poly1305(key)) => key.export_jwk().map(Jwk),
        (F::Jwk, K::Hmac(key)) => key.export_jwk().map(Jwk),
        (F::Jwk, K::EcPrivate(key)) => key.export_jwk().map(Jwk),
        (F::Jwk, K::EcPublic(key)) => key.export_jwk().map(Jwk),
        (F::Jwk, K::OkpPrivate(key)) => key.export_jwk().map(Jwk),
        (F::Jwk, K::OkpPublic(key)) => key.export_jwk().map(Jwk),
        (F::Jwk, K::RsaPrivate(key)) => key.export_jwk().map(Jwk),
        (F::Jwk, K::RsaPublic(key)) => key.export_jwk().map(Jwk),
        (F::Raw | F::RawPublic, K::EcPublic(key)) => key.export_raw().map(Bytes),
        (F::Raw | F::RawPublic, K::OkpPublic(key)) => key.export_raw().map(|bytes| Bytes(bytes.to_vec())),
        (F::Spki, K::EcPublic(key)) => key.export_spki().map(Bytes),
        (F::Spki, K::OkpPublic(key)) => key.export_spki().map(Bytes),
        (F::Spki, K::RsaPublic(key)) => key.export_spki().map(Bytes),
        (F::Pkcs8, K::EcPrivate(key)) => key.export_pkcs8().map(Bytes),
        (F::Pkcs8, K::OkpPrivate(key)) => key.export_pkcs8().map(Bytes),
        (F::Pkcs8, K::RsaPrivate(key)) => key.export_pkcs8().map(Bytes),
        (F::Raw | F::RawPublic, K::EcPrivate(_) | K::OkpPrivate(_))
        | (F::Spki, K::EcPrivate(_) | K::OkpPrivate(_) | K::RsaPrivate(_))
        | (F::Pkcs8, K::EcPublic(_) | K::OkpPublic(_) | K::RsaPublic(_)) => Err(Error::UnexpectedKeyType),
        _ => Err(Error::UnsupportedExportFormat),
    }
}

/// Performs `generateKey`.
pub fn generate_key(algorithm: GenerateAlgorithm<'_>, extractable: Extractability, usages: &[KeyUsage]) -> Result<GeneratedKey, Error> {
    use CryptoKey as K;
    use GenerateAlgorithm as A;
    use GeneratedKey::{Pair, Secret};
    Ok(match algorithm {
        A::AesCbc { length } => Secret(K::AesCbc(AesCbcKey::generate(length, extractable, usages)?)),
        A::AesCtr { length } => Secret(K::AesCtr(AesCtrKey::generate(length, extractable, usages)?)),
        A::AesGcm { length } => Secret(K::AesGcm(AesGcmKey::generate(length, extractable, usages)?)),
        A::AesKw { length } => Secret(K::AesKw(AesKwKey::generate(length, extractable, usages)?)),
        A::ChaCha20Poly1305 => Secret(K::ChaCha20Poly1305(ChaCha20Poly1305Key::generate(extractable, usages)?)),
        A::Hmac { hash, length_bits } => Secret(K::Hmac(HmacKey::generate(hash, length_bits, extractable, usages)?)),
        A::Ec(algorithm) => {
            let pair = EcKeyPair::generate(algorithm, extractable, usages)?;
            Pair { public_key: K::EcPublic(pair.public_key), private_key: K::EcPrivate(pair.private_key) }
        }
        A::Okp(algorithm) => {
            let pair = OkpKeyPair::generate(algorithm, extractable, usages)?;
            Pair { public_key: K::OkpPublic(pair.public_key), private_key: K::OkpPrivate(pair.private_key) }
        }
        A::Rsa { algorithm, modulus_bits, public_exponent } => {
            let pair = RsaKeyPair::generate(algorithm, modulus_bits, public_exponent, extractable, usages)?;
            Pair { public_key: K::RsaPublic(pair.public_key), private_key: K::RsaPrivate(pair.private_key) }
        }
    })
}

/// Performs `getPublicKey`.
pub fn public_key(key: &CryptoKey, usages: &[KeyUsage]) -> Result<CryptoKey, Error> {
    match key {
        CryptoKey::EcPrivate(key) => key.public_key(usages).map(CryptoKey::EcPublic),
        CryptoKey::OkpPrivate(key) => key.public_key(usages).map(CryptoKey::OkpPublic),
        CryptoKey::RsaPrivate(key) => key.public_key(usages).map(CryptoKey::RsaPublic),
        _ if key.key_type() == KeyType::Public => Err(Error::PublicKeyOfPublicKey),
        _ => Err(Error::PublicKeyOfSymmetricKey),
    }
}

const DEFAULT_TAG_BITS: u16 = 128;

/// Performs `encrypt`.
pub fn encrypt(parameters: CipherParameters<'_>, key: &CryptoKey, data: &[u8]) -> Result<Vec<u8>, Error> {
    use CipherParameters as P;
    use CryptoKey as K;
    key.require_algorithm(parameters.name())?;
    match (parameters, key) {
        (P::AesCbc { iv }, K::AesCbc(key)) => key.encrypt(iv, data),
        (P::AesCtr { counter, length }, K::AesCtr(key)) => key.encrypt(counter, length, data),
        (P::AesGcm { iv, additional_data, tag_length }, K::AesGcm(key)) => key.encrypt(iv, additional_data, tag_length.unwrap_or(DEFAULT_TAG_BITS), data),
        (P::ChaCha20Poly1305 { iv, additional_data, tag_length }, K::ChaCha20Poly1305(key)) => key.encrypt(iv, additional_data, tag_length.unwrap_or(DEFAULT_TAG_BITS), data),
        (P::RsaOaep { label }, K::RsaPublic(key)) => key.encrypt(label, data),
        _ => Err(Error::UsageNotPermitted),
    }
}

/// Performs `decrypt`.
pub fn decrypt(parameters: CipherParameters<'_>, key: &CryptoKey, data: &[u8]) -> Result<Vec<u8>, Error> {
    use CipherParameters as P;
    use CryptoKey as K;
    key.require_algorithm(parameters.name())?;
    match (parameters, key) {
        (P::AesCbc { iv }, K::AesCbc(key)) => key.decrypt(iv, data),
        (P::AesCtr { counter, length }, K::AesCtr(key)) => key.decrypt(counter, length, data),
        (P::AesGcm { iv, additional_data, tag_length }, K::AesGcm(key)) => key.decrypt(iv, additional_data, tag_length.unwrap_or(DEFAULT_TAG_BITS), data),
        (P::ChaCha20Poly1305 { iv, additional_data, tag_length }, K::ChaCha20Poly1305(key)) => key.decrypt(iv, additional_data, tag_length.unwrap_or(DEFAULT_TAG_BITS), data),
        (P::RsaOaep { label }, K::RsaPrivate(key)) => key.decrypt(label, data),
        _ => Err(Error::UsageNotPermitted),
    }
}

/// Performs `sign`.
pub fn sign(algorithm: SignatureAlgorithm, key: &CryptoKey, data: &[u8]) -> Result<Vec<u8>, Error> {
    use CryptoKey as K;
    use SignatureAlgorithm as A;
    key.require_algorithm(algorithm.name())?;
    match (algorithm, key) {
        (A::Hmac, K::Hmac(key)) => key.sign(data),
        (A::Ecdsa { hash }, K::EcPrivate(key)) => key.sign(hash, data),
        (A::Ed25519, K::OkpPrivate(key)) => key.sign(data).map(|signature| signature.to_vec()),
        (A::RsaPkcs1v15 | A::RsaPss { .. }, K::RsaPrivate(key)) => key.sign(algorithm.rsa(), data),
        _ => Err(Error::UsageNotPermitted),
    }
}

/// Performs `verify`.
pub fn verify(algorithm: SignatureAlgorithm, key: &CryptoKey, signature: &[u8], data: &[u8]) -> Result<bool, Error> {
    use CryptoKey as K;
    use SignatureAlgorithm as A;
    key.require_algorithm(algorithm.name())?;
    match (algorithm, key) {
        (A::Hmac, K::Hmac(key)) => key.verify(signature, data),
        (A::Ecdsa { hash }, K::EcPublic(key)) => key.verify(hash, signature, data),
        (A::Ed25519, K::OkpPublic(key)) => key.verify(signature, data),
        (A::RsaPkcs1v15 | A::RsaPss { .. }, K::RsaPublic(key)) => key.verify(algorithm.rsa(), signature, data),
        _ => Err(Error::UsageNotPermitted),
    }
}

/// Performs `deriveBits`.
pub fn derive_bits(parameters: DeriveParameters<'_>, key: &CryptoKey, length_bits: Option<usize>) -> Result<Vec<u8>, Error> {
    use CryptoKey as K;
    use DeriveParameters as P;
    key.require_algorithm(parameters.name())?;
    match (parameters, key) {
        (P::Hkdf(parameters), K::Hkdf(key)) => key.derive_bits(parameters, length_bits),
        (P::Pbkdf2(parameters), K::Pbkdf2(key)) => key.derive_bits(parameters, length_bits),
        (P::Ecdh { public }, K::EcPrivate(key)) => key.derive_bits(ecdh_peer(public)?, length_bits),
        (P::X25519 { public }, K::OkpPrivate(key)) => key.derive_bits(x25519_peer(public)?, length_bits),
        _ => Err(Error::UsageNotPermitted),
    }
}

/// Performs `deriveKey`.
pub fn derive_key(parameters: DeriveParameters<'_>, key: &CryptoKey, algorithm: DerivedKeyAlgorithm,
    extractable: Extractability, usages: &[KeyUsage]) -> Result<CryptoKey, Error> {
    use CryptoKey as K;
    use DeriveParameters as P;
    key.require_algorithm(parameters.name())?;
    if !key.usages().contains(&KeyUsage::DeriveKey) { return Err(Error::UsageNotPermitted); }
    algorithm.derived_bits()?;
    match (parameters, key) {
        (P::Hkdf(parameters), K::Hkdf(key)) => key.derive_key(parameters, algorithm, extractable, usages),
        (P::Pbkdf2(parameters), K::Pbkdf2(key)) => key.derive_key(parameters, algorithm, extractable, usages),
        (P::Ecdh { public }, K::EcPrivate(key)) => key.derive_key(ecdh_peer(public)?, algorithm, extractable, usages),
        (P::X25519 { public }, K::OkpPrivate(key)) => key.derive_key(x25519_peer(public)?, algorithm, extractable, usages),
        _ => Err(Error::UsageNotPermitted),
    }
}

/// Performs `wrapKey`; a JWK is wrapped as its JSON serialization.
pub fn wrap_key(format: KeyFormat, key: &CryptoKey, wrapping_key: &CryptoKey, parameters: CipherParameters<'_>) -> Result<Vec<u8>, Error> {
    use CipherParameters as P;
    use CryptoKey as K;
    wrapping_key.require_algorithm(parameters.name())?;
    if !wrapping_key.usages().contains(&KeyUsage::WrapKey) { return Err(Error::UsageNotPermitted); }
    let exported = Zeroizing::new(match export_key(format, key)? {
        ExportedKey::Bytes(bytes) => bytes,
        ExportedKey::Jwk(jwk) => jwk.to_json(),
    });
    match (parameters, wrapping_key) {
        (P::AesCbc { iv }, K::AesCbc(wrapping)) => wrapping.wrap_key(iv, &exported),
        (P::AesCtr { counter, length }, K::AesCtr(wrapping)) => wrapping.wrap_key(counter, length, &exported),
        (P::AesGcm { iv, additional_data, tag_length }, K::AesGcm(wrapping)) => wrapping.wrap_key(iv, additional_data, tag_length.unwrap_or(DEFAULT_TAG_BITS), &exported),
        (P::AesKw, K::AesKw(wrapping)) => wrapping.wrap_key(&exported),
        (P::ChaCha20Poly1305 { iv, additional_data, tag_length }, K::ChaCha20Poly1305(wrapping)) => wrapping.wrap_key(iv, additional_data, tag_length.unwrap_or(DEFAULT_TAG_BITS), &exported),
        (P::RsaOaep { label }, K::RsaPublic(wrapping)) => wrapping.wrap_key(label, &exported),
        _ => Err(Error::UsageNotPermitted),
    }
}

/// Performs `unwrapKey`.
pub fn unwrap_key(format: KeyFormat, wrapped_key: &[u8], unwrapping_key: &CryptoKey, parameters: CipherParameters<'_>,
    algorithm: ImportAlgorithm, extractable: Extractability, usages: &[KeyUsage]) -> Result<CryptoKey, Error> {
    use CipherParameters as P;
    use CryptoKey as K;
    unwrapping_key.require_algorithm(parameters.name())?;
    if !unwrapping_key.usages().contains(&KeyUsage::UnwrapKey) { return Err(Error::UsageNotPermitted); }
    let data = match (parameters, unwrapping_key) {
        (P::AesCbc { iv }, K::AesCbc(key)) => key.unwrap_key(iv, wrapped_key),
        (P::AesCtr { counter, length }, K::AesCtr(key)) => key.unwrap_key(counter, length, wrapped_key),
        (P::AesGcm { iv, additional_data, tag_length }, K::AesGcm(key)) => key.unwrap_key(iv, additional_data, tag_length.unwrap_or(DEFAULT_TAG_BITS), wrapped_key),
        (P::AesKw, K::AesKw(key)) => key.unwrap_key(wrapped_key),
        (P::ChaCha20Poly1305 { iv, additional_data, tag_length }, K::ChaCha20Poly1305(key)) => key.unwrap_key(iv, additional_data, tag_length.unwrap_or(DEFAULT_TAG_BITS), wrapped_key),
        (P::RsaOaep { label }, K::RsaPrivate(key)) => key.unwrap_key(label, wrapped_key),
        _ => Err(Error::UsageNotPermitted),
    }?;
    if format == KeyFormat::Jwk {
        let jwk = JsonWebKey::from_json(&data)?;
        import_key(format, KeyData::Jwk(&jwk), algorithm, extractable, usages)
    } else {
        import_key(format, KeyData::Bytes(&data), algorithm, extractable, usages)
    }
}
