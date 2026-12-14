use graviola::key_agreement::mlkem768;
use ml_kem::kem::{Decapsulate, KeyExport};
use ml_kem::{DecapsulationKey, EncapsulationKey, MlKem1024};
use zeroize::Zeroizing;

use crate::{Error, mlkem768_x25519};

pub(crate) const SHARED_KEY_LENGTH: usize = 32;

/// Randomness that determines one ML-KEM encapsulation.
pub(crate) const ML_KEM_MESSAGE_LENGTH: usize = 32;

/// Web Crypto key-encapsulation algorithms.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KemAlgorithm {
    MlKem768,
    MlKem1024,
    MlKem768X25519,
}

pub(crate) struct SharedSecret {
    pub(crate) shared_key: Zeroizing<[u8; SHARED_KEY_LENGTH]>,
    pub(crate) ciphertext: Vec<u8>,
}

impl KemAlgorithm {
    pub fn name(self) -> &'static str {
        match self {
            Self::MlKem768 => "ML-KEM-768",
            Self::MlKem1024 => "ML-KEM-1024",
            Self::MlKem768X25519 => "MLKEM768-X25519",
        }
    }

    pub(crate) fn seed_length(self) -> usize {
        match self {
            Self::MlKem768 | Self::MlKem1024 => 64,
            Self::MlKem768X25519 => mlkem768_x25519::SEED_LENGTH,
        }
    }

    fn ciphertext_length(self) -> usize {
        match self {
            Self::MlKem768 => 1088,
            Self::MlKem1024 => 1568,
            Self::MlKem768X25519 => mlkem768_x25519::CIPHERTEXT_LENGTH,
        }
    }

    pub(crate) fn public_key(self, seed: &[u8]) -> Result<Vec<u8>, Error> {
        match self {
            Self::MlKem768 => Ok(ml_kem_768_key(seed)?.encapsulation_key().as_bytes().to_vec()),
            Self::MlKem1024 => Ok(ml_kem_1024_key(seed)?.encapsulation_key().to_bytes().to_vec()),
            Self::MlKem768X25519 => mlkem768_x25519::public_key(seed),
        }
    }

    /// Chromium checks an ML-KEM public key's coefficients when it imports the key,
    /// and only the length of a hybrid public key until the key is used.
    pub(crate) fn accepts_public_key(self, public_key: &[u8]) -> bool {
        match self {
            Self::MlKem768 => ml_kem_768_public_key(public_key).is_some(),
            Self::MlKem1024 => ml_kem_1024_public_key(public_key).is_some(),
            Self::MlKem768X25519 => public_key.len() == mlkem768_x25519::PUBLIC_KEY_LENGTH,
        }
    }

    pub(crate) fn encapsulate(self, public_key: &[u8]) -> Result<SharedSecret, Error> {
        match self {
            Self::MlKem768 => ml_kem_768_encapsulate(public_key, &*random()?),
            Self::MlKem1024 => ml_kem_1024_encapsulate(public_key, &*random()?),
            Self::MlKem768X25519 => mlkem768_x25519::encapsulate(public_key, &*random()?),
        }
    }

    pub(crate) fn decapsulate(self, seed: &[u8], ciphertext: &[u8]) -> Result<Zeroizing<[u8; SHARED_KEY_LENGTH]>, Error> {
        if ciphertext.len() != self.ciphertext_length() { return Err(Error::Data); }
        match self {
            Self::MlKem768 => {
                let ciphertext: [u8; 1088] = ciphertext.try_into().map_err(|_| Error::Data)?;
                Ok(Zeroizing::new(*ml_kem_768_key(seed)?.decaps(&mlkem768::Ciphertext::from(ciphertext)).as_ref()))
            }
            Self::MlKem1024 => {
                let ciphertext = ciphertext.try_into().map_err(|_| Error::Data)?;
                Ok(Zeroizing::new(ml_kem_1024_key(seed)?.decapsulate(&ciphertext).into()))
            }
            Self::MlKem768X25519 => mlkem768_x25519::decapsulate(seed, ciphertext),
        }
    }
}

pub(crate) fn random<const LENGTH: usize>() -> Result<Zeroizing<[u8; LENGTH]>, Error> {
    let mut bytes = Zeroizing::new([0; LENGTH]);
    graviola::random::fill(&mut *bytes).map_err(|_| Error::Operation)?;
    Ok(bytes)
}

pub(crate) fn ml_kem_768_key(seed: &[u8]) -> Result<mlkem768::DecapKey, Error> {
    Ok(mlkem768::DecapKey::keygen_internal(seed.try_into().map_err(|_| Error::Data)?))
}

fn ml_kem_768_public_key(public_key: &[u8]) -> Option<mlkem768::EncapKey> {
    mlkem768::EncapKey::from_bytes(public_key.try_into().ok()?).ok()
}

pub(crate) fn ml_kem_768_encapsulate(public_key: &[u8], message: &[u8; ML_KEM_MESSAGE_LENGTH]) -> Result<SharedSecret, Error> {
    let key = ml_kem_768_public_key(public_key).ok_or(Error::Operation)?;
    let (shared, ciphertext) = key.encaps_internal(mlkem768::Message(*message));
    Ok(SharedSecret { shared_key: Zeroizing::new(*shared.as_ref()), ciphertext: ciphertext.as_ref().to_vec() })
}

fn ml_kem_1024_key(seed: &[u8]) -> Result<DecapsulationKey<MlKem1024>, Error> {
    Ok(DecapsulationKey::from_seed(seed.try_into().map_err(|_| Error::Data)?))
}

fn ml_kem_1024_public_key(public_key: &[u8]) -> Option<EncapsulationKey<MlKem1024>> {
    EncapsulationKey::new(&public_key.try_into().ok()?).ok()
}

fn ml_kem_1024_encapsulate(public_key: &[u8], message: &[u8; ML_KEM_MESSAGE_LENGTH]) -> Result<SharedSecret, Error> {
    let key = ml_kem_1024_public_key(public_key).ok_or(Error::Operation)?;
    let (ciphertext, shared) = key.encapsulate_deterministic(&(*message).into());
    Ok(SharedSecret { shared_key: Zeroizing::new(shared.into()), ciphertext: ciphertext.to_vec() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::known_answers::{bytes, vectors};

    #[test]
    fn derandomized_encapsulation_matches_nist_acvp() {
        for set in vectors()["ml_kem"].as_array().unwrap() {
            let case = &set["encapsulation"];
            let message = bytes(&case["m"]).try_into().unwrap();
            let encapsulate = match set["set"].as_str().unwrap() {
                "ML-KEM-768" => ml_kem_768_encapsulate,
                "ML-KEM-1024" => ml_kem_1024_encapsulate,
                other => panic!("unexpected parameter set {other}"),
            };
            let secret = encapsulate(&bytes(&case["ek"]), &message).unwrap();
            assert_eq!(secret.ciphertext, bytes(&case["c"]), "{}", set["set"]);
            assert_eq!(*secret.shared_key, *bytes(&case["k"]), "{}", set["set"]);
        }
    }
}
