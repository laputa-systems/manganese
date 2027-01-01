//! A typed backend for Web Crypto keys, signatures, agreement and symmetric operations.
//!
//! This crate does not implement browser bindings or origin isolation.

use graviola::hashing::{Hash, Sha256, Sha384, Sha512};
use graviola::hashing::hmac::Hmac;
use hmac::{Hmac as Sha1Hmac, KeyInit, Mac};
use sha1::{Digest, Sha1};
use zeroize::{Zeroize, Zeroizing};

mod aes_block;
mod aes_gcm_parameters;
mod aes_modes;
mod akp;
mod chacha;
mod ec;
mod error;
mod jwk;
mod kem;
mod key;
#[cfg(test)]
mod known_answers;
mod ml_dsa;
mod mlkem768_x25519;
mod okp;
mod private_key_info;
mod rsa_keys;
mod subtle_crypto;
mod supports;
#[doc(inline)]
pub use aes_modes::{AesCbcKey, AesCtrKey, AesGcmKey, AesKwKey};
#[doc(inline)]
pub use akp::{AkpAlgorithm, AkpKeyPair, AkpPrivateKey, AkpPublicKey};
#[doc(inline)]
pub use chacha::ChaCha20Poly1305Key;
#[doc(inline)]
pub use ec::{EcAlgorithm, EcKeyPair, EcPrivateKey, EcPublicKey, NamedCurve};
#[doc(inline)]
pub use error::{Error, KdfAlgorithm};
#[doc(inline)]
pub use jwk::{JsonType, JsonWebKey, JwkKeyType};
#[doc(inline)]
pub use kem::KemAlgorithm;
#[doc(inline)]
pub use key::{Extractability, KeyFormat, KeyUsage};
#[doc(inline)]
pub use ml_dsa::MlDsaAlgorithm;
#[doc(inline)]
pub use okp::{OkpAlgorithm, OkpKeyPair, OkpPrivateKey, OkpPublicKey};
#[doc(inline)]
pub use rsa_keys::{RsaAlgorithm, RsaKeyPair, RsaPrivateKey, RsaPublicKey, RsaSignatureParameters};
#[doc(inline)]
pub use subtle_crypto::{
    AlgorithmName, CipherParameters, CryptoKey, DeriveParameters, DerivedKeyAlgorithm, Encapsulation, ExportedKey,
    GenerateAlgorithm, GeneratedKey, ImportAlgorithm, KeyAlgorithm, KeyData, KeyType, SignatureAlgorithm, decapsulate_bits,
    decapsulate_key, decrypt, derive_bits, derive_key, encapsulate_bits, encapsulate_key, encrypt, export_key, generate_key,
    import_key, public_key, sign, unwrap_key, verify, wrap_key,
};
#[doc(inline)]
pub use supports::{Operation, supports};

use jwk::Expected;
use key::{KeyMaterial, permitted_usages, require_some_usage};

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

