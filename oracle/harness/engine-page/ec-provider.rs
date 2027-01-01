use super::{CryptoError, EcCurve, SecretBytes};
use crate::PageRng;
use graviola::key_agreement::{p256 as agreement256, p384 as agreement384};
use p256::ecdsa::signature::hazmat::{PrehashVerifier, RandomizedPrehashSigner};
use p256::elliptic_curve::{Generate, sec1::ToSec1Point};
use zeroize::Zeroizing;

#[derive(Clone)]
pub(crate) enum EcPublicKey {
    P256(p256::PublicKey),
    P384(p384::PublicKey),
    P521(p521::PublicKey),
}

pub(crate) enum EcPrivateKey {
    P256(agreement256::StaticPrivateKey),
    P384(agreement384::StaticPrivateKey),
    P521(p521::SecretKey),
}

impl EcPublicKey {
    pub(super) fn curve(&self) -> EcCurve {
        match self {
            Self::P256(_) => EcCurve::P256,
            Self::P384(_) => EcCurve::P384,
            Self::P521(_) => EcCurve::P521,
        }
    }

    pub(super) fn decode(curve: EcCurve, point: &[u8]) -> Result<Self, CryptoError> {
        match curve {
            EcCurve::P256 => p256::PublicKey::from_sec1_bytes(point).map(Self::P256),
            EcCurve::P384 => p384::PublicKey::from_sec1_bytes(point).map(Self::P384),
            EcCurve::P521 => p521::PublicKey::from_sec1_bytes(point).map(Self::P521),
        }.map_err(|_| CryptoError::Invalid("Invalid EC public key"))
    }

    pub(super) fn to_uncompressed(&self) -> Vec<u8> {
        match self {
            Self::P256(key) => key.to_sec1_point(false).as_bytes().to_vec(),
            Self::P384(key) => key.to_sec1_point(false).as_bytes().to_vec(),
            Self::P521(key) => key.to_sec1_point(false).as_bytes().to_vec(),
        }
    }

    pub(super) fn coordinates(&self) -> (Vec<u8>, Vec<u8>) {
        let bytes = self.to_uncompressed();
        let (x, y) = bytes[1..].split_at(self.curve().scalar_size());
        (x.to_vec(), y.to_vec())
    }

    pub(super) fn verify(&self, digest: &[u8], signature: &[u8]) -> bool {
        match self {
            Self::P256(key) => p256::ecdsa::Signature::from_slice(signature)
                .is_ok_and(|sig| p256::ecdsa::VerifyingKey::from(key).verify_prehash(digest, &sig).is_ok()),
            Self::P384(key) => p384::ecdsa::Signature::from_slice(signature)
                .is_ok_and(|sig| p384::ecdsa::VerifyingKey::from(key).verify_prehash(digest, &sig).is_ok()),
            Self::P521(key) => p521::ecdsa::Signature::from_slice(signature)
                .is_ok_and(|sig| p521::ecdsa::VerifyingKey::from(key).verify_prehash(digest, &sig).is_ok()),
        }
    }
}

impl EcPrivateKey {
    pub(super) fn curve(&self) -> EcCurve {
        match self {
            Self::P256(_) => EcCurve::P256,
            Self::P384(_) => EcCurve::P384,
            Self::P521(_) => EcCurve::P521,
        }
    }

    pub(super) fn generate(curve: EcCurve) -> Result<Self, CryptoError> {
        match curve {
            EcCurve::P256 => Self::decode(curve, &Zeroizing::new(p256::SecretKey::generate_from_rng(&mut PageRng).to_bytes())),
            EcCurve::P384 => Self::decode(curve, &Zeroizing::new(p384::SecretKey::generate_from_rng(&mut PageRng).to_bytes())),
            EcCurve::P521 => Ok(Self::P521(p521::SecretKey::generate_from_rng(&mut PageRng))),
        }
    }

