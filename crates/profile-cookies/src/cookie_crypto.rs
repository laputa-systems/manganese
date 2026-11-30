use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit};
use aes::{Aes128, Block};
use sha2::{Digest, Sha256};

const BLOCK: usize = 16;
const FIXED_IV: [u8; BLOCK] = [b' '; BLOCK];

const POSIX_TAG: &[u8] = b"v10";
const POSIX_KEY: [u8; 16] = [0xfd, 0x62, 0x1f, 0xe5, 0xa2, 0xb4, 0x02, 0x53, 0x9d, 0xfa, 0x14, 0x7c, 0xa9, 0x27, 0x27, 0x78];
const EMPTY_PASSWORD_KEY: [u8; 16] = [0xd0, 0xd0, 0xec, 0x9c, 0x7d, 0x77, 0xd4, 0x3a, 0xc5, 0x41, 0x87, 0xfa, 0x48, 0x18, 0xd1, 0x7f];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CookieCrypto {
    tag: &'static [u8],
    key: [u8; 16],
    fallback: Option<[u8; 16]>,
}

impl CookieCrypto {
    pub const fn posix() -> Self {
        Self { tag: POSIX_TAG, key: POSIX_KEY, fallback: Some(EMPTY_PASSWORD_KEY) }
    }

    pub fn encrypt(&self, plaintext: &[u8]) -> Vec<u8> {
        if plaintext.is_empty() {
            return Vec::new();
        }
        let mut output = self.tag.to_vec();
        output.extend(cbc_encrypt(&self.key, plaintext));
        output
    }

    pub fn decrypt(&self, data: &[u8]) -> Option<Vec<u8>> {
        if data.is_empty() {
            return Some(Vec::new());
        }
        let ciphertext = data.strip_prefix(self.tag)?;
        cbc_decrypt(&self.key, ciphertext).or_else(|| self.fallback.and_then(|key| cbc_decrypt(&key, ciphertext)))
    }
}

pub fn domain_hash(domain: &[u8]) -> [u8; 32] {
    Sha256::digest(domain).into()
}

fn cipher(key: &[u8; 16]) -> Aes128 {
    Aes128::new(&(*key).into())
}

fn cbc_encrypt(key: &[u8; 16], plaintext: &[u8]) -> Vec<u8> {
    let cipher = cipher(key);
    let padding = BLOCK - plaintext.len() % BLOCK;
    let mut padded = plaintext.to_vec();
    padded.resize(plaintext.len() + padding, padding as u8);
    let mut previous = FIXED_IV;
    let mut output = Vec::with_capacity(padded.len());
    let (blocks, _) = padded.as_chunks::<BLOCK>();
    for chunk in blocks {
        let mut input = [0u8; BLOCK];
        for ((byte, plain), chained) in input.iter_mut().zip(chunk).zip(previous) {
            *byte = plain ^ chained;
        }
        let mut block = Block::from(input);
        cipher.encrypt_block(&mut block);
        previous = block.into();
        output.extend_from_slice(&previous);
    }
    output
}

fn cbc_decrypt(key: &[u8; 16], ciphertext: &[u8]) -> Option<Vec<u8>> {
    if ciphertext.is_empty() || !ciphertext.len().is_multiple_of(BLOCK) {
        return None;
    }
    let cipher = cipher(key);
    let mut plaintext = Vec::with_capacity(ciphertext.len());
    let mut previous = FIXED_IV;
    let (blocks, _) = ciphertext.as_chunks::<BLOCK>();
    for chunk in blocks {
        let current = *chunk;
        let mut block = Block::from(current);
        cipher.decrypt_block(&mut block);
        let decrypted: [u8; BLOCK] = block.into();
        plaintext.extend(decrypted.iter().zip(previous).map(|(byte, chained)| byte ^ chained));
        previous = current;
    }
    let padding = usize::from(*plaintext.last()?);
    if padding == 0 || padding > BLOCK || plaintext[plaintext.len() - padding..].iter().any(|byte| usize::from(*byte) != padding) {
        return None;
    }
    plaintext.truncate(plaintext.len() - padding);
    Some(plaintext)
}
