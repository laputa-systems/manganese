//! A typed backend for Web Crypto keys, signatures, agreement and symmetric operations.
//!
//! This crate does not implement browser bindings or origin isolation.

use graviola::aead::AesGcm;
use graviola::hazmat::AesCbc;
use graviola::hashing::{Hash, Sha256, Sha384, Sha512};
use graviola::hashing::hmac::Hmac;
use hmac::{Hmac as Sha1Hmac, KeyInit, Mac};
use sha1::{Digest, Sha1};
use zeroize::{Zeroize, Zeroizing};

mod aes_gcm_parameters;
mod aes_modes;
mod derived_key;
mod ec;
mod jwk;
mod okp;
mod rsa_keys;
#[doc(inline)]
pub use aes_modes::{AesCtrKey, AesKwKey};
#[doc(inline)]
pub use derived_key::{DerivedKey, DerivedKeyAlgorithm};
#[doc(inline)]
pub use ec::{EcAlgorithm, EcJsonWebKey, EcKeyPair, EcPrivateKey, EcPublicKey, NamedCurve};
pub use jwk::JsonWebKey;
#[doc(inline)]
pub use okp::{OkpAlgorithm, OkpJsonWebKey, OkpKeyPair, OkpPrivateKey, OkpPublicKey};
#[doc(inline)]
pub use rsa_keys::{RsaAlgorithm, RsaJsonWebKey, RsaKeyPair, RsaPrivateKey, RsaPublicKey, RsaSignatureParameters};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
/// Web Crypto failure categories. `Unsupported` denotes a valid operation outside this backend.
pub enum Error {
    Data,
    Syntax,
    InvalidAccess,
    Operation,
    QuotaExceeded,
    Unsupported,
    Type,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for Error {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Extractability {
    Extractable,
    NonExtractable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HashAlgorithm {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

pub fn digest(hash: HashAlgorithm, data: &[u8]) -> Vec<u8> {
    match hash {
        HashAlgorithm::Sha1 => Sha1::digest(data).to_vec(),
        HashAlgorithm::Sha256 => Sha256::hash(data).as_ref().to_vec(),
        HashAlgorithm::Sha384 => Sha384::hash(data).as_ref().to_vec(),
        HashAlgorithm::Sha512 => Sha512::hash(data).as_ref().to_vec(),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeyUsage {
    Encrypt,
    Decrypt,
    WrapKey,
    UnwrapKey,
    Sign,
    Verify,
    DeriveBits,
    DeriveKey,
}

/// Fills a Web Crypto integer array's byte storage after the caller checks its type.
/// Returns `QuotaExceeded` above 65,536 bytes and `Operation` if the system RNG fails.
pub fn get_random_values(bytes: &mut [u8]) -> Result<(), Error> {
    if bytes.len() > 65536 { return Err(Error::QuotaExceeded); }
    graviola::random::fill(bytes).map_err(|_| Error::Operation)
}

/// Returns an RFC 9562 version 4 UUID using system entropy.
pub fn random_uuid() -> Result<String, Error> {
    let mut bytes = [0u8; 16];
    get_random_values(&mut bytes)?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let [a, b, c, d, e, f, g, h, i, j, k, l, m, n, o, p] = bytes;
    Ok(format!("{a:02x}{b:02x}{c:02x}{d:02x}-{e:02x}{f:02x}-{g:02x}{h:02x}-{i:02x}{j:02x}-{k:02x}{l:02x}{m:02x}{n:02x}{o:02x}{p:02x}"))
}

fn random_key_bytes(length_bits: u32) -> Result<Zeroizing<Vec<u8>>, Error> {
    let length = (length_bits as usize).div_ceil(8);
    let mut bytes = Zeroizing::new(Vec::new());
    bytes.try_reserve_exact(length).map_err(|_| Error::Operation)?;
    bytes.resize(length, 0);
    graviola::random::fill(&mut bytes).map_err(|_| Error::Operation)?;
    mask_partial_byte(&mut bytes, length_bits as usize);
    Ok(bytes)
}

fn mask_partial_byte(bytes: &mut [u8], length_bits: usize) {
    let remainder = length_bits % 8;
    if remainder != 0 { bytes[bytes.len() - 1] &= 0xff << (8 - remainder); }
}

fn ordered_usages(usages: &[KeyUsage], allowed: &[KeyUsage]) -> Result<Vec<KeyUsage>, Error> {
    if usages.iter().any(|usage| !allowed.contains(usage)) { return Err(Error::Syntax); }
    Ok(allowed.iter().copied().filter(|usage| usages.contains(usage)).collect())
}

struct KeyMaterial {
    bytes: Zeroizing<Vec<u8>>,
    extractable: Extractability,
    usages: Vec<KeyUsage>,
}

impl KeyMaterial {
    fn new(bytes: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        if usages.is_empty() {
            return Err(Error::Syntax);
        }
        Ok(Self { bytes: Zeroizing::new(bytes.to_vec()), extractable, usages: usages.to_vec() })
    }

    fn export(&self) -> Result<Vec<u8>, Error> {
        if self.extractable == Extractability::NonExtractable { return Err(Error::InvalidAccess); }
        Ok(self.bytes.to_vec())
    }

    fn require(&self, usage: KeyUsage) -> Result<(), Error> {
        if self.usages.contains(&usage) { Ok(()) } else { Err(Error::InvalidAccess) }
    }
}

/// An AES-CBC key with Web Crypto usage and extractability restrictions.
/// The provider supports 128- and 256-bit keys; 192-bit keys return `Operation`.
pub struct AesCbcKey(KeyMaterial);

impl std::fmt::Debug for AesCbcKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("AesCbcKey([REDACTED])") }
}

impl AesCbcKey {
    /// Generates a key using the system RNG.
    pub fn generate(length_bits: u16, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = ordered_usages(usages, &[KeyUsage::Encrypt, KeyUsage::Decrypt, KeyUsage::WrapKey, KeyUsage::UnwrapKey])?;
        if !matches!(length_bits, 128 | 256) { return Err(Error::Operation); }
        if usages.is_empty() { return Err(Error::Syntax); }
        let bytes = random_key_bytes(u32::from(length_bits))?;
        Ok(Self(KeyMaterial { bytes, extractable, usages }))
    }

    pub fn length_bits(&self) -> usize { self.0.bytes.len() * 8 }
    pub fn usages(&self) -> &[KeyUsage] { &self.0.usages }

    pub fn import_raw(bytes: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = ordered_usages(usages, &[KeyUsage::Encrypt, KeyUsage::Decrypt, KeyUsage::WrapKey, KeyUsage::UnwrapKey])?;
        match bytes.len() { 16 | 32 => Ok(Self(KeyMaterial::new(bytes, extractable, &usages)?)), 24 => Err(Error::Operation), _ => Err(Error::Data) }
    }

    /// Imports a symmetric JWK after Web IDL conversion.
    pub fn import_jwk(input: &JsonWebKey, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = ordered_usages(usages, &[KeyUsage::Encrypt, KeyUsage::Decrypt, KeyUsage::WrapKey, KeyUsage::UnwrapKey])?;
        let bytes = jwk::import(input, extractable, &usages, "enc")?;
        let alg = match bytes.len() { 16 => "A128CBC", 24 => "A192CBC", 32 => "A256CBC", _ => return Err(Error::Data) };
        if input.alg.as_deref().is_some_and(|value| value != alg) { return Err(Error::Data); }
        Self::import_raw(&bytes, extractable, &usages)
    }

    /// Exports the key as a symmetric JWK if it is extractable.
    pub fn export_jwk(&self) -> Result<JsonWebKey, Error> {
        let bytes = Zeroizing::new(self.0.export()?);
        Ok(jwk::export(&bytes, &self.0.usages, if bytes.len() == 16 { "A128CBC" } else { "A256CBC" }))
    }

    pub fn export_raw(&self) -> Result<Vec<u8>, Error> { self.0.export() }

    /// Encrypts with AES-CBC and PKCS#7 padding. The caller supplies a fresh unpredictable IV.
    pub fn encrypt(&self, iv: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, Error> {
        self.0.require(KeyUsage::Encrypt)?;
        self.encrypt_cbc(iv, plaintext)
    }

    /// Wraps key bytes already exported under their extractability policy.
    pub fn wrap_key(&self, iv: &[u8], exported_key: &[u8]) -> Result<Vec<u8>, Error> {
        self.0.require(KeyUsage::WrapKey)?;
        self.encrypt_cbc(iv, exported_key)
    }

    fn encrypt_cbc(&self, iv: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, Error> {
        let iv = iv.try_into().map_err(|_| Error::Operation)?;
        let padding = 16 - plaintext.len() % 16;
        let size = plaintext.len().checked_add(padding).ok_or(Error::Operation)?;
        let mut result = Vec::new();
        result.try_reserve_exact(size).map_err(|_| Error::Operation)?;
        result.extend_from_slice(plaintext);
        result.resize(size, padding as u8);
        AesCbc::new(&self.0.bytes).map_err(|_| Error::Operation)?.encrypt(iv, &mut result).map_err(|_| Error::Operation)?;
        Ok(result)
    }

    /// Decrypts AES-CBC and verifies PKCS#7 padding. CBC does not authenticate ciphertext.
    pub fn decrypt(&self, iv: &[u8], ciphertext: &[u8]) -> Result<Vec<u8>, Error> {
        self.0.require(KeyUsage::Decrypt)?;
        self.decrypt_cbc(iv, ciphertext).map(|mut plain| std::mem::take(&mut *plain))
    }

    pub fn unwrap_key(&self, iv: &[u8], ciphertext: &[u8]) -> Result<Zeroizing<Vec<u8>>, Error> {
        self.0.require(KeyUsage::UnwrapKey)?;
        self.decrypt_cbc(iv, ciphertext)
    }

    fn decrypt_cbc(&self, iv: &[u8], ciphertext: &[u8]) -> Result<Zeroizing<Vec<u8>>, Error> {
        let iv = iv.try_into().map_err(|_| Error::Operation)?;
        if ciphertext.is_empty() || ciphertext.len() % 16 != 0 { return Err(Error::Operation); }
        let mut result = Zeroizing::new(ciphertext.to_vec());
        AesCbc::new(&self.0.bytes).map_err(|_| Error::Operation)?.decrypt(iv, &mut result).map_err(|_| Error::Operation)?;
        let padding = result[result.len() - 1];
        let mut invalid = u8::from(padding == 0 || padding > 16);
        for offset in 0..16 {
            let mask = ((offset as u16).wrapping_sub(u16::from(padding)) >> 8) as u8;
            invalid |= (result[result.len() - 1 - offset] ^ padding) & mask;
        }
        if invalid != 0 { return Err(Error::Operation); }
        let plain_length = result.len() - usize::from(padding);
        result[plain_length..].zeroize();
        result.truncate(plain_length);
        Ok(result)
    }
}

/// A raw AES-GCM key with Web Crypto usage and extractability restrictions.
///
/// Hydrogen supports 128- and 256-bit keys.
pub struct AesGcmKey(KeyMaterial);

impl std::fmt::Debug for AesGcmKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("AesGcmKey([REDACTED])") }
}

impl AesGcmKey {
    /// Generates a 128- or 256-bit key using the system RNG.
    pub fn generate(length_bits: u16, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = ordered_usages(usages, &[KeyUsage::Encrypt, KeyUsage::Decrypt, KeyUsage::WrapKey, KeyUsage::UnwrapKey])?;
        if !matches!(length_bits, 128 | 256) { return Err(Error::Operation); }
        if usages.is_empty() { return Err(Error::Syntax); }
        let bytes = random_key_bytes(u32::from(length_bits))?;
        Ok(Self(KeyMaterial { bytes, extractable, usages }))
    }

    pub fn length_bits(&self) -> usize { self.0.bytes.len() * 8 }
    pub fn usages(&self) -> &[KeyUsage] { &self.0.usages }

    pub fn import_raw(bytes: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        if usages.iter().any(|u| !matches!(u, KeyUsage::Encrypt | KeyUsage::Decrypt | KeyUsage::WrapKey | KeyUsage::UnwrapKey)) {
            return Err(Error::Syntax);
        }
        match bytes.len() {
            16 | 32 => Ok(Self(KeyMaterial::new(bytes, extractable, usages)?)),
            24 => Err(Error::Operation),
            _ => Err(Error::Data),
        }
    }

    /// Imports a symmetric JWK after Web IDL conversion.
    pub fn import_jwk(input: &JsonWebKey, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        if usages.iter().any(|u| !matches!(u, KeyUsage::Encrypt | KeyUsage::Decrypt | KeyUsage::WrapKey | KeyUsage::UnwrapKey)) { return Err(Error::Syntax); }
        let bytes = jwk::import(input, extractable, usages, "enc")?;
        let alg = match bytes.len() { 16 => "A128GCM", 24 => "A192GCM", 32 => "A256GCM", _ => return Err(Error::Data) };
        if input.alg.as_deref().is_some_and(|value| value != alg) { return Err(Error::Data); }
        Self::import_raw(&bytes, extractable, usages)
    }

    /// Exports the key as a symmetric JWK if it is extractable.
    pub fn export_jwk(&self) -> Result<JsonWebKey, Error> {
        let bytes = Zeroizing::new(self.0.export()?);
        Ok(jwk::export(&bytes, &self.0.usages, if bytes.len() == 16 { "A128GCM" } else { "A256GCM" }))
    }

    pub fn export_raw(&self) -> Result<Vec<u8>, Error> { self.0.export() }

    pub fn encrypt(&self, iv: &[u8], aad: &[u8], tag_bits: u16, plaintext: &[u8]) -> Result<Vec<u8>, Error> {
        self.0.require(KeyUsage::Encrypt)?;
        self.encrypt_gcm(iv, aad, tag_bits, plaintext)
    }

    /// Wraps key bytes already exported under their extractability policy.
    pub fn wrap_key(&self, iv: &[u8], aad: &[u8], tag_bits: u16, exported_key: &[u8]) -> Result<Vec<u8>, Error> {
        self.0.require(KeyUsage::WrapKey)?;
        self.encrypt_gcm(iv, aad, tag_bits, exported_key)
    }

    fn encrypt_gcm(&self, iv: &[u8], aad: &[u8], tag_bits: u16, plaintext: &[u8]) -> Result<Vec<u8>, Error> {
        let tag_bytes = gcm_tag_bytes(tag_bits)?;
        validate_gcm_sizes(iv, aad, plaintext.len())?;
        let mut result = plaintext.to_vec();
        let tag = if let (Ok(nonce), 16) = (iv.try_into(), tag_bytes) {
            let mut tag = [0; 16];
            AesGcm::new(&self.0.bytes).encrypt(nonce, aad, &mut result, &mut tag);
            tag
        } else {
            aes_gcm_parameters::Gcm::new(&self.0.bytes, iv)?.encrypt(aad, &mut result)
        };
        result.extend_from_slice(&tag[..tag_bytes]);
        Ok(result)
    }

    pub fn decrypt(&self, iv: &[u8], aad: &[u8], tag_bits: u16, ciphertext: &[u8]) -> Result<Vec<u8>, Error> {
        self.0.require(KeyUsage::Decrypt)?;
        self.decrypt_gcm(iv, aad, tag_bits, ciphertext).map(|mut plain| std::mem::take(&mut *plain))
    }

    pub fn unwrap_key(&self, iv: &[u8], aad: &[u8], tag_bits: u16, ciphertext: &[u8]) -> Result<Zeroizing<Vec<u8>>, Error> {
        self.0.require(KeyUsage::UnwrapKey)?;
        self.decrypt_gcm(iv, aad, tag_bits, ciphertext)
    }

    fn decrypt_gcm(&self, iv: &[u8], aad: &[u8], tag_bits: u16, ciphertext: &[u8]) -> Result<Zeroizing<Vec<u8>>, Error> {
        let tag_bytes = gcm_tag_bytes(tag_bits)?;
        let split = ciphertext.len().checked_sub(tag_bytes).ok_or(Error::Operation)?;
        validate_gcm_sizes(iv, aad, split)?;
        let (ciphertext, tag) = ciphertext.split_at(split);
        let mut result = Zeroizing::new(ciphertext.to_vec());
        if let (Ok(nonce), 16) = (iv.try_into(), tag_bytes) {
            AesGcm::new(&self.0.bytes).decrypt(nonce, aad, &mut result, tag).map_err(|_| Error::Operation)?;
        } else {
            aes_gcm_parameters::Gcm::new(&self.0.bytes, iv)?.decrypt(aad, &mut result, tag)?;
        }
        Ok(result)
    }
}

fn gcm_tag_bytes(tag_bits: u16) -> Result<usize, Error> {
    if !matches!(tag_bits, 32 | 64 | 96 | 104 | 112 | 120 | 128) { return Err(Error::Operation); }
    Ok(usize::from(tag_bits / 8))
}

fn validate_gcm_sizes(iv: &[u8], aad: &[u8], data_len: usize) -> Result<(), Error> {
    if iv.is_empty() || (data_len as u64) > (1u64 << 36) - 32 || (aad.len() as u64) > u64::MAX / 8 || (iv.len() as u64) > u64::MAX / 8 {
        return Err(Error::Operation);
    }
    Ok(())
}

/// A raw HMAC key with an associated SHA hash and restricted usages.
pub struct HmacKey {
    material: KeyMaterial,
    hash: HashAlgorithm,
    length_bits: usize,
}

impl std::fmt::Debug for HmacKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("HmacKey([REDACTED])") }
}

impl HmacKey {
    /// Generates a key using the system RNG; omitted length selects the hash block size.
    pub fn generate(hash: HashAlgorithm, length_bits: Option<u32>, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = ordered_usages(usages, &[KeyUsage::Sign, KeyUsage::Verify])?;
        let length_bits = length_bits.unwrap_or(match hash { HashAlgorithm::Sha1 | HashAlgorithm::Sha256 => 512, HashAlgorithm::Sha384 | HashAlgorithm::Sha512 => 1024 });
        if length_bits == 0 { return Err(Error::Operation); }
        if usages.is_empty() { return Err(Error::Syntax); }
        let bytes = random_key_bytes(length_bits)?;
        Ok(Self { material: KeyMaterial { bytes, extractable, usages }, hash, length_bits: length_bits as usize })
    }

    pub fn length_bits(&self) -> usize { self.length_bits }
    pub fn usages(&self) -> &[KeyUsage] { &self.material.usages }

    pub fn import_raw(bytes: &[u8], hash: HashAlgorithm, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        Self::import_raw_with_length(bytes, hash, None, extractable, usages)
    }

    /// Imports a raw HMAC key with an optional bit length, masking unused low bits.
    /// A specified length must be nonzero and occupy the final input byte.
    pub fn import_raw_with_length(bytes: &[u8], hash: HashAlgorithm, length_bits: Option<u32>, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        if usages.iter().any(|u| !matches!(u, KeyUsage::Sign | KeyUsage::Verify)) { return Err(Error::Syntax); }
        if bytes.is_empty() { return Err(Error::Data); }
        let length_bits = match length_bits {
            Some(length) if length != 0 && (length as usize).div_ceil(8) == bytes.len() => length as usize,
            Some(_) => return Err(Error::Data),
            None => bytes.len().checked_mul(8).ok_or(Error::Data)?,
        };
        let mut material = KeyMaterial::new(bytes, extractable, usages)?;
        mask_partial_byte(&mut material.bytes, length_bits);
        Ok(Self { material, hash, length_bits })
    }

    /// Imports a symmetric JWK after Web IDL conversion.
    pub fn import_jwk(input: &JsonWebKey, hash: HashAlgorithm, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        Self::import_jwk_with_length(input, hash, None, extractable, usages)
    }

    /// Imports a symmetric JWK with an optional bit length after Web IDL conversion.
    /// A specified length must be nonzero and occupy the final decoded byte.
    pub fn import_jwk_with_length(input: &JsonWebKey, hash: HashAlgorithm, length_bits: Option<u32>, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        if usages.iter().any(|u| !matches!(u, KeyUsage::Sign | KeyUsage::Verify)) { return Err(Error::Syntax); }
        let bytes = jwk::import(input, extractable, usages, "sig")?;
        if bytes.is_empty() { return Err(Error::Data); }
        if input.alg.as_deref().is_some_and(|value| value != hmac_alg(hash)) { return Err(Error::Data); }
        Self::import_raw_with_length(&bytes, hash, length_bits, extractable, usages)
    }

    /// Exports the key as a symmetric JWK if it is extractable.
    pub fn export_jwk(&self) -> Result<JsonWebKey, Error> {
        let bytes = Zeroizing::new(self.material.export()?);
        Ok(jwk::export(&bytes, &self.material.usages, hmac_alg(self.hash)))
    }

    pub fn export_raw(&self) -> Result<Vec<u8>, Error> { self.material.export() }

    pub fn sign(&self, data: &[u8]) -> Result<Vec<u8>, Error> {
        self.material.require(KeyUsage::Sign)?;
        Ok(match self.hash {
            HashAlgorithm::Sha1 => sign_sha1(&self.material.bytes, data),
            HashAlgorithm::Sha256 => sign::<Sha256>(&self.material.bytes, data),
            HashAlgorithm::Sha384 => sign::<Sha384>(&self.material.bytes, data),
            HashAlgorithm::Sha512 => sign::<Sha512>(&self.material.bytes, data),
        })
    }

    pub fn verify(&self, signature: &[u8], data: &[u8]) -> Result<bool, Error> {
        self.material.require(KeyUsage::Verify)?;
        Ok(match self.hash {
            HashAlgorithm::Sha1 => {
                let mut hmac = Sha1Hmac::<Sha1>::new_from_slice(&self.material.bytes).expect("HMAC accepts any key length");
                hmac.update(data);
                hmac.verify_slice(signature).is_ok()
            }
            HashAlgorithm::Sha256 => verify::<Sha256>(&self.material.bytes, signature, data),
            HashAlgorithm::Sha384 => verify::<Sha384>(&self.material.bytes, signature, data),
            HashAlgorithm::Sha512 => verify::<Sha512>(&self.material.bytes, signature, data),
        })
    }
}

fn hmac_alg(hash: HashAlgorithm) -> &'static str {
    match hash { HashAlgorithm::Sha1 => "HS1", HashAlgorithm::Sha256 => "HS256", HashAlgorithm::Sha384 => "HS384", HashAlgorithm::Sha512 => "HS512" }
}

fn sign_sha1(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut hmac = Sha1Hmac::<Sha1>::new_from_slice(key).expect("HMAC accepts any key length");
    hmac.update(data);
    hmac.finalize().into_bytes().to_vec()
}

fn sign<H: Hash>(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut hmac = Hmac::<H>::new(key);
    hmac.update(data);
    hmac.finish().as_ref().to_vec()
}

fn verify<H: Hash>(key: &[u8], signature: &[u8], data: &[u8]) -> bool {
    let mut hmac = Hmac::<H>::new(key);
    hmac.update(data);
    hmac.verify(signature).is_ok()
}

/// A nonextractable raw HKDF key.
pub struct HkdfKey(KeyMaterial);

impl std::fmt::Debug for HkdfKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("HkdfKey([REDACTED])") }
}

