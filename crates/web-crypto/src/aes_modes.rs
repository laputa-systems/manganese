use aes::cipher::{Block, BlockDecrypt, BlockEncrypt, KeyInit};
use aes::{Aes128, Aes256};
use graviola::aead::AesGcm;
use graviola::hazmat::AesCbc;
use subtle::ConstantTimeEq;
use zeroize::{Zeroize, Zeroizing};

use crate::aes_gcm_parameters;
use crate::jwk::{Expected, JwkKeyType};
use crate::key::{KeyMaterial, permitted_usages, require_some_usage};
use crate::{Error, Extractability, JsonWebKey, KeyUsage, random_key_bytes};

const CIPHER_USAGES: &[KeyUsage] = &[KeyUsage::Encrypt, KeyUsage::Decrypt, KeyUsage::WrapKey, KeyUsage::UnwrapKey];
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
    Cbc,
    Ctr,
    Gcm,
    Kw,
}

impl Mode {
    fn usages(self) -> &'static [KeyUsage] {
        match self {
            Self::Cbc | Self::Ctr | Self::Gcm => CIPHER_USAGES,
            Self::Kw => KW_USAGES,
        }
    }

    fn jwk_algorithm(self, bytes: usize) -> Option<&'static str> {
        let names = match self {
            Self::Cbc => ["A128CBC", "A192CBC", "A256CBC"],
            Self::Ctr => ["A128CTR", "A192CTR", "A256CTR"],
            Self::Gcm => ["A128GCM", "A192GCM", "A256GCM"],
            Self::Kw => ["A128KW", "A192KW", "A256KW"],
        };
        match bytes {
            16 => Some(names[0]),
            24 => Some(names[1]),
            32 => Some(names[2]),
            _ => None,
        }
    }

    fn generate(self, bits: u16, extractable: Extractability, usages: &[KeyUsage]) -> Result<KeyMaterial, Error> {
        let usages = permitted_usages(usages, self.usages())?;
        check_key_bits(bits)?;
        let bytes = random_key_bytes(u32::from(bits))?;
        require_some_usage(&usages)?;
        Ok(KeyMaterial { bytes, extractable, usages })
    }

    fn import_raw(self, bytes: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<KeyMaterial, Error> {
        let usages = permitted_usages(usages, self.usages())?;
        match bytes.len() {
            16 | 32 => KeyMaterial::new(bytes, extractable, usages),
            24 => Err(Error::Aes192Unsupported),
            _ => Err(Error::AesImportKeyLength),
        }
    }

    fn import_jwk(self, input: &JsonWebKey, extractable: Extractability, usages: &[KeyUsage]) -> Result<KeyMaterial, Error> {
        let usages = permitted_usages(usages, self.usages())?;
        input.check_policy(Expected { kty: JwkKeyType::Oct, extractable, usages: &usages })?;
        let bytes = input.bytes("k")?;
        if let Some(alg) = input.optional_string("alg")?
            && self.jwk_algorithm(bytes.len()) != Some(alg)
        {
            let other_length = [16, 24, 32].into_iter().any(|length| self.jwk_algorithm(length) == Some(alg));
            return Err(if other_length { Error::JwkIncorrectKeyLength } else { Error::JwkAlgorithmInconsistent });
        }
        self.import_raw(&bytes, extractable, &usages)
    }

    fn export_jwk(self, key: &KeyMaterial) -> Result<JsonWebKey, Error> {
        let bytes = Zeroizing::new(key.export()?);
        let mut jwk = JsonWebKey::exported(JwkKeyType::Oct, &key.usages);
        jwk.set_bytes("k", &bytes);
        jwk.set_string("alg", self.jwk_algorithm(bytes.len()).expect("an AES key has an AES length"));
        Ok(jwk)
    }
}

macro_rules! aes_key {
    ($(#[$doc:meta])* $name:ident, $mode:expr) => {
        $(#[$doc])*
        pub struct $name(KeyMaterial);

        impl std::fmt::Debug for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(concat!(stringify!($name), "([REDACTED])"))
            }
        }

        impl $name {
            /// Generates a 128- or 256-bit key using the system RNG.
            pub fn generate(length_bits: u16, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
                $mode.generate(length_bits, extractable, usages).map(Self)
            }

            pub fn import_raw(bytes: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
                $mode.import_raw(bytes, extractable, usages).map(Self)
            }

            pub fn import_jwk(input: &JsonWebKey, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
                $mode.import_jwk(input, extractable, usages).map(Self)
            }

            pub fn export_raw(&self) -> Result<Vec<u8>, Error> { self.0.export() }
            pub fn export_jwk(&self) -> Result<JsonWebKey, Error> { $mode.export_jwk(&self.0) }
            pub fn length_bits(&self) -> usize { self.0.bytes.len() * 8 }
            pub fn usages(&self) -> &[KeyUsage] { &self.0.usages }
            pub fn extractability(&self) -> Extractability { self.0.extractable }
        }
    };
}

