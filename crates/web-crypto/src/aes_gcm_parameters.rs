use aes::Aes128;
use aes::cipher::Block;
use ghash::GHash;
use ghash::universal_hash::{KeyInit, UniversalHash};
use subtle::ConstantTimeEq;
use zeroize::Zeroize;

// GHASH does not forward the zeroize feature to its Polyval state.
use polyval as _;

use crate::{Error, aes_modes::Aes};

const COUNTER_MASK: u128 = u32::MAX as u128;

pub(crate) struct Gcm {
    aes: Aes,
    ghash: GHash,
    initial_counter: u128,
}

impl Gcm {
    pub(crate) fn new(key: &[u8], iv: &[u8]) -> Result<Self, Error> {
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

    pub(crate) fn encrypt(self, aad: &[u8], data: &mut [u8]) -> [u8; 16] {
        self.aes.apply_counter(self.first_data_counter(), COUNTER_MASK, data);
        self.tag(aad, data)
    }

    pub(crate) fn decrypt(self, aad: &[u8], data: &mut [u8], tag: &[u8]) -> Result<(), Error> {
        let expected = self.tag(aad, data);
        if !bool::from(expected[..tag.len()].ct_eq(tag)) { return Err(Error::Operation); }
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