impl HkdfKey {
    pub fn import_raw(bytes: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        if extractable == Extractability::Extractable || usages.iter().any(|u| !matches!(u, KeyUsage::DeriveBits | KeyUsage::DeriveKey)) {
            return Err(Error::Syntax);
        }
        Ok(Self(KeyMaterial::new(bytes, Extractability::NonExtractable, usages)?))
    }

    pub fn derive_bits(&self, hash: HashAlgorithm, salt: &[u8], info: &[u8], length_bits: usize) -> Result<Vec<u8>, Error> {
        self.0.require(KeyUsage::DeriveBits)?;
        self.derive(HkdfParameters { hash, salt, info }, length_bits)
            .map(|mut bytes| std::mem::take(&mut *bytes))
    }

    pub fn derive_key(&self, params: HkdfParameters<'_>, algorithm: DerivedKeyAlgorithm,
                      extractable: Extractability, usages: &[KeyUsage]) -> Result<DerivedKey, Error> {
        self.0.require(KeyUsage::DeriveKey)?;
        let bytes = self.derive(params, algorithm.length_bits()?)?;
        algorithm.import(&bytes, extractable, usages)
    }

    pub fn export_raw(&self) -> Result<Vec<u8>, Error> { Err(Error::Unsupported) }

    fn derive(&self, params: HkdfParameters<'_>, length: usize) -> Result<Zeroizing<Vec<u8>>, Error> {
        if !length.is_multiple_of(8) { return Err(Error::Operation); }
        match params.hash {
            HashAlgorithm::Sha1 => hkdf_expand(20, length / 8, &self.0.bytes, params, |key, parts, out| {
                let mut hmac = Sha1Hmac::<Sha1>::new_from_slice(key).expect("HMAC accepts any key length");
                for part in parts { hmac.update(part); }
                let mut digest = hmac.finalize().into_bytes();
                out.copy_from_slice(&digest);
                digest.zeroize();
            }),
            HashAlgorithm::Sha256 => hkdf::<Sha256>(&self.0.bytes, params, length / 8),
            HashAlgorithm::Sha384 => hkdf::<Sha384>(&self.0.bytes, params, length / 8),
            HashAlgorithm::Sha512 => hkdf::<Sha512>(&self.0.bytes, params, length / 8),
        }
    }
}

