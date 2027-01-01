use super::{MlDsaSize, MlKemSize, ParameterSet};
use crate::{CryptoError, SecretBytes};
use core::convert::Infallible;
use ml_dsa::signature::rand_core::{TryCryptoRng, TryRng};
use ml_dsa::{EncodedVerifyingKey, Keypair, MlDsa44, MlDsa65, MlDsa87, Signature, SigningKey, VerifyingKey};
use ml_kem::{Decapsulate, DecapsulationKey, Encapsulate, EncapsulationKey, KeyExport, MlKem512, MlKem768, MlKem1024};
use zeroize::Zeroize;

// The renderer seeds its generator before entering the sandbox.
struct PageRng;

impl TryRng for PageRng {
    type Error = Infallible;

    fn try_next_u32(&mut self) -> Result<u32, Infallible> {
        let mut bytes = [0; 4];
        self.try_fill_bytes(&mut bytes)?;
        Ok(u32::from_ne_bytes(bytes))
    }

    fn try_next_u64(&mut self) -> Result<u64, Infallible> {
        let mut bytes = [0; 8];
        self.try_fill_bytes(&mut bytes)?;
        Ok(u64::from_ne_bytes(bytes))
    }

    fn try_fill_bytes(&mut self, bytes: &mut [u8]) -> Result<(), Infallible> {
        ak::page_random_bytes(bytes);
        Ok(())
    }
}

impl TryCryptoRng for PageRng {}

pub(super) enum PrivateKey {
    Dsa44(Box<SigningKey<MlDsa44>>),
    Dsa65(Box<SigningKey<MlDsa65>>),
    Dsa87(Box<SigningKey<MlDsa87>>),
    Kem512(Box<DecapsulationKey<MlKem512>>),
    Kem768(Box<DecapsulationKey<MlKem768>>),
    Kem1024(Box<DecapsulationKey<MlKem1024>>),
}

fn take_secret(mut bytes: impl AsMut<[u8]>) -> SecretBytes {
    let bytes = bytes.as_mut();
    let result = SecretBytes::new(bytes.to_vec());
    bytes.zeroize();
    result
}

macro_rules! with_key {
    ($key:expr, |$d:tt| $dsa:expr, |$e:tt| $kem:expr) => {
        match $key {
            PrivateKey::Dsa44($d) => $dsa,
            PrivateKey::Dsa65($d) => $dsa,
            PrivateKey::Dsa87($d) => $dsa,
            PrivateKey::Kem512($e) => $kem,
            PrivateKey::Kem768($e) => $kem,
            PrivateKey::Kem1024($e) => $kem,
        }
    };
}

impl PrivateKey {
    pub(super) fn from_seed(set: ParameterSet, bytes: &[u8]) -> Result<Self, CryptoError> {
        match set {
            ParameterSet::MlDsa(size) => {
                let seed = bytes.try_into().map_err(|_| CryptoError::Backend)?;
                Ok(match size {
                    MlDsaSize::MlDsa44 => Self::Dsa44(Box::new(SigningKey::from_seed(seed))),
                    MlDsaSize::MlDsa65 => Self::Dsa65(Box::new(SigningKey::from_seed(seed))),
                    MlDsaSize::MlDsa87 => Self::Dsa87(Box::new(SigningKey::from_seed(seed))),
                })
            }
            ParameterSet::MlKem(size) => {
                let seed = bytes.try_into().map_err(|_| CryptoError::Backend)?;
                Ok(match size {
                    MlKemSize::MlKem512 => Self::Kem512(Box::new(DecapsulationKey::from_seed(seed))),
                    MlKemSize::MlKem768 => Self::Kem768(Box::new(DecapsulationKey::from_seed(seed))),
                    MlKemSize::MlKem1024 => Self::Kem1024(Box::new(DecapsulationKey::from_seed(seed))),
                })
            }
        }
    }

    pub(super) fn public_bytes(&self) -> Vec<u8> {
        with_key!(self, |k| k.verifying_key().encode().to_vec(), |k| k.encapsulation_key().to_bytes().to_vec())
    }

    pub(super) fn seed(&self) -> Result<SecretBytes, CryptoError> {
        with_key!(self, |k| Ok(SecretBytes::new(k.as_seed().to_vec())),
            |k| k.to_seed().map(take_secret).ok_or(CryptoError::Backend))
    }

    // Ladybird persists the expansion and checks the combined PKCS#8 form
    // against it. Only export a key already constructed from a seed.
    #[allow(deprecated)]
    pub(super) fn expanded_key(&self) -> SecretBytes {
        use ml_kem::ExpandedKeyEncoding;
        with_key!(self, |k| take_secret(k.expanded_key().to_expanded()), |k| take_secret(k.to_expanded_bytes()))
    }

    pub(super) fn sign(&self, message: &[u8], context: &[u8]) -> Result<Vec<u8>, CryptoError> {
        with_key!(self, |k| k.expanded_key().sign_randomized(message, context, &mut PageRng)
            .map(|signature| signature.encode().to_vec()).map_err(|_| CryptoError::Backend),
            |_| Err(CryptoError::Backend))
    }

    pub(super) fn decapsulate(&self, ciphertext: &[u8]) -> Result<Vec<u8>, CryptoError> {
        with_key!(self, |_| Err(CryptoError::Backend), |k| {
            let input = ciphertext.try_into().map_err(|_| CryptoError::Backend)?;
            Ok(take_secret(k.decapsulate(&input)).into_vec())
        })
    }
}

pub(super) fn verify(size: MlDsaSize, bytes: &[u8], message: &[u8], signature: &[u8], context: &[u8]) -> Result<bool, CryptoError> {
    fn check<P: ml_dsa::MlDsaParams>(bytes: &[u8], message: &[u8], signature: &[u8], context: &[u8]) -> Result<bool, CryptoError> {
        let public = EncodedVerifyingKey::<P>::try_from(bytes).map_err(|_| CryptoError::Backend)?;
        let Ok(signature) = Signature::<P>::try_from(signature) else { return Ok(false) };
        Ok(VerifyingKey::<P>::decode(&public).verify_with_context(message, context, &signature))
    }

    if context.len() > 255 {
        return Err(CryptoError::Backend);
    }
    match size {
        MlDsaSize::MlDsa44 => check::<MlDsa44>(bytes, message, signature, context),
        MlDsaSize::MlDsa65 => check::<MlDsa65>(bytes, message, signature, context),
        MlDsaSize::MlDsa87 => check::<MlDsa87>(bytes, message, signature, context),
    }
}

pub(super) fn encapsulate(size: MlKemSize, bytes: &[u8]) -> Result<(Vec<u8>, Vec<u8>), CryptoError> {
    let invalid = || CryptoError::Invalid("The key fails the encapsulation key check");
    macro_rules! encapsulate {
        ($set:ty) => {{
            let bytes = bytes.try_into().map_err(|_| invalid())?;
            let public = EncapsulationKey::<$set>::new(bytes).map_err(|_| invalid())?;
            let (ciphertext, secret) = public.encapsulate_with_rng(&mut PageRng);
            Ok((take_secret(secret).into_vec(), ciphertext.to_vec()))
        }};
    }
    match size {
        MlKemSize::MlKem512 => encapsulate!(MlKem512),
        MlKemSize::MlKem768 => encapsulate!(MlKem768),
        MlKemSize::MlKem1024 => encapsulate!(MlKem1024),
    }
}
