use zeroize::Zeroizing;

use crate::Error;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Extractability {
    Extractable,
    NonExtractable,
}

/// Key usages, declared in the order that `CryptoKey.usages` and JWK `key_ops` report them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeyUsage {
    Encrypt,
    Decrypt,
    Sign,
    Verify,
    DeriveKey,
    DeriveBits,
    WrapKey,
    UnwrapKey,
    EncapsulateKey,
    EncapsulateBits,
    DecapsulateKey,
    DecapsulateBits,
}

impl KeyUsage {
    const ALL: [Self; 12] = [Self::Encrypt, Self::Decrypt, Self::Sign, Self::Verify,
        Self::DeriveKey, Self::DeriveBits, Self::WrapKey, Self::UnwrapKey,
        Self::EncapsulateKey, Self::EncapsulateBits, Self::DecapsulateKey, Self::DecapsulateBits];

    pub fn name(self) -> &'static str {
        match self {
            Self::Encrypt => "encrypt", Self::Decrypt => "decrypt", Self::Sign => "sign", Self::Verify => "verify",
            Self::DeriveKey => "deriveKey", Self::DeriveBits => "deriveBits",
            Self::WrapKey => "wrapKey", Self::UnwrapKey => "unwrapKey",
            Self::EncapsulateKey => "encapsulateKey", Self::EncapsulateBits => "encapsulateBits",
            Self::DecapsulateKey => "decapsulateKey", Self::DecapsulateBits => "decapsulateBits",
        }
    }

    pub fn parse(name: &str) -> Result<Self, Error> {
        Self::ALL.into_iter().find(|usage| usage.name() == name).ok_or(Error::InvalidKeyUsages)
    }
}

/// The key data formats that `importKey` and `exportKey` accept.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeyFormat {
    Raw,
    RawPublic,
    RawPrivate,
    RawSeed,
    RawSecret,
    Pkcs8,
    Spki,
    Jwk,
}

impl KeyFormat {
    pub fn parse(name: &str) -> Result<Self, Error> {
        Ok(match name {
            "raw" => Self::Raw,
            "raw-public" => Self::RawPublic,
            "raw-private" => Self::RawPrivate,
            "raw-seed" => Self::RawSeed,
            "raw-secret" => Self::RawSecret,
            "pkcs8" => Self::Pkcs8,
            "spki" => Self::Spki,
            "jwk" => Self::Jwk,
            _ => return Err(Error::InvalidKeyFormat(name.into())),
        })
    }
}

/// The system random source, for dependencies that take a `rand_core` generator.
pub(crate) struct GraviolaRng;

/// Rejects usages outside `allowed` and removes duplicates.
pub(crate) fn permitted_usages(usages: &[KeyUsage], allowed: &[KeyUsage]) -> Result<Vec<KeyUsage>, Error> {
    if usages.iter().any(|usage| !allowed.contains(usage)) { return Err(Error::UsagesNotPermitted); }
    Ok(KeyUsage::ALL.into_iter().filter(|usage| usages.contains(usage)).collect())
}

/// Secret and private keys must permit at least one operation.
pub(crate) fn require_some_usage(usages: &[KeyUsage]) -> Result<(), Error> {
    if usages.is_empty() { Err(Error::EmptyUsages) } else { Ok(()) }
}

/// The bytes and policy of a symmetric key.
pub(crate) struct KeyMaterial {
    pub(crate) bytes: Zeroizing<Vec<u8>>,
    pub(crate) extractable: Extractability,
    pub(crate) usages: Vec<KeyUsage>,
}

impl KeyMaterial {
    pub(crate) fn new(bytes: &[u8], extractable: Extractability, usages: Vec<KeyUsage>) -> Result<Self, Error> {
        require_some_usage(&usages)?;
        Ok(Self { bytes: Zeroizing::new(bytes.to_vec()), extractable, usages })
    }

    pub(crate) fn export(&self) -> Result<Vec<u8>, Error> {
        if self.extractable == Extractability::NonExtractable { return Err(Error::NotExtractable); }
        Ok(self.bytes.to_vec())
    }

    pub(crate) fn require(&self, usage: KeyUsage) -> Result<(), Error> {
        if self.usages.contains(&usage) { Ok(()) } else { Err(Error::UsageNotPermitted) }
    }
}