/// Parameters for deriving key material with HKDF.
#[derive(Clone, Copy, Debug)]
pub struct HkdfParameters<'a> {
    pub hash: HashAlgorithm,
    pub salt: &'a [u8],
    pub info: &'a [u8],
}

fn hkdf<H: Hash>(key: &[u8], params: HkdfParameters<'_>, length: usize) -> Result<Zeroizing<Vec<u8>>, Error> {
    hkdf_expand(H::zeroed_output().as_ref().len(), length, key, params, |key, parts, out| {
        let mut hmac = Hmac::<H>::new(key);
        for part in parts { hmac.update(part); }
        let mut digest = hmac.finish();
        out.copy_from_slice(digest.as_ref());
        digest.as_mut().zeroize();
    })
}

fn hkdf_expand(digest_size: usize, length: usize, input: &[u8], params: HkdfParameters<'_>,
               mac: impl Fn(&[u8], &[&[u8]], &mut [u8])) -> Result<Zeroizing<Vec<u8>>, Error> {
    let blocks = u8::try_from(length.div_ceil(digest_size)).map_err(|_| Error::Operation)?;
    let mut output = Zeroizing::new(Vec::with_capacity(length));
    let mut key = Zeroizing::new(vec![0; digest_size]);
    mac(params.salt, &[input], &mut key);
    let mut previous = Zeroizing::new(vec![0; digest_size]);
    let mut next = Zeroizing::new(vec![0; digest_size]);
    let mut used = 0;
    for index in 1..=blocks {
        mac(&key, &[&previous[..used], params.info, &[index]], &mut next);
        std::mem::swap(&mut previous, &mut next);
        used = digest_size;
        let take = (length - output.len()).min(digest_size);
        output.extend_from_slice(&previous[..take]);
    }
    Ok(output)
}

