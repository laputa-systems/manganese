use aes::Aes128;
use aes::cipher::Block;
use ghash::GHash;
use graviola::aead::AesGcm;
use ghash::universal_hash::{KeyInit, UniversalHash};
use subtle::ConstantTimeEq;
use zeroize::{Zeroize, Zeroizing};

// GHASH does not forward the zeroize feature to its Polyval state.
use polyval as _;

use crate::aes_block::{Aes, AesError};

const COUNTER_MASK: u128 = u32::MAX as u128;

pub(crate) fn encrypt(
    key: &[u8], iv: &[u8], aad: &[u8], tag_bytes: usize, plaintext: &[u8],
) -> Result<Vec<u8>, AesError> {
    validate_gcm_sizes(iv, aad, tag_bytes, plaintext.len())?;
    let mut result = plaintext.to_vec();
    let tag = if let (Ok(nonce), 16, 16 | 32) = (iv.try_into(), tag_bytes, key.len()) {
        let mut tag = [0; 16];
        AesGcm::new(key).encrypt(nonce, aad, &mut result, &mut tag);
        tag
    } else {
        Gcm::new(key, iv)?.encrypt(aad, &mut result)
    };
    result.extend_from_slice(&tag[..tag_bytes]);
    Ok(result)
}

pub(crate) fn decrypt(
    key: &[u8], iv: &[u8], aad: &[u8], tag_bytes: usize, ciphertext: &[u8],
) -> Result<Zeroizing<Vec<u8>>, AesError> {
    let split = ciphertext.len().checked_sub(tag_bytes).ok_or(AesError::TooShort)?;
    validate_gcm_sizes(iv, aad, tag_bytes, split)?;
    let (ciphertext, tag) = ciphertext.split_at(split);
    let mut result = Zeroizing::new(ciphertext.to_vec());
    if let (Ok(nonce), 16, 16 | 32) = (iv.try_into(), tag_bytes, key.len()) {
        AesGcm::new(key).decrypt(nonce, aad, &mut result, tag).map_err(|_| AesError::Operation)?;
    } else {
        Gcm::new(key, iv)?.decrypt(aad, &mut result, tag)?;
    }
    Ok(result)
}

fn validate_gcm_sizes(iv: &[u8], aad: &[u8], tag_bytes: usize, data_len: usize) -> Result<(), AesError> {
    if !(1..=16).contains(&tag_bytes) || iv.is_empty() || (data_len as u64) > (1u64 << 36) - 32 || (aad.len() as u64) > u64::MAX / 8 || (iv.len() as u64) > u64::MAX / 8 {
        return Err(AesError::Operation);
    }
    Ok(())
}

struct Gcm {
    aes: Aes,
    ghash: GHash,
    initial_counter: u128,
}

impl Gcm {
    fn new(key: &[u8], iv: &[u8]) -> Result<Self, AesError> {
        let aes = Aes::new(key)?;
        let mut hash_key = Block::<Aes128>::default();
        aes.encrypt(&mut hash_key);
        let ghash = GHash::new(&hash_key);
        hash_key[..].zeroize();
        let initial_counter = if let Ok(iv) = <&[u8; 12]>::try_from(iv) {
            let mut block = [0; 16];
            block[..12].copy_from_slice(iv);
            block[15] = 1;
            u128::from_be_bytes(block)
        } else {
            let mut hash = ghash.clone();
            hash.update_padded(iv);
            hash.update(&[length_block(0, iv.len())]);
            u128::from_be_bytes(hash.finalize().into())
        };
        Ok(Self { aes, ghash, initial_counter })
    }

    fn encrypt(self, aad: &[u8], data: &mut [u8]) -> [u8; 16] {
        self.aes.apply_counter(self.first_data_counter(), COUNTER_MASK, data);
        self.tag(aad, data)
    }

    fn decrypt(self, aad: &[u8], data: &mut [u8], tag: &[u8]) -> Result<(), AesError> {
        let expected = self.tag(aad, data);
        if !bool::from(expected[..tag.len()].ct_eq(tag)) { return Err(AesError::Operation); }
        self.aes.apply_counter(self.first_data_counter(), COUNTER_MASK, data);
        Ok(())
    }

    fn first_data_counter(&self) -> u128 {
        (self.initial_counter & !COUNTER_MASK) | (self.initial_counter.wrapping_add(1) & COUNTER_MASK)
    }

    fn tag(&self, aad: &[u8], ciphertext: &[u8]) -> [u8; 16] {
        let mut hash = self.ghash.clone();
        hash.update_padded(aad);
        hash.update_padded(ciphertext);
        hash.update(&[length_block(aad.len(), ciphertext.len())]);
        let mut tag: [u8; 16] = hash.finalize().into();
        let mut mask = Block::<Aes128>::from(self.initial_counter.to_be_bytes());
        self.aes.encrypt(&mut mask);
        for (byte, pad) in tag.iter_mut().zip(mask.iter()) {
            *byte ^= pad;
        }
        mask[..].zeroize();
        tag
    }
}

fn length_block(left: usize, right: usize) -> ghash::Block {
    let mut lengths = ghash::Block::default();
    lengths[..8].copy_from_slice(&(left as u64 * 8).to_be_bytes());
    lengths[8..].copy_from_slice(&(right as u64 * 8).to_be_bytes());
    lengths
}