/// Fills a Web Crypto integer array's byte storage after the caller checks its type.
/// Returns [`Error::QuotaExceeded`] above 65,536 bytes and [`Error::Operation`] if the system RNG fails.
pub fn get_random_values(bytes: &mut [u8]) -> Result<(), Error> {
    if bytes.len() > 65536 { return Err(Error::QuotaExceeded { length: bytes.len() }); }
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
        let usages = permitted_usages(usages, HMAC_USAGES)?;
        let length_bits = length_bits.unwrap_or(block_bits(hash));
        if length_bits == 0 { return Err(Error::HmacGenerateLengthZero); }
        let bytes = random_key_bytes(length_bits)?;
        require_some_usage(&usages)?;
        Ok(Self { material: KeyMaterial { bytes, extractable, usages }, hash, length_bits: length_bits as usize })
    }

    pub fn length_bits(&self) -> usize { self.length_bits }
    pub fn hash(&self) -> HashAlgorithm { self.hash }
    pub fn usages(&self) -> &[KeyUsage] { &self.material.usages }
    pub fn extractability(&self) -> Extractability { self.material.extractable }

    pub fn import_raw(bytes: &[u8], hash: HashAlgorithm, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        Self::import_raw_with_length(bytes, hash, None, extractable, usages)
    }

    /// Imports a raw HMAC key with an optional bit length, masking unused low bits.
    /// A specified length must be nonzero and occupy the final input byte.
    pub fn import_raw_with_length(bytes: &[u8], hash: HashAlgorithm, length_bits: Option<u32>, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = permitted_usages(usages, HMAC_USAGES)?;
        if bytes.is_empty() { return Err(Error::HmacEmptyKey); }
        let length_bits = match length_bits {
            Some(length) if length != 0 && (length as usize).div_ceil(8) == bytes.len() => length as usize,
            Some(_) => return Err(Error::HmacImportLength),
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
        let usages = permitted_usages(usages, HMAC_USAGES)?;
        input.check_policy(Expected { kty: JwkKeyType::Oct, extractable, usages: &usages })?;
        let bytes = input.bytes("k")?;
        input.check_algorithm(&[hmac_alg(hash)])?;
        Self::import_raw_with_length(&bytes, hash, length_bits, extractable, &usages)
    }

    /// Exports the key as a symmetric JWK if it is extractable.
    pub fn export_jwk(&self) -> Result<JsonWebKey, Error> {
        let bytes = Zeroizing::new(self.material.export()?);
        let mut jwk = JsonWebKey::exported(JwkKeyType::Oct, &self.material.usages);
        jwk.set_bytes("k", &bytes);
        jwk.set_string("alg", hmac_alg(self.hash));
        Ok(jwk)
    }

    pub fn export_raw(&self) -> Result<Vec<u8>, Error> { self.material.export() }

    pub fn sign(&self, data: &[u8]) -> Result<Vec<u8>, Error> {
        self.material.require(KeyUsage::Sign)?;
        Ok(match self.hash {
            HashAlgorithm::Sha1 => sign_sha1(&self.material.bytes, data),
            HashAlgorithm::Sha256 => hmac_tag::<Sha256>(&self.material.bytes, data),
            HashAlgorithm::Sha384 => hmac_tag::<Sha384>(&self.material.bytes, data),
            HashAlgorithm::Sha512 => hmac_tag::<Sha512>(&self.material.bytes, data),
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
            HashAlgorithm::Sha256 => hmac_matches::<Sha256>(&self.material.bytes, signature, data),
            HashAlgorithm::Sha384 => hmac_matches::<Sha384>(&self.material.bytes, signature, data),
            HashAlgorithm::Sha512 => hmac_matches::<Sha512>(&self.material.bytes, signature, data),
        })
    }
}

const HMAC_USAGES: &[KeyUsage] = &[KeyUsage::Sign, KeyUsage::Verify];
const KDF_USAGES: &[KeyUsage] = &[KeyUsage::DeriveKey, KeyUsage::DeriveBits];

fn block_bits(hash: HashAlgorithm) -> u32 {
    match hash { HashAlgorithm::Sha1 | HashAlgorithm::Sha256 => 512, HashAlgorithm::Sha384 | HashAlgorithm::Sha512 => 1024 }
}

fn hmac_alg(hash: HashAlgorithm) -> &'static str {
    match hash { HashAlgorithm::Sha1 => "HS1", HashAlgorithm::Sha256 => "HS256", HashAlgorithm::Sha384 => "HS384", HashAlgorithm::Sha512 => "HS512" }
}

fn sign_sha1(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut hmac = Sha1Hmac::<Sha1>::new_from_slice(key).expect("HMAC accepts any key length");
    hmac.update(data);
    hmac.finalize().into_bytes().to_vec()
}

fn hmac_tag<H: Hash>(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut hmac = Hmac::<H>::new(key);
    hmac.update(data);
    hmac.finish().as_ref().to_vec()
}