/// Hash choices for PBKDF2.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Pbkdf2Hash { Sha1, Sha256, Sha384, Sha512 }

/// Parameters for deriving a key from a PBKDF2 password.
#[derive(Clone, Copy, Debug)]
pub struct Pbkdf2Parameters<'a> {
    /// Hash used by PBKDF2's pseudorandom function.
    pub hash: Pbkdf2Hash,
    /// Salt supplied by the caller.
    pub salt: &'a [u8],
    /// Number of PBKDF2 iterations; zero is rejected.
    pub iterations: u32,
}

/// A nonextractable raw PBKDF2 key with restricted usages.
pub struct Pbkdf2Key(KeyMaterial);

impl std::fmt::Debug for Pbkdf2Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("Pbkdf2Key([REDACTED])") }
}

impl Pbkdf2Key {
    /// Imports password bytes. PBKDF2 keys must be nonextractable.
    pub fn import_raw(bytes: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = ordered_usages(usages, &[KeyUsage::DeriveKey, KeyUsage::DeriveBits])?;
        if extractable == Extractability::Extractable { return Err(Error::Syntax); }
        Ok(Self(KeyMaterial::new(bytes, Extractability::NonExtractable, &usages)?))
    }

    /// Derives a byte-aligned number of bits. An omitted length returns `Operation`.
    pub fn derive_bits(&self, hash: Pbkdf2Hash, salt: &[u8], iterations: u32, length_bits: Option<usize>) -> Result<Vec<u8>, Error> {
        self.0.require(KeyUsage::DeriveBits)?;
        let length = length_bits.ok_or(Error::Operation)?;
        self.derive(hash, salt, iterations, length)
    }