aes_key!(
    /// An AES-CBC key with Web Crypto usage and extractability restrictions.
    AesCbcKey, Mode::Cbc
);
aes_key!(
    /// An AES-CTR key with Web Crypto usage and extractability restrictions.
    AesCtrKey, Mode::Ctr
);
aes_key!(
    /// An AES-GCM key with Web Crypto usage and extractability restrictions.
    AesGcmKey, Mode::Gcm
);
aes_key!(
    /// An RFC 3394 AES key-encryption key.
    AesKwKey, Mode::Kw
);

impl AesCbcKey {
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
        let iv = cbc_iv(iv)?;
        let padding = 16 - plaintext.len() % 16;
        let size = plaintext.len().checked_add(padding).ok_or(Error::Operation)?;
        let mut result = Vec::new();
        result.try_reserve_exact(size).map_err(|_| Error::Operation)?;
        result.extend_from_slice(plaintext);
        result.resize(size, padding as u8);
        AesCbc::new(&self.0.bytes).map_err(|_| Error::Operation)?.encrypt(&iv, &mut result).map_err(|_| Error::Operation)?;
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
        let iv = cbc_iv(iv)?;
        if ciphertext.is_empty() || ciphertext.len() % 16 != 0 { return Err(Error::Operation); }
        let mut result = Zeroizing::new(ciphertext.to_vec());
        AesCbc::new(&self.0.bytes).map_err(|_| Error::Operation)?.decrypt(&iv, &mut result).map_err(|_| Error::Operation)?;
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

impl AesGcmKey {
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
        let split = ciphertext.len().checked_sub(tag_bytes).ok_or(Error::DataTooSmall)?;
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

pub(crate) fn check_key_bits(bits: u16) -> Result<(), Error> {
    match bits {
        128 | 256 => Ok(()),
        192 => Err(Error::Aes192Unsupported),
        _ => Err(Error::AesKeyLength),
    }
}

pub(crate) fn cbc_iv(iv: &[u8]) -> Result<[u8; 16], Error> {
    iv.try_into().map_err(|_| Error::AesCbcIvLength)
}

/// The initial counter block and the mask of the bits that count.
pub(crate) fn counter_block(counter: &[u8], length: u8) -> Result<(u128, u128), Error> {
    let counter = u128::from_be_bytes(counter.try_into().map_err(|_| Error::AesCtrCounterLength)?);
    if !(1..=128).contains(&length) { return Err(Error::AesCtrCounterBits); }
    Ok((counter, u128::MAX >> (128 - length)))
}

pub(crate) fn gcm_tag_bytes(tag_bits: u16) -> Result<usize, Error> {
    if !matches!(tag_bits, 32 | 64 | 96 | 104 | 112 | 120 | 128) { return Err(Error::AesGcmTagLength); }
    Ok(usize::from(tag_bits / 8))
}

fn validate_gcm_sizes(iv: &[u8], aad: &[u8], data_len: usize) -> Result<(), Error> {
    if iv.is_empty() || (data_len as u64) > (1u64 << 36) - 32 || (aad.len() as u64) > u64::MAX / 8 || (iv.len() as u64) > u64::MAX / 8 {
        return Err(Error::Operation);
    }
    Ok(())
}

impl AesCtrKey {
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
        let (counter, mask) = counter_block(counter, length)?;
        if input.len().div_ceil(16) as u128 > mask.saturating_add(1) { return Err(Error::AesCtrInputTooLong); }
        let aes = Aes::new(&self.0.bytes)?;
        let mut output = input.to_vec();
        aes.apply_counter(counter, mask, &mut output);
        Ok(output)
    }
}

impl AesKwKey {
    /// Wraps a key that the caller has already exported under its extractability policy.
    pub fn wrap_key(&self, exported_key: &[u8]) -> Result<Vec<u8>, Error> {
        self.0.require(KeyUsage::WrapKey)?;
        if exported_key.len() < 16 { return Err(Error::DataTooSmall); }
        if !exported_key.len().is_multiple_of(8) { return Err(Error::AesKwDataLength); }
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
        if wrapped_key.len() < 24 { return Err(Error::DataTooSmall); }
        if !wrapped_key.len().is_multiple_of(8) { return Err(Error::AesKwDataLength); }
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