fn hmac_matches<H: Hash>(key: &[u8], signature: &[u8], data: &[u8]) -> bool {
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
        let usages = permitted_usages(usages, KDF_USAGES)?;
        if extractable == Extractability::Extractable { return Err(Error::ExtractableKdfKey); }
        Ok(Self(KeyMaterial::new(bytes, Extractability::NonExtractable, usages)?))
    }

    pub fn usages(&self) -> &[KeyUsage] { &self.0.usages }

    /// Derives a byte-aligned number of bits. An omitted length is rejected.
    pub fn derive_bits(&self, params: HkdfParameters<'_>, length_bits: Option<usize>) -> Result<Vec<u8>, Error> {
        self.0.require(KeyUsage::DeriveBits)?;
        self.derive(params, length_bits).map(|mut bytes| std::mem::take(&mut *bytes))
    }

    pub fn derive_key(&self, params: HkdfParameters<'_>, algorithm: DerivedKeyAlgorithm,
                      extractable: Extractability, usages: &[KeyUsage]) -> Result<CryptoKey, Error> {
        self.0.require(KeyUsage::DeriveKey)?;
        subtle_crypto::derived_key(algorithm, extractable, usages, |length| self.derive(params, length))
    }

    /// HKDF keys cannot be exported in Web Crypto.
    ///
    /// # Errors
    /// Always returns [`Error::KdfExport`].
    pub fn export_raw(&self) -> Result<Vec<u8>, Error> { Err(Error::KdfExport(KdfAlgorithm::Hkdf)) }

    fn derive(&self, params: HkdfParameters<'_>, length: Option<usize>) -> Result<Zeroizing<Vec<u8>>, Error> {
        let length = length.ok_or(Error::HkdfLengthMissing)?;
        if !length.is_multiple_of(8) { return Err(Error::HkdfLengthNotByte); }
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
    let blocks = u8::try_from(length.div_ceil(digest_size)).map_err(|_| Error::HkdfLengthTooLong)?;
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
        let usages = permitted_usages(usages, KDF_USAGES)?;
        if extractable == Extractability::Extractable { return Err(Error::ExtractableKdfKey); }
        Ok(Self(KeyMaterial::new(bytes, Extractability::NonExtractable, usages)?))
    }

    pub fn usages(&self) -> &[KeyUsage] { &self.0.usages }

    /// Derives a byte-aligned number of bits. An omitted length is rejected.
    pub fn derive_bits(&self, params: Pbkdf2Parameters<'_>, length_bits: Option<usize>) -> Result<Vec<u8>, Error> {
        self.0.require(KeyUsage::DeriveBits)?;
        self.derive(params, length_bits).map(|mut bytes| std::mem::take(&mut *bytes))
    }

    pub fn derive_key(&self, params: Pbkdf2Parameters<'_>, algorithm: DerivedKeyAlgorithm,
                      extractable: Extractability, usages: &[KeyUsage]) -> Result<CryptoKey, Error> {
        self.0.require(KeyUsage::DeriveKey)?;
        subtle_crypto::derived_key(algorithm, extractable, usages, |length| self.derive(params, length))
    }

    /// PBKDF2 password keys cannot be exported in Web Crypto.
    ///
    /// # Errors
    /// Always returns [`Error::KdfExport`].
    pub fn export_raw(&self) -> Result<Vec<u8>, Error> { Err(Error::KdfExport(KdfAlgorithm::Pbkdf2)) }

    fn derive(&self, params: Pbkdf2Parameters<'_>, length: Option<usize>) -> Result<Zeroizing<Vec<u8>>, Error> {
        let Pbkdf2Parameters { hash, salt, iterations } = params;
        let length = length.ok_or(Error::Pbkdf2LengthMissing)?;
        if !length.is_multiple_of(8) { return Err(Error::Pbkdf2LengthNotByte); }
        if iterations == 0 { return Err(Error::Pbkdf2NoIterations); }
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
        }.map(Zeroizing::new)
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
