use ml_dsa::signature::Keypair;
use ml_dsa::{EncodedVerifyingKey, MlDsa44, MlDsa65, MlDsa87, MlDsaParams, Signature, SigningKey, VerifyingKey};
use rsa::rand_core::TryCryptoRng;

use crate::Error;

pub(crate) const SEED_LENGTH: usize = 32;
const MAX_CONTEXT_LENGTH: usize = 255;

/// Web Crypto ML-DSA parameter sets.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MlDsaAlgorithm {
    MlDsa44,
    MlDsa65,
    MlDsa87,
}

pub(crate) fn check_context(context: &[u8]) -> Result<(), Error> {
    if context.len() > MAX_CONTEXT_LENGTH { return Err(Error::Operation); }
    Ok(())
}

macro_rules! for_parameters {
    ($algorithm:expr, $function:ident($($argument:expr),*)) => {
        match $algorithm {
            MlDsaAlgorithm::MlDsa44 => $function::<MlDsa44>($($argument),*),
            MlDsaAlgorithm::MlDsa65 => $function::<MlDsa65>($($argument),*),
            MlDsaAlgorithm::MlDsa87 => $function::<MlDsa87>($($argument),*),
        }
    };
}

impl MlDsaAlgorithm {
    pub fn name(self) -> &'static str {
        match self {
            Self::MlDsa44 => "ML-DSA-44",
            Self::MlDsa65 => "ML-DSA-65",
            Self::MlDsa87 => "ML-DSA-87",
        }
    }

    pub(crate) fn public_key_length(self) -> usize {
        match self {
            Self::MlDsa44 => 1312,
            Self::MlDsa65 => 1952,
            Self::MlDsa87 => 2592,
        }
    }

    pub(crate) fn public_key(self, seed: &[u8]) -> Result<Vec<u8>, Error> {
        for_parameters!(self, public_key(seed))
    }

    pub(crate) fn sign<R: TryCryptoRng + ?Sized>(self, seed: &[u8], message: &[u8], context: &[u8], rng: &mut R) -> Result<Vec<u8>, Error> {
        check_context(context)?;
        for_parameters!(self, sign(seed, message, context, rng))
    }

    pub(crate) fn verify(self, public_key: &[u8], signature: &[u8], message: &[u8], context: &[u8]) -> Result<bool, Error> {
        check_context(context)?;
        for_parameters!(self, verify(public_key, signature, message, context))
    }
}

fn signing_key<P: MlDsaParams>(seed: &[u8]) -> Result<SigningKey<P>, Error> {
    Ok(SigningKey::from_seed(seed.try_into().map_err(|_| Error::Data)?))
}

fn public_key<P: MlDsaParams>(seed: &[u8]) -> Result<Vec<u8>, Error> {
    Ok(signing_key::<P>(seed)?.verifying_key().encode().to_vec())
}

fn sign<P: MlDsaParams>(seed: &[u8], message: &[u8], context: &[u8], rng: &mut (impl TryCryptoRng + ?Sized)) -> Result<Vec<u8>, Error> {
    let signature = signing_key::<P>(seed)?.expanded_key().sign_randomized(message, context, rng).map_err(|_| Error::Operation)?;
    Ok(signature.encode().to_vec())
}

fn verify<P: MlDsaParams>(public_key: &[u8], signature: &[u8], message: &[u8], context: &[u8]) -> Result<bool, Error> {
    let public_key = EncodedVerifyingKey::<P>::try_from(public_key).map_err(|_| Error::Data)?;
    let Ok(signature) = Signature::<P>::try_from(signature) else { return Ok(false); };
    Ok(VerifyingKey::<P>::decode(&public_key).verify_with_context(message, context, &signature))
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use rsa::rand_core::TryRng;

    use super::*;
    use crate::known_answers::{bytes, parameter_set, vectors};

    /// The deterministic variant of FIPS 204 signing draws 32 zero bytes.
    struct Zeros;

    impl TryRng for Zeros {
        type Error = Infallible;

        fn try_next_u32(&mut self) -> Result<u32, Infallible> { Ok(0) }
        fn try_next_u64(&mut self) -> Result<u64, Infallible> { Ok(0) }
        fn try_fill_bytes(&mut self, output: &mut [u8]) -> Result<(), Infallible> {
            output.fill(0);
            Ok(())
        }
    }

    impl TryCryptoRng for Zeros {}

    #[test]
    fn deterministic_signatures_match_wycheproof() {
        for set in vectors()["ml_dsa"].as_array().unwrap() {
            let algorithm = parameter_set(&set["set"]);
            let case = &set["signing"];
            let seed = bytes(&case["seed"]);
            assert_eq!(algorithm.public_key(&seed).unwrap(), bytes(&case["pk"]), "{}", set["set"]);
            let signature = algorithm.sign(&seed, &bytes(&case["message"]), &bytes(&case["context"]), &mut Zeros).unwrap();
            assert_eq!(signature, bytes(&case["signature"]), "{}", set["set"]);
        }
    }
}