    pub fn derive_key(&self, params: Pbkdf2Parameters<'_>, algorithm: DerivedKeyAlgorithm,
                      extractable: Extractability, usages: &[KeyUsage]) -> Result<DerivedKey, Error> {
        self.0.require(KeyUsage::DeriveKey)?;
        let bytes = Zeroizing::new(self.derive(params.hash, params.salt, params.iterations, algorithm.length_bits()?)?);
        algorithm.import(&bytes, extractable, usages)
    }

    /// Derives an AES-GCM key using the password's derive-key permission.
    ///
    /// # Errors
    /// Rejects invalid usage, unsupported key lengths and invalid PBKDF2 parameters.
    pub fn derive_aes_gcm(&self, params: Pbkdf2Parameters<'_>, length_bits: u16,
        extractable: Extractability, usages: &[KeyUsage]) -> Result<AesGcmKey, Error> {
        let (bytes, usages) = self.derive_aes_material(params, length_bits, usages)?;
        AesGcmKey::import_raw(&bytes, extractable, &usages)
    }

    /// Derives an AES-CBC key using the password's derive-key permission.
    ///
    /// # Errors
    /// Rejects invalid usage, unsupported key lengths and invalid PBKDF2 parameters.
    pub fn derive_aes_cbc(&self, params: Pbkdf2Parameters<'_>, length_bits: u16,
        extractable: Extractability, usages: &[KeyUsage]) -> Result<AesCbcKey, Error> {
        let (bytes, usages) = self.derive_aes_material(params, length_bits, usages)?;
        AesCbcKey::import_raw(&bytes, extractable, &usages)
    }

