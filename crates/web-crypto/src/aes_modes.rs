use aes::cipher::{Block, BlockDecrypt, BlockEncrypt, KeyInit};
use aes::{Aes128, Aes256};
use subtle::ConstantTimeEq;
use zeroize::{Zeroize, Zeroizing};

use crate::{Error, Extractability, JsonWebKey, KeyMaterial, KeyUsage, jwk, ordered_usages, random_key_bytes};

const CTR_USAGES: &[KeyUsage] = &[KeyUsage::Encrypt, KeyUsage::Decrypt, KeyUsage::WrapKey, KeyUsage::UnwrapKey];
const KW_USAGES: &[KeyUsage] = &[KeyUsage::WrapKey, KeyUsage::UnwrapKey];
const KW_IV: [u8; 8] = [0xa6; 8];

pub(crate) enum Aes {
    Bits128(Aes128),
    Bits256(Aes256),
}

impl Aes {
    pub(crate) fn new(bytes: &[u8]) -> Result<Self, Error> {
        match bytes.len() {
            16 => Ok(Self::Bits128(Aes128::new_from_slice(bytes).map_err(|_| Error::Data)?)),
            32 => Ok(Self::Bits256(Aes256::new_from_slice(bytes).map_err(|_| Error::Data)?)),
            _ => Err(Error::Data),
        }
    }

    pub(crate) fn encrypt(&self, block: &mut Block<Aes128>) {
        match self {
            Self::Bits128(cipher) => cipher.encrypt_block(block),
            Self::Bits256(cipher) => cipher.encrypt_block(block),
        }
    }

    fn decrypt(&self, block: &mut Block<Aes128>) {
        match self {
            Self::Bits128(cipher) => cipher.decrypt_block(block),
            Self::Bits256(cipher) => cipher.decrypt_block(block),
        }
    }

    pub(crate) fn apply_counter(&self, mut counter: u128, mask: u128, output: &mut [u8]) {
        let prefix = counter & !mask;
        for chunk in output.chunks_mut(16) {
            let mut stream = Block::<Aes128>::from(counter.to_be_bytes());
            self.encrypt(&mut stream);
            for (byte, pad) in chunk.iter_mut().zip(stream.iter()) {
                *byte ^= pad;
            }
            stream[..].zeroize();
            counter = prefix | (counter.wrapping_add(1) & mask);
        }
    }
}

#[derive(Clone, Copy)]
enum Mode {
    Ctr,
    Kw,
}

impl Mode {
    fn usages(self) -> &'static [KeyUsage] {
        match self {
            Self::Ctr => CTR_USAGES,
            Self::Kw => KW_USAGES,
        }
    }

    fn jwk_algorithm(self, bytes: usize) -> Result<&'static str, Error> {
        match (self, bytes) {
            (Self::Ctr, 16) => Ok("A128CTR"),
            (Self::Ctr, 24) => Ok("A192CTR"),
            (Self::Ctr, 32) => Ok("A256CTR"),
            (Self::Kw, 16) => Ok("A128KW"),
            (Self::Kw, 24) => Ok("A192KW"),
            (Self::Kw, 32) => Ok("A256KW"),
            _ => Err(Error::Data),
        }
    }

    fn generate(self, bits: u16, extractable: Extractability, usages: &[KeyUsage]) -> Result<KeyMaterial, Error> {
        let usages = ordered_usages(usages, self.usages())?;
        if !matches!(bits, 128 | 256) { return Err(Error::Operation); }
        if usages.is_empty() { return Err(Error::Syntax); }
        let bytes = random_key_bytes(u32::from(bits))?;
        Ok(KeyMaterial { bytes, extractable, usages })
    }

    fn import_raw(self, bytes: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<KeyMaterial, Error> {
        let usages = ordered_usages(usages, self.usages())?;
        self.jwk_algorithm(bytes.len())?;
        if bytes.len() == 24 { return Err(Error::Operation); }
        KeyMaterial::new(bytes, extractable, &usages)
    }

    fn import_jwk(self, input: &JsonWebKey, extractable: Extractability, usages: &[KeyUsage]) -> Result<KeyMaterial, Error> {
        let usages = ordered_usages(usages, self.usages())?;
        let bytes = jwk::import(input, extractable, &usages, "enc")?;
        let alg = self.jwk_algorithm(bytes.len())?;
        if input.alg.as_deref().is_some_and(|value| value != alg) { return Err(Error::Data); }
        self.import_raw(&bytes, extractable, &usages)
    }

    fn export_jwk(self, key: &KeyMaterial) -> Result<JsonWebKey, Error> {
        if key.extractable == Extractability::NonExtractable { return Err(Error::InvalidAccess); }
        Ok(jwk::export(&key.bytes, &key.usages, self.jwk_algorithm(key.bytes.len())?))
    }
}

/// An AES-CTR key with Web Crypto usage and extractability restrictions.
pub struct AesCtrKey(KeyMaterial);

impl std::fmt::Debug for AesCtrKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("AesCtrKey([REDACTED])") }
}

impl AesCtrKey {
    pub fn generate(bits: u16, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        Mode::Ctr.generate(bits, extractable, usages).map(Self)
    }

    pub fn import_raw(bytes: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        Mode::Ctr.import_raw(bytes, extractable, usages).map(Self)
    }

    pub fn import_jwk(input: &JsonWebKey, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        Mode::Ctr.import_jwk(input, extractable, usages).map(Self)
    }

    pub fn export_raw(&self) -> Result<Vec<u8>, Error> { self.0.export() }
    pub fn export_jwk(&self) -> Result<JsonWebKey, Error> { Mode::Ctr.export_jwk(&self.0) }
    pub fn length_bits(&self) -> usize { self.0.bytes.len() * 8 }
    pub fn usages(&self) -> &[KeyUsage] { &self.0.usages }