    pub(super) fn decode(curve: EcCurve, bytes: &[u8]) -> Result<Self, CryptoError> {
        match curve {
            EcCurve::P256 => agreement256::StaticPrivateKey::from_bytes(bytes).map(Self::P256).ok(),
            EcCurve::P384 => agreement384::StaticPrivateKey::from_bytes(bytes).map(Self::P384).ok(),
            EcCurve::P521 => p521::SecretKey::from_slice(bytes).map(Self::P521).ok(),
        }.ok_or(CryptoError::Invalid("EC private key is out of range"))
    }

    pub(super) fn d_bytes(&self) -> SecretBytes {
        SecretBytes::new(match self {
            Self::P256(key) => Zeroizing::new(key.as_bytes()).to_vec(),
            Self::P384(key) => Zeroizing::new(key.as_bytes()).to_vec(),
            Self::P521(key) => Zeroizing::new(key.to_bytes()).to_vec(),
        })
    }

    pub(super) fn to_uncompressed(&self) -> Vec<u8> {
        match self {
            Self::P256(key) => key.public_key_uncompressed().to_vec(),
            Self::P384(key) => key.public_key_uncompressed().to_vec(),
            Self::P521(key) => key.public_key().to_sec1_point(false).as_bytes().to_vec(),
        }
    }

    pub(super) fn coordinates(&self) -> (Vec<u8>, Vec<u8>) {
        let bytes = self.to_uncompressed();
        let (x, y) = bytes[1..].split_at(self.curve().scalar_size());
        (x.to_vec(), y.to_vec())
    }

    pub(super) fn public_key(&self) -> Result<EcPublicKey, CryptoError> {
        EcPublicKey::from_octets(&self.to_uncompressed())
    }

    // LibCrypto passes a precomputed digest, whereas Graviola's ECDSA interface signs messages.
    pub(super) fn sign(&self, digest: &[u8]) -> Result<Vec<u8>, CryptoError> {
        match self {
            Self::P256(key) => {
                let signing = p256::ecdsa::SigningKey::from_slice(&*Zeroizing::new(key.as_bytes())).map_err(|_| CryptoError::Backend)?;
                let sig: p256::ecdsa::Signature = signing.sign_prehash_with_rng(&mut PageRng, digest).map_err(|_| CryptoError::Backend)?;
                Ok(sig.to_bytes().to_vec())
            }
            Self::P384(key) => {
                let signing = p384::ecdsa::SigningKey::from_slice(&*Zeroizing::new(key.as_bytes())).map_err(|_| CryptoError::Backend)?;
                let sig: p384::ecdsa::Signature = signing.sign_prehash_with_rng(&mut PageRng, digest).map_err(|_| CryptoError::Backend)?;
                Ok(sig.to_bytes().to_vec())
            }
            Self::P521(key) => {
                let signing = p521::ecdsa::SigningKey::from(key);
                let sig: p521::ecdsa::Signature = signing.sign_prehash_with_rng(&mut PageRng, digest).map_err(|_| CryptoError::Backend)?;
                Ok(sig.to_bytes().to_vec())
            }
        }
    }

    pub(super) fn agree(&self, peer: &EcPublicKey) -> Result<SecretBytes, CryptoError> {
        let bytes = match (self, peer) {
            (Self::P256(key), EcPublicKey::P256(_)) => {
                let point = agreement256::PublicKey::from_x962_uncompressed(&peer.to_uncompressed()).map_err(|_| CryptoError::Backend)?;
                key.diffie_hellman(&point).map_err(|_| CryptoError::Backend)?.0.to_vec()
            }
            (Self::P384(key), EcPublicKey::P384(_)) => {
                let point = agreement384::PublicKey::from_x962_uncompressed(&peer.to_uncompressed()).map_err(|_| CryptoError::Backend)?;
                key.diffie_hellman(&point).map_err(|_| CryptoError::Backend)?.0.to_vec()
            }
            (Self::P521(key), EcPublicKey::P521(point)) => key.diffie_hellman(point).raw_secret_bytes().to_vec(),
            _ => return Err(CryptoError::Invalid("EC keys are on different curves")),
        };
        Ok(SecretBytes::new(bytes))
    }
}