    fn derive_aes_material(&self, params: Pbkdf2Parameters<'_>, length_bits: u16,
        usages: &[KeyUsage]) -> Result<(Zeroizing<Vec<u8>>, Vec<KeyUsage>), Error> {
        self.0.require(KeyUsage::DeriveKey)?;
        let usages = ordered_usages(usages, &[KeyUsage::Encrypt, KeyUsage::Decrypt, KeyUsage::WrapKey, KeyUsage::UnwrapKey])?;
        if usages.is_empty() { return Err(Error::Syntax); }
        if !matches!(length_bits, 128 | 256) { return Err(Error::Operation); }
        let bytes = Zeroizing::new(self.derive(params.hash, params.salt, params.iterations, usize::from(length_bits))?);
        Ok((bytes, usages))
    }

    /// Derives an HMAC key, using the hash block size when the length is omitted.
    ///
    /// # Errors
    /// Rejects invalid usage, zero or non-byte-aligned lengths and invalid PBKDF2 parameters.
    pub fn derive_hmac(&self, params: Pbkdf2Parameters<'_>, hash: HashAlgorithm, length_bits: Option<u32>,
        extractable: Extractability, usages: &[KeyUsage]) -> Result<HmacKey, Error> {
        self.0.require(KeyUsage::DeriveKey)?;
        let usages = ordered_usages(usages, &[KeyUsage::Sign, KeyUsage::Verify])?;
        if usages.is_empty() { return Err(Error::Syntax); }
        let length = length_bits.unwrap_or(match hash { HashAlgorithm::Sha1 | HashAlgorithm::Sha256 => 512, HashAlgorithm::Sha384 | HashAlgorithm::Sha512 => 1024 });
        if length == 0 { return Err(Error::Type); }
        let bytes = Zeroizing::new(self.derive(params.hash, params.salt, params.iterations, length as usize)?);
        HmacKey::import_raw_with_length(&bytes, hash, Some(length), extractable, &usages)
    }

