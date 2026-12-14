//! `SubtleCrypto.supports()`: whether Chromium would accept an algorithm for an
//! operation, judged from the parameters alone.

use crate::{
    AlgorithmName, CipherParameters, DeriveParameters, DerivedKeyAlgorithm, GenerateAlgorithm, HashAlgorithm,
    ImportAlgorithm, KemAlgorithm, SignatureAlgorithm, aes_modes, chacha, ml_dsa, rsa_keys, subtle_crypto,
};

/// An operation and the normalized algorithm it would run with.
///
/// A name or parameter set that has no value here is unsupported.
#[derive(Clone, Copy, Debug)]
pub enum Operation<'a> {
    Digest(HashAlgorithm),
    Encrypt(CipherParameters<'a>),
    Decrypt(CipherParameters<'a>),
    WrapKey(CipherParameters<'a>),
    UnwrapKey(CipherParameters<'a>),
    Sign(SignatureAlgorithm<'a>),
    Verify(SignatureAlgorithm<'a>),
    GenerateKey(GenerateAlgorithm<'a>),
    ImportKey(ImportAlgorithm),
    ExportKey(AlgorithmName),
    /// The parameters and the requested length in bits.
    DeriveBits(DeriveParameters<'a>, Option<usize>),
    /// The parameters and the algorithm of the derived key, if one is named.
    DeriveKey(DeriveParameters<'a>, Option<DerivedKeyAlgorithm>),
    GetPublicKey(AlgorithmName),
    Encapsulate(KemAlgorithm),
    Decapsulate(KemAlgorithm),
}

/// Performs `supports`.
pub fn supports(operation: Operation<'_>) -> bool {
    match operation {
        Operation::Digest(_) | Operation::ImportKey(_) | Operation::WrapKey(_) | Operation::UnwrapKey(_)
        | Operation::Encapsulate(_) | Operation::Decapsulate(_) => true,
        Operation::ExportKey(_) => false,
        Operation::Encrypt(parameters) | Operation::Decrypt(parameters) => supports_cipher(parameters),
        Operation::Sign(algorithm) | Operation::Verify(algorithm) => match algorithm {
            SignatureAlgorithm::MlDsa { context, .. } => ml_dsa::check_context(context).is_ok(),
            SignatureAlgorithm::Hmac | SignatureAlgorithm::Ecdsa { .. } | SignatureAlgorithm::Ed25519
            | SignatureAlgorithm::RsaPkcs1v15 | SignatureAlgorithm::RsaPss { .. } => true,
        },
        Operation::GenerateKey(algorithm) => supports_generation(algorithm),
        Operation::DeriveBits(parameters, length_bits) => supports_derivation(parameters, length_bits),
        Operation::DeriveKey(parameters, algorithm) => algorithm.map(DerivedKeyAlgorithm::derived_bits).transpose()
            .is_ok_and(|length_bits| supports_derivation(parameters, length_bits.flatten())),
        Operation::GetPublicKey(name) => has_public_key(name),
    }
}

fn supports_cipher(parameters: CipherParameters<'_>) -> bool {
    match parameters {
        CipherParameters::AesCbc { iv } => aes_modes::cbc_iv(iv).is_ok(),
        CipherParameters::AesCtr { counter, length } => aes_modes::counter_block(counter, length).is_ok(),
        CipherParameters::AesGcm { tag_length, .. } => {
            aes_modes::gcm_tag_bytes(tag_length.unwrap_or(subtle_crypto::DEFAULT_TAG_BITS)).is_ok()
        }
        CipherParameters::ChaCha20Poly1305 { iv, tag_length, .. } => {
            chacha::nonce(iv, tag_length.unwrap_or(subtle_crypto::DEFAULT_TAG_BITS)).is_ok()
        }
        CipherParameters::RsaOaep { .. } => true,
        CipherParameters::AesKw => false,
    }
}

fn supports_generation(algorithm: GenerateAlgorithm<'_>) -> bool {
    match algorithm {
        GenerateAlgorithm::AesCbc { length } | GenerateAlgorithm::AesCtr { length }
        | GenerateAlgorithm::AesGcm { length } | GenerateAlgorithm::AesKw { length } => {
            aes_modes::check_key_bits(length).is_ok()
        }
        GenerateAlgorithm::Hmac { length_bits, .. } => length_bits != Some(0),
        GenerateAlgorithm::Rsa { modulus_bits, public_exponent, .. } => {
            rsa_keys::generation_exponent(modulus_bits, public_exponent).is_ok()
        }
        GenerateAlgorithm::ChaCha20Poly1305 | GenerateAlgorithm::Ec(_) | GenerateAlgorithm::Okp(_)
        | GenerateAlgorithm::Akp(_) => true,
    }
}

fn supports_derivation(parameters: DeriveParameters<'_>, length_bits: Option<usize>) -> bool {
    match parameters {
        DeriveParameters::Hkdf(_) | DeriveParameters::Pbkdf2(_) => length_bits.is_some_and(|length| length.is_multiple_of(8)),
        DeriveParameters::X25519 { .. } => length_bits.is_none_or(|length| length <= 256),
        DeriveParameters::Ecdh { .. } => true,
    }
}

fn has_public_key(name: AlgorithmName) -> bool {
    use AlgorithmName as N;
    match name {
        N::Ecdsa | N::Ecdh | N::Ed25519 | N::X25519 | N::RsaPss | N::RsaPkcs1v15 | N::RsaOaep | N::MlKem768
        | N::MlKem1024 | N::MlKem768X25519 | N::MlDsa44 | N::MlDsa65 | N::MlDsa87 => true,
        N::AesCbc | N::AesCtr | N::AesGcm | N::AesKw | N::ChaCha20Poly1305 | N::Hmac | N::Hkdf | N::Pbkdf2 => false,
    }
}
