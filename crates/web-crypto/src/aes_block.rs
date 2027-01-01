use aes::cipher::{Block, BlockDecrypt, BlockEncrypt, KeyInit};
use aes::{Aes128, Aes192, Aes256};
use subtle::ConstantTimeEq;
use zeroize::{Zeroize, Zeroizing};

pub(crate) enum AesError {
    InvalidKey,
    TooShort,
    WrapLength,
    Operation,
}

const KW_IV: [u8; 8] = [0xa6; 8];

pub(crate) enum Aes {
    Bits128(Aes128),
    Bits192(Aes192),
    Bits256(Aes256),
}

impl Aes {
    pub(crate) fn new(bytes: &[u8]) -> Result<Self, AesError> {
        match bytes.len() {
            16 => Ok(Self::Bits128(Aes128::new_from_slice(bytes).map_err(|_| AesError::InvalidKey)?)),
            24 => Ok(Self::Bits192(Aes192::new_from_slice(bytes).map_err(|_| AesError::InvalidKey)?)),
            32 => Ok(Self::Bits256(Aes256::new_from_slice(bytes).map_err(|_| AesError::InvalidKey)?)),
            _ => Err(AesError::InvalidKey),
        }
    }

    pub(crate) fn encrypt(&self, block: &mut Block<Aes128>) {
        match self {
            Self::Bits128(cipher) => cipher.encrypt_block(block),
            Self::Bits192(cipher) => cipher.encrypt_block(block),
            Self::Bits256(cipher) => cipher.encrypt_block(block),
        }
    }

    fn decrypt(&self, block: &mut Block<Aes128>) {
        match self {
            Self::Bits128(cipher) => cipher.decrypt_block(block),
            Self::Bits192(cipher) => cipher.decrypt_block(block),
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

    /// Wraps a key that the caller has already exported under its extractability policy.
    pub(crate) fn wrap_key(&self, exported_key: &[u8]) -> Result<Vec<u8>, AesError> {
        if exported_key.len() < 16 { return Err(AesError::TooShort); }
        if !exported_key.len().is_multiple_of(8) { return Err(AesError::WrapLength); }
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
                self.encrypt(&mut block);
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
    pub(crate) fn unwrap_key(&self, wrapped_key: &[u8]) -> Result<Zeroizing<Vec<u8>>, AesError> {
        if wrapped_key.len() < 24 { return Err(AesError::TooShort); }
        if !wrapped_key.len().is_multiple_of(8) { return Err(AesError::WrapLength); }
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
                self.decrypt(&mut block);
                integrity.copy_from_slice(&block[..8]);
                chunk.copy_from_slice(&block[8..]);
            }
        }
        block[..].zeroize();
        if !bool::from(integrity.ct_eq(&KW_IV)) { return Err(AesError::Operation); }
        Ok(output)
    }
}

fn xor_counter(block: &mut [u8], counter: u64) {
    for (byte, mask) in block.iter_mut().zip(counter.to_be_bytes()) {
        *byte ^= mask;
    }
}
