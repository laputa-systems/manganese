use crate::der::{self, BitString, Parser};
use crate::keys::{self, Curve, MlDsa, PublicKey};
use crate::signature::{Digest, SignatureAlgorithm};

/// The keys a signature scheme names: TLS 1.3 binds an ECDSA scheme to a curve.
#[derive(Clone, Copy, Debug)]
pub enum HandshakeKey {
    Any,
    Curve(Curve),
}

/// Why a `CertificateVerify` or `ServerKeyExchange` signature was not accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandshakeSignatureError {
    /// The certificate or its public key cannot be read.
    UnreadableCertificate,
    /// The leaf key cannot sign with the scheme.
    KeyMismatch,
    BadSignature,
}

impl std::fmt::Display for HandshakeSignatureError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::UnreadableCertificate => "the certificate or its public key cannot be read",
            Self::KeyMismatch => "the leaf key cannot sign with the scheme",
            Self::BadSignature => "the signature does not verify",
        })
    }
}

impl std::error::Error for HandshakeSignatureError {}

/// The kinds of key TLS tells apart in a server's leaf certificate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeafKey {
    Rsa,
    Ec(Curve),
    Ed25519,
    MlDsa,
}

/// BoringSSL's `ssl_cert_skip_to_spki`: locates the leaf SPKI without validating
/// extensions or trailing certificate fields.
fn skip_to_spki(certificate: &[u8]) -> Option<&[u8]> {
    let mut outer = Parser::new(certificate);
    let mut cert = outer.read_sequence()?;
    if outer.has_more() {
        return None;
    }
    let mut tbs = cert.read_sequence()?;
    tbs.read_optional_tag(der::context_constructed(0))?;
    tbs.read_tag(der::INTEGER)?;
    tbs.read_sequence()?;
    tbs.read_sequence()?;
    tbs.read_sequence()?;
    tbs.read_sequence()?;
    tbs.read_raw_tlv()
}

/// Returns `None` for a certificate or a key that cannot be read.
pub fn leaf_key(certificate: &[u8]) -> Option<LeafKey> {
    let spki_tlv = skip_to_spki(certificate)?;
    match keys::parse_public_key(spki_tlv) {
        Some(PublicKey::Rsa { .. }) => Some(LeafKey::Rsa),
        Some(PublicKey::Ec(curve)) => Some(LeafKey::Ec(curve)),
        Some(PublicKey::MlDsa(_)) => Some(LeafKey::MlDsa),
        None => keys::is_ed25519_public_key(spki_tlv).then_some(LeafKey::Ed25519),
    }
}

/// BoringSSL's `ssl_pkey_supports_algorithm`.
fn key_signs_with(public_key: &PublicKey, algorithm: SignatureAlgorithm, required: HandshakeKey) -> bool {
    match (algorithm, public_key) {
        (SignatureAlgorithm::RsaPkcs1(_), PublicKey::Rsa { .. }) => true,
        (SignatureAlgorithm::RsaPss(digest), PublicKey::Rsa { bits }) => {
            let digest_length = match digest {
                Digest::Sha1 => 20,
                Digest::Sha256 => 32,
                Digest::Sha384 => 48,
                Digest::Sha512 => 64,
            };
            // RSASSA-PSS needs room for the hash, a salt of the same length and two more bytes.
            bits.div_ceil(8) >= 2 * digest_length + 2
        }
        (SignatureAlgorithm::Ecdsa(_), PublicKey::Ec(curve)) => match required {
            HandshakeKey::Any => true,
            HandshakeKey::Curve(required) => required == *curve,
        },
        (SignatureAlgorithm::MlDsa44, PublicKey::MlDsa(MlDsa::L44))
        | (SignatureAlgorithm::MlDsa65, PublicKey::MlDsa(MlDsa::L65))
        | (SignatureAlgorithm::MlDsa87, PublicKey::MlDsa(MlDsa::L87)) => true,
        _ => false,
    }
}

/// Checks a handshake signature with the key of the leaf `certificate`.
///
/// # Errors
///
/// Returns the first reason the signature is not accepted.
pub fn verify_handshake_signature(
    certificate: &[u8],
    algorithm: SignatureAlgorithm,
    key: HandshakeKey,
    message: &[u8],
    signature: &[u8],
) -> Result<(), HandshakeSignatureError> {
    let spki_tlv = skip_to_spki(certificate).ok_or(HandshakeSignatureError::UnreadableCertificate)?;
    let public_key = keys::parse_public_key(spki_tlv).ok_or(HandshakeSignatureError::UnreadableCertificate)?;
    if !key_signs_with(&public_key, algorithm, key) {
        return Err(HandshakeSignatureError::KeyMismatch);
    }
    if keys::verify_signed_data(algorithm, message, BitString { bytes: signature, unused_bits: 0 }, &public_key, spki_tlv) {
        Ok(())
    } else {
        Err(HandshakeSignatureError::BadSignature)
    }
}