    /// PBKDF2 password keys cannot be exported in Web Crypto.
    ///
    /// # Errors
    /// Always returns [`Error::Unsupported`].
    pub fn export_raw(&self) -> Result<Vec<u8>, Error> { Err(Error::Unsupported) }

    fn derive(&self, hash: Pbkdf2Hash, salt: &[u8], iterations: u32, length: usize) -> Result<Vec<u8>, Error> {
        if !length.is_multiple_of(8) || iterations == 0 { return Err(Error::Operation); }
        match hash {
            Pbkdf2Hash::Sha1 => {
                let mac = Sha1Hmac::<Sha1>::new_from_slice(&self.0.bytes).expect("HMAC accepts any key length");
                pbkdf2_with(salt, iterations, length / 8, 20, |input, suffix, output| {
                    let mut mac = mac.clone();
                    mac.update(input);
                    mac.update(suffix);
                    let mut result = mac.finalize().into_bytes();
                    output.copy_from_slice(&result);
                    result.zeroize();
                })
            }
            Pbkdf2Hash::Sha256 => pbkdf2::<Sha256>(&self.0.bytes, salt, iterations, length / 8),
            Pbkdf2Hash::Sha384 => pbkdf2::<Sha384>(&self.0.bytes, salt, iterations, length / 8),
            Pbkdf2Hash::Sha512 => pbkdf2::<Sha512>(&self.0.bytes, salt, iterations, length / 8),
        }
    }
}

