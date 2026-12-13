use crate::{AesCbcKey, AesCtrKey, AesGcmKey, AesKwKey, Error, Extractability, HashAlgorithm, HmacKey, KeyUsage};

/// Web Crypto symmetric algorithms that may receive derived bits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DerivedKeyAlgorithm {
    AesCbc(u16),
    AesCtr(u16),
    AesGcm(u16),
    AesKw(u16),
    Hmac { hash: HashAlgorithm, length_bits: Option<u32> },
}

/// A symmetric key produced by a derive-key operation.
#[derive(Debug)]
pub enum DerivedKey {
    AesCbc(AesCbcKey),
    AesCtr(AesCtrKey),
    AesGcm(AesGcmKey),
    AesKw(AesKwKey),
    Hmac(HmacKey),
}

impl DerivedKey {
    pub fn export_raw(&self) -> Result<Vec<u8>, Error> {
        match self {
            Self::AesCbc(key) => key.export_raw(),
            Self::AesCtr(key) => key.export_raw(),
            Self::AesGcm(key) => key.export_raw(),
            Self::AesKw(key) => key.export_raw(),
            Self::Hmac(key) => key.export_raw(),
        }
    }
}

impl DerivedKeyAlgorithm {
    pub(crate) fn length_bits(self) -> Result<usize, Error> {
        match self {
            Self::AesCbc(bits) | Self::AesCtr(bits) | Self::AesGcm(bits) | Self::AesKw(bits) => {
                if !matches!(bits, 128 | 192 | 256) { return Err(Error::Operation); }
                Ok(usize::from(bits))
            }
            Self::Hmac { length_bits: Some(0), .. } => Err(Error::Type),
            Self::Hmac { length_bits: Some(bits), .. } => usize::try_from(bits).map_err(|_| Error::Operation),
            Self::Hmac { hash: HashAlgorithm::Sha1 | HashAlgorithm::Sha256, length_bits: None } => Ok(512),
            Self::Hmac { hash: HashAlgorithm::Sha384 | HashAlgorithm::Sha512, length_bits: None } => Ok(1024),
        }
    }

    pub(crate) fn import(self, bytes: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<DerivedKey, Error> {
        match self {
            Self::AesCbc(_) => AesCbcKey::import_raw(bytes, extractable, usages).map(DerivedKey::AesCbc),
            Self::AesCtr(_) => AesCtrKey::import_raw(bytes, extractable, usages).map(DerivedKey::AesCtr),
            Self::AesGcm(192) => Err(Error::Operation),
            Self::AesGcm(_) => AesGcmKey::import_raw(bytes, extractable, usages).map(DerivedKey::AesGcm),
            Self::AesKw(_) => AesKwKey::import_raw(bytes, extractable, usages).map(DerivedKey::AesKw),
            Self::Hmac { hash, length_bits } => HmacKey::import_raw_with_length(bytes, hash, length_bits, extractable, usages).map(DerivedKey::Hmac),
        }
    }
}
