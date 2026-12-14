use graviola::aead::ChaCha20Poly1305;
use zeroize::Zeroizing;

use crate::jwk::{Expected, JwkKeyType};
use crate::key::{KeyMaterial, permitted_usages, require_some_usage};
use crate::{Error, Extractability, JsonWebKey, KeyUsage, random_key_bytes};

const USAGES: &[KeyUsage] = &[KeyUsage::Encrypt, KeyUsage::Decrypt, KeyUsage::WrapKey, KeyUsage::UnwrapKey];
const JWK_ALGORITHM: &str = "C20P";
const TAG_BYTES: usize = 16;

/// A ChaCha20-Poly1305 key.
pub struct ChaCha20Poly1305Key(KeyMaterial);

impl std::fmt::Debug for ChaCha20Poly1305Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("ChaCha20Poly1305Key([REDACTED])") }
}

pub(crate) fn nonce(iv: &[u8], tag_bits: u16) -> Result<&[u8; 12], Error> {
    let nonce = iv.try_into().map_err(|_| Error::ChaCha20IvLength)?;
    if tag_bits != 128 { return Err(Error::ChaCha20TagLength); }
    Ok(nonce)
}

impl ChaCha20Poly1305Key {
    pub fn generate(extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = permitted_usages(usages, USAGES)?;
        let bytes = random_key_bytes(256)?;
        require_some_usage(&usages)?;
        Ok(Self(KeyMaterial { bytes, extractable, usages }))
    }

    pub fn import_raw(bytes: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = permitted_usages(usages, USAGES)?;
        if bytes.len() != 32 { return Err(Error::ChaCha20KeyLength); }
        KeyMaterial::new(bytes, extractable, usages).map(Self)
    }

    pub fn import_jwk(input: &JsonWebKey, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = permitted_usages(usages, USAGES)?;
        input.check_policy(Expected { kty: JwkKeyType::Oct, extractable, usages: &usages })?;
        let bytes = input.bytes("k")?;
        input.check_algorithm(&[JWK_ALGORITHM])?;
        Self::import_raw(&bytes, extractable, &usages)
    }

    pub fn export_raw(&self) -> Result<Vec<u8>, Error> { self.0.export() }

    pub fn export_jwk(&self) -> Result<JsonWebKey, Error> {
        let bytes = Zeroizing::new(self.0.export()?);
        let mut jwk = JsonWebKey::exported(JwkKeyType::Oct, &self.0.usages);
        jwk.set_bytes("k", &bytes);
        jwk.set_string("alg", JWK_ALGORITHM);
        Ok(jwk)
    }

    pub fn usages(&self) -> &[KeyUsage] { &self.0.usages }
    pub fn extractability(&self) -> Extractability { self.0.extractable }

    /// The caller must not reuse an IV with this key.
    pub fn encrypt(&self, iv: &[u8], aad: &[u8], tag_bits: u16, plaintext: &[u8]) -> Result<Vec<u8>, Error> {
        self.0.require(KeyUsage::Encrypt)?;
        self.seal(iv, aad, tag_bits, plaintext)
    }

    /// Wraps key bytes already exported under their extractability policy.
    pub fn wrap_key(&self, iv: &[u8], aad: &[u8], tag_bits: u16, exported_key: &[u8]) -> Result<Vec<u8>, Error> {
        self.0.require(KeyUsage::WrapKey)?;
        self.seal(iv, aad, tag_bits, exported_key)
    }

    pub fn decrypt(&self, iv: &[u8], aad: &[u8], tag_bits: u16, ciphertext: &[u8]) -> Result<Vec<u8>, Error> {
        self.0.require(KeyUsage::Decrypt)?;
        self.open(iv, aad, tag_bits, ciphertext).map(|mut plain| std::mem::take(&mut *plain))
    }

    pub fn unwrap_key(&self, iv: &[u8], aad: &[u8], tag_bits: u16, wrapped_key: &[u8]) -> Result<Zeroizing<Vec<u8>>, Error> {
        self.0.require(KeyUsage::UnwrapKey)?;
        self.open(iv, aad, tag_bits, wrapped_key)
    }

    fn cipher<'iv>(&self, iv: &'iv [u8], tag_bits: u16) -> Result<(ChaCha20Poly1305, &'iv [u8; 12]), Error> {
        let nonce = nonce(iv, tag_bits)?;
        let key = self.0.bytes.as_slice().try_into().expect("a ChaCha20-Poly1305 key has 32 bytes");
        Ok((ChaCha20Poly1305::new(key), nonce))
    }

    fn seal(&self, iv: &[u8], aad: &[u8], tag_bits: u16, plaintext: &[u8]) -> Result<Vec<u8>, Error> {
        let (cipher, nonce) = self.cipher(iv, tag_bits)?;
        let mut result = plaintext.to_vec();
        let mut tag = [0; TAG_BYTES];
        cipher.encrypt(nonce, aad, &mut result, &mut tag);
        result.extend_from_slice(&tag);
        Ok(result)
    }

    fn open(&self, iv: &[u8], aad: &[u8], tag_bits: u16, ciphertext: &[u8]) -> Result<Zeroizing<Vec<u8>>, Error> {
        let (cipher, nonce) = self.cipher(iv, tag_bits)?;
        let split = ciphertext.len().checked_sub(TAG_BYTES).ok_or(Error::DataTooSmall)?;
        let (ciphertext, tag) = ciphertext.split_at(split);
        let mut result = Zeroizing::new(ciphertext.to_vec());
        cipher.decrypt(nonce, aad, &mut result, tag).map_err(|_| Error::Operation)?;
        Ok(result)
    }
}