fn pbkdf2<H: Hash + Clone>(password: &[u8], salt: &[u8], iterations: u32, length: usize) -> Result<Vec<u8>, Error> {
    let digest_length = H::zeroed_output().as_ref().len();
    let mac = Hmac::<H>::new(password);
    pbkdf2_with(salt, iterations, length, digest_length, |input, suffix, output| {
        let mut mac = mac.clone();
        mac.update(input);
        mac.update(suffix);
        let mut result = mac.finish();
        output.copy_from_slice(result.as_ref());
        result.as_mut().zeroize();
    })
}

fn pbkdf2_with(salt: &[u8], iterations: u32, length: usize, digest_length: usize,
    mac: impl Fn(&[u8], &[u8], &mut [u8])) -> Result<Vec<u8>, Error> {
    let blocks = length.div_ceil(digest_length);
    if blocks > u32::MAX as usize { return Err(Error::Operation); }
    let mut result = Zeroizing::new(Vec::new());
    result.try_reserve_exact(length).map_err(|_| Error::Operation)?;
    let mut previous = Zeroizing::new(vec![0; digest_length]);
    let mut block = Zeroizing::new(vec![0; digest_length]);
    let mut next = Zeroizing::new(vec![0; digest_length]);
    for index in 1..=blocks {
        mac(salt, &(index as u32).to_be_bytes(), &mut previous);
        block.copy_from_slice(&previous);
        for _ in 1..iterations {
            mac(&previous, &[], &mut next);
            previous.copy_from_slice(&next);
            for (byte, value) in block.iter_mut().zip(previous.iter()) { *byte ^= value; }
        }
        let take = (length - result.len()).min(digest_length);
        result.extend_from_slice(&block[..take]);
    }
    Ok(result.to_vec())
}
