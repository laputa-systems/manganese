//! The MLKEM768-X25519 hybrid KEM (X-Wing) of
//! `draft-irtf-cfrg-concrete-hybrid-kems`, composed from Graviola's primitives.

use graviola::hashing::sha3::{Sha3_256Context, Shake256};
use graviola::key_agreement::{mlkem768, x25519};
use zeroize::Zeroizing;

use crate::Error;
use crate::kem::{ML_KEM_MESSAGE_LENGTH, SHARED_KEY_LENGTH, SharedSecret, ml_kem_768_encapsulate, ml_kem_768_key};

pub(crate) const SEED_LENGTH: usize = 32;
pub(crate) const PUBLIC_KEY_LENGTH: usize = ML_KEM_PUBLIC_KEY_LENGTH + X25519_LENGTH;
pub(crate) const CIPHERTEXT_LENGTH: usize = ML_KEM_CIPHERTEXT_LENGTH + X25519_LENGTH;

const ML_KEM_PUBLIC_KEY_LENGTH: usize = 1184;
const ML_KEM_CIPHERTEXT_LENGTH: usize = 1088;
const X25519_LENGTH: usize = 32;
const LABEL: &[u8; 6] = br"\.//^\";

/// The ML-KEM message followed by the X25519 ephemeral private key.
type Randomness = [u8; ML_KEM_MESSAGE_LENGTH + X25519_LENGTH];

struct PrivateKey {
    ml_kem: mlkem768::DecapKey,
    x25519: x25519::StaticPrivateKey,
}

impl PrivateKey {
    fn expand(seed: &[u8]) -> Result<Self, Error> {
        if seed.len() != SEED_LENGTH { return Err(Error::Data); }
        let mut expanded = Zeroizing::new([0; 96]);
        Shake256::new(&[seed]).read(&mut *expanded);
        let (ml_kem_seed, x25519_key) = expanded.split_at(64);
        Ok(Self { ml_kem: ml_kem_768_key(ml_kem_seed)?, x25519: x25519_key_from(x25519_key)? })
    }
}

fn x25519_key_from(bytes: &[u8]) -> Result<x25519::StaticPrivateKey, Error> {
    x25519::StaticPrivateKey::try_from_slice(bytes).map_err(|_| Error::Operation)
}

/// Fails on a peer key that gives the all-zero shared secret.
fn agree(private: &x25519::StaticPrivateKey, peer: &[u8]) -> Result<Zeroizing<[u8; X25519_LENGTH]>, Error> {
    let peer = x25519::PublicKey::from_array(peer.try_into().map_err(|_| Error::Data)?);
    private.diffie_hellman(&peer).map(|secret| Zeroizing::new(secret.0)).map_err(|_| Error::Operation)
}

fn combine(ml_kem: &[u8], x25519: &[u8], ciphertext: &[u8], public_key: &[u8]) -> Zeroizing<[u8; SHARED_KEY_LENGTH]> {
    let mut hash = Sha3_256Context::new();
    for part in [ml_kem, x25519, ciphertext, public_key, LABEL] {
        hash.update(part);
    }
    Zeroizing::new(hash.finish())
}

pub(crate) fn public_key(seed: &[u8]) -> Result<Vec<u8>, Error> {
    let key = PrivateKey::expand(seed)?;
    let mut public = key.ml_kem.encapsulation_key().as_bytes().to_vec();
    public.extend_from_slice(&key.x25519.public_key().as_bytes());
    Ok(public)
}

pub(crate) fn encapsulate(public_key: &[u8], randomness: &Randomness) -> Result<SharedSecret, Error> {
    if public_key.len() != PUBLIC_KEY_LENGTH { return Err(Error::Data); }
    let (ml_kem_public, x25519_public) = public_key.split_at(ML_KEM_PUBLIC_KEY_LENGTH);
    let (message, ephemeral) = randomness.split_at(ML_KEM_MESSAGE_LENGTH);
    let ml_kem = ml_kem_768_encapsulate(ml_kem_public, message.try_into().map_err(|_| Error::Operation)?)?;
    let ephemeral = x25519_key_from(ephemeral)?;
    let ephemeral_public = ephemeral.public_key().as_bytes();
    let x25519 = agree(&ephemeral, x25519_public)?;
    let shared_key = combine(&*ml_kem.shared_key, &*x25519, &ephemeral_public, x25519_public);
    let mut ciphertext = ml_kem.ciphertext;
    ciphertext.extend_from_slice(&ephemeral_public);
    Ok(SharedSecret { shared_key, ciphertext })
}

pub(crate) fn decapsulate(seed: &[u8], ciphertext: &[u8]) -> Result<Zeroizing<[u8; SHARED_KEY_LENGTH]>, Error> {
    if ciphertext.len() != CIPHERTEXT_LENGTH { return Err(Error::Data); }
    let key = PrivateKey::expand(seed)?;
    let (ml_kem_ciphertext, x25519_ciphertext) = ciphertext.split_at(ML_KEM_CIPHERTEXT_LENGTH);
    let ml_kem_ciphertext: [u8; ML_KEM_CIPHERTEXT_LENGTH] = ml_kem_ciphertext.try_into().map_err(|_| Error::Data)?;
    let x25519 = agree(&key.x25519, x25519_ciphertext)?;
    let ml_kem = key.ml_kem.decaps(&mlkem768::Ciphertext::from(ml_kem_ciphertext));
    Ok(combine(ml_kem.as_ref(), &*x25519, x25519_ciphertext, &key.x25519.public_key().as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::known_answers::{bytes, vectors};

    #[test]
    fn draft_test_vectors() {
        for case in vectors()["mlkem768_x25519"].as_array().unwrap() {
            let seed = bytes(&case["seed"]);
            let public = bytes(&case["pk"]);
            assert_eq!(public_key(&seed).unwrap(), public);
            let secret = encapsulate(&public, &bytes(&case["eseed"]).try_into().unwrap()).unwrap();
            assert_eq!(secret.ciphertext, bytes(&case["ct"]));
            assert_eq!(*secret.shared_key, *bytes(&case["ss"]));
            assert_eq!(*decapsulate(&seed, &secret.ciphertext).unwrap(), *bytes(&case["ss"]));
        }
    }
}