    /// The caller must prevent counter reuse with this key.
    pub fn encrypt(&self, counter: &[u8], length: u8, plaintext: &[u8]) -> Result<Vec<u8>, Error> {
        self.0.require(KeyUsage::Encrypt)?;
        self.apply(counter, length, plaintext)
    }

    pub fn decrypt(&self, counter: &[u8], length: u8, ciphertext: &[u8]) -> Result<Vec<u8>, Error> {
        self.0.require(KeyUsage::Decrypt)?;
        self.apply(counter, length, ciphertext)
    }

    /// Wraps a key that the caller has already exported under its extractability policy.
    pub fn wrap_key(&self, counter: &[u8], length: u8, exported_key: &[u8]) -> Result<Vec<u8>, Error> {
        self.0.require(KeyUsage::WrapKey)?;
        self.apply(counter, length, exported_key)
    }

    /// Returns the decoded bytes for import by the caller.
    pub fn unwrap_key(&self, counter: &[u8], length: u8, wrapped_key: &[u8]) -> Result<Zeroizing<Vec<u8>>, Error> {
        self.0.require(KeyUsage::UnwrapKey)?;
        self.apply(counter, length, wrapped_key).map(Zeroizing::new)
    }

    fn apply(&self, counter: &[u8], length: u8, input: &[u8]) -> Result<Vec<u8>, Error> {
        let counter = u128::from_be_bytes(counter.try_into().map_err(|_| Error::Operation)?);
        if !(1..=128).contains(&length) { return Err(Error::Operation); }
        let mask = u128::MAX >> (128 - length);
        if input.len().div_ceil(16) as u128 > mask.saturating_add(1) { return Err(Error::Data); }
        let aes = Aes::new(&self.0.bytes)?;
        let mut output = input.to_vec();
        aes.apply_counter(counter, mask, &mut output);
        Ok(output)
    }
}

/// An RFC 3394 AES key-encryption key.
pub struct AesKwKey(KeyMaterial);

impl std::fmt::Debug for AesKwKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("AesKwKey([REDACTED])") }
}

impl AesKwKey {
    pub fn generate(bits: u16, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        Mode::Kw.generate(bits, extractable, usages).map(Self)
    }

    pub fn import_raw(bytes: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        Mode::Kw.import_raw(bytes, extractable, usages).map(Self)
    }

    pub fn import_jwk(input: &JsonWebKey, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        Mode::Kw.import_jwk(input, extractable, usages).map(Self)
    }

    pub fn export_raw(&self) -> Result<Vec<u8>, Error> { self.0.export() }
    pub fn export_jwk(&self) -> Result<JsonWebKey, Error> { Mode::Kw.export_jwk(&self.0) }
    pub fn length_bits(&self) -> usize { self.0.bytes.len() * 8 }
    pub fn usages(&self) -> &[KeyUsage] { &self.0.usages }

    /// Wraps a key that the caller has already exported under its extractability policy.
    pub fn wrap_key(&self, exported_key: &[u8]) -> Result<Vec<u8>, Error> {
        self.0.require(KeyUsage::WrapKey)?;
        if !exported_key.len().is_multiple_of(8) { return Err(Error::Data); }
        if exported_key.len() < 16 { return Err(Error::Operation); }
        let aes = Aes::new(&self.0.bytes)?;
        let mut wrapped = Vec::with_capacity(exported_key.len() + 8);
        wrapped.extend_from_slice(&KW_IV);
        wrapped.extend_from_slice(exported_key);
        let (integrity, data) = wrapped.split_at_mut(8);
        let blocks = data.len() / 8;
        let mut block = Block::<Aes128>::default();
        for round in 0..6 {
            for (index, chunk) in data.chunks_exact_mut(8).enumerate() {
                block[..8].copy_from_slice(integrity);
                block[8..].copy_from_slice(chunk);
                aes.encrypt(&mut block);
                let counter = (round * blocks + index + 1) as u64;
                xor_counter(&mut block[..8], counter);
                integrity.copy_from_slice(&block[..8]);
                chunk.copy_from_slice(&block[8..]);
            }
        }
        block[..].zeroize();
        Ok(wrapped)
    }

    /// Authenticates and unwraps the bytes for import by the caller.
    pub fn unwrap_key(&self, wrapped_key: &[u8]) -> Result<Zeroizing<Vec<u8>>, Error> {
        self.0.require(KeyUsage::UnwrapKey)?;
        if wrapped_key.len() < 24 || !wrapped_key.len().is_multiple_of(8) { return Err(Error::Operation); }
        let aes = Aes::new(&self.0.bytes)?;
        let mut integrity = Zeroizing::new([0u8; 8]);
        integrity.copy_from_slice(&wrapped_key[..8]);
        let mut output = Zeroizing::new(wrapped_key[8..].to_vec());
        let blocks = output.len() / 8;
        let mut block = Block::<Aes128>::default();
        for round in (0..6).rev() {
            for (index, chunk) in output.chunks_exact_mut(8).enumerate().rev() {
                block[..8].copy_from_slice(&*integrity);
                block[8..].copy_from_slice(chunk);
                let counter = (round * blocks + index + 1) as u64;
                xor_counter(&mut block[..8], counter);
                aes.decrypt(&mut block);
                integrity.copy_from_slice(&block[..8]);
                chunk.copy_from_slice(&block[8..]);
            }
        }
        block[..].zeroize();
        if !bool::from(integrity.ct_eq(&KW_IV)) { return Err(Error::Operation); }
        Ok(output)
    }
}

fn xor_counter(block: &mut [u8], counter: u64) {
    for (byte, mask) in block.iter_mut().zip(counter.to_be_bytes()) {
        *byte ^= mask;
    }
}
