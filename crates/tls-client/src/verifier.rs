use std::fmt;
use std::hash::Hasher;

use cert_verify::{Curve, Digest, HandshakeKey, HandshakeSignatureError, LeafKey, SignatureAlgorithm, TrustEntry, Verifier};
use rustls::client::danger::{HandshakeSignatureValid, ServerIdentity, ServerVerifier, SignatureVerificationInput};
use rustls::crypto::kx::NamedGroup;
use rustls::crypto::{CipherSuite, Identity, SignatureScheme, VerifiedIdentity};
use rustls::error::{CertificateError, Error, InvalidMessage, OtherError, PeerMisbehaved};
use rustls::SignerPublicKey;

use crate::policy::{SUPPORTED_GROUPS, VERIFY_SCHEMES};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Version {
    Tls12,
    Tls13,
}

fn handshake_algorithm(scheme: SignatureScheme, version: Version) -> Option<(SignatureAlgorithm, HandshakeKey)> {
    let curve = |curve| match version {
        Version::Tls12 => HandshakeKey::Any,
        Version::Tls13 => HandshakeKey::Curve(curve),
    };
    Some(match scheme {
        SignatureScheme::ECDSA_NISTP256_SHA256 => (SignatureAlgorithm::Ecdsa(Digest::Sha256), curve(Curve::P256)),
        SignatureScheme::ECDSA_NISTP384_SHA384 => (SignatureAlgorithm::Ecdsa(Digest::Sha384), curve(Curve::P384)),
        SignatureScheme::RSA_PSS_SHA256 => (SignatureAlgorithm::RsaPss(Digest::Sha256), HandshakeKey::Any),
        SignatureScheme::RSA_PSS_SHA384 => (SignatureAlgorithm::RsaPss(Digest::Sha384), HandshakeKey::Any),
        SignatureScheme::RSA_PSS_SHA512 => (SignatureAlgorithm::RsaPss(Digest::Sha512), HandshakeKey::Any),
        SignatureScheme::RSA_PKCS1_SHA256 if version == Version::Tls12 => (SignatureAlgorithm::RsaPkcs1(Digest::Sha256), HandshakeKey::Any),
        SignatureScheme::RSA_PKCS1_SHA384 if version == Version::Tls12 => (SignatureAlgorithm::RsaPkcs1(Digest::Sha384), HandshakeKey::Any),
        SignatureScheme::RSA_PKCS1_SHA512 if version == Version::Tls12 => (SignatureAlgorithm::RsaPkcs1(Digest::Sha512), HandshakeKey::Any),
        SignatureScheme::ML_DSA_44 if version == Version::Tls13 => (SignatureAlgorithm::MlDsa44, HandshakeKey::Any),
        SignatureScheme::ML_DSA_65 if version == Version::Tls13 => (SignatureAlgorithm::MlDsa65, HandshakeKey::Any),
        SignatureScheme::ML_DSA_87 if version == Version::Tls13 => (SignatureAlgorithm::MlDsa87, HandshakeKey::Any),
        _ => return None,
    })
}

fn verify_signature(input: &SignatureVerificationInput<'_>, version: Version) -> Result<HandshakeSignatureValid, Error> {
    let scheme = input.signature.scheme;
    let Some((algorithm, key)) = VERIFY_SCHEMES.contains(&scheme).then(|| handshake_algorithm(scheme, version)).flatten() else {
        return Err(PeerMisbehaved::SignedHandshakeWithUnadvertisedSigScheme.into());
    };
    let SignerPublicKey::X509(certificate) = input.signer else {
        return Err(Error::InvalidCertificate(CertificateError::BadEncoding));
    };
    cert_verify::verify_handshake_signature(certificate, algorithm, key, input.message, input.signature.signature())
        .map(|()| HandshakeSignatureValid::assertion())
        .map_err(|error| match error {
            HandshakeSignatureError::KeyMismatch => wrong_key(),
            HandshakeSignatureError::BadSignature => Error::InvalidCertificate(CertificateError::BadSignature),
            HandshakeSignatureError::UnreadableCertificate => Error::InvalidCertificate(CertificateError::BadEncoding),
        })
}

/// The server's key does not fit what was negotiated, which sends `illegal_parameter`.
pub(crate) fn wrong_key() -> Error {
    PeerMisbehaved::SignedKxWithWrongAlgorithm.into()
}

/// BoringSSL's `ssl_cert_parse_pubkey` and `ssl_check_leaf_certificate`,
/// applied to the server's leaf key before verifying the chain.
pub(crate) fn check_leaf_certificate(suite: CipherSuite, identity: &ServerIdentity<'_, '_>) -> Result<(), Error> {
    let Identity::X509(certificates) = identity.identity else {
        return Ok(());
    };
    let Some(key) = cert_verify::leaf_key(&certificates.end_entity) else {
        return Err(Error::InvalidMessage(InvalidMessage::MissingData("leaf public key")));
    };
    let ecdsa = match suite {
        CipherSuite::TLS13_AES_128_GCM_SHA256 | CipherSuite::TLS13_AES_256_GCM_SHA384 | CipherSuite::TLS13_CHACHA20_POLY1305_SHA256 => {
            return Ok(());
        }
        CipherSuite::TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256
        | CipherSuite::TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384
        | CipherSuite::TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256 => true,
        _ => false,
    };
    let accepted = match key {
        LeafKey::Rsa => !ecdsa,
        LeafKey::Ed25519 => ecdsa,
        LeafKey::Ec(curve) => {
            let group = match curve {
                Curve::P256 => NamedGroup::secp256r1,
                Curve::P384 => NamedGroup::secp384r1,
                Curve::P521 => NamedGroup::secp521r1,
            };
            ecdsa && SUPPORTED_GROUPS.iter().any(|offered| offered.name() == group)
        }
        LeafKey::MlDsa => false,
    };
    if accepted { Ok(()) } else { Err(wrong_key()) }
}

#[derive(Debug, Default)]
pub(crate) struct HandshakeVerifier {
    pub(crate) signature: std::sync::OnceLock<u16>,
}

impl HandshakeVerifier {
    fn verify(&self, input: &SignatureVerificationInput<'_>, version: Version) -> Result<HandshakeSignatureValid, Error> {
        let valid = verify_signature(input, version)?;
        self.signature.set(u16::from(input.signature.scheme))
            .map_err(|_| Error::General("duplicate server handshake signature".into()))?;
        Ok(valid)
    }
}

impl ServerVerifier for HandshakeVerifier {
    fn verify_identity<'a>(&self, _identity: &ServerIdentity<'a, '_>) -> Result<VerifiedIdentity<'a>, Error> {
        Err(Error::General("the server identity is verified for each connection's host".into()))
    }

    fn verify_tls12_signature(&self, input: &SignatureVerificationInput<'_>) -> Result<HandshakeSignatureValid, Error> {
        self.verify(input, Version::Tls12)
    }

    fn verify_tls13_signature(&self, input: &SignatureVerificationInput<'_>) -> Result<HandshakeSignatureValid, Error> {
        self.verify(input, Version::Tls13)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        VERIFY_SCHEMES.to_vec()
    }

    fn request_ocsp_response(&self) -> bool {
        true
    }

    fn request_signed_certificate_timestamps(&self) -> bool {
        true
    }

    fn hash_config(&self, _: &mut dyn Hasher) {}
}

/// The outcome of a failed certificate verification, as `CertVerifyProcBuiltin` reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CertificateFailure {
    /// The `ERR_CERT_*` or `ERR_SSL_SERVER_CERT_BAD_FORMAT` net error.
    pub net_error: i32,
    /// The `CertStatus` flags behind the error.
    pub status: u32,
}

impl fmt::Display for CertificateFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "certificate verification failed with net error {} (status {:#x})", self.net_error, self.status)
    }
}

impl std::error::Error for CertificateFailure {}

/// Chromium's certificate policy: the embedded Chrome Root Store, CRLSet and
/// CT policy, plus the trust a profile or enterprise policy adds.
pub struct CertificatePolicy {
    verifier: Verifier,
    trust: Vec<TrustEntry>,
    verification_time: Option<i64>,
}

impl fmt::Debug for CertificatePolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CertificatePolicy").field("trust_entries", &self.trust.len()).finish_non_exhaustive()
    }
}

impl CertificatePolicy {
    /// Trust the embedded Chrome Root Store and the given additional entries.
    pub fn new(trust: Vec<TrustEntry>) -> Self {
        Self { verifier: Verifier::new(cert_verify::load_trust_data()), trust, verification_time: None }
    }

    /// Pin the Unix timestamp in seconds used for certificate and CT verification.
    ///
    /// Test and fixture hook only; production callers must not set this and should
    /// rely on the wall clock used by [`CertificatePolicy::new`].
    pub fn with_verification_time(mut self, unix_seconds: i64) -> Self {
        self.verification_time = Some(unix_seconds);
        self
    }

    pub(crate) fn verify(&self, host: &str, identity: &ServerIdentity<'_, '_>) -> Result<(VerifiedIdentity<'static>, cert_verify::Outcome), CertificateFailure> {
        let Identity::X509(certificates) = identity.identity else {
            return Err(CertificateFailure { net_error: cert_verify::ERR_SSL_SERVER_CERT_BAD_FORMAT, status: 0 });
        };
        let mut chain = Vec::with_capacity(1 + certificates.intermediates.len());
        chain.push(certificates.end_entity.to_vec());
        chain.extend(certificates.intermediates.iter().map(|certificate| certificate.to_vec()));
        let time = self.verification_time.unwrap_or_else(|| identity.now.as_secs() as i64);
        let outcome = self.verifier.verify(time, host.as_bytes(), &chain, &self.trust, identity.signed_certificate_timestamps, identity.ocsp_response);
        match outcome.error {
            cert_verify::OK => Ok((VerifiedIdentity::assertion(identity.identity.clone().into_owned()), outcome)),
            net_error => Err(CertificateFailure { net_error, status: outcome.status }),
        }
    }
}

pub(crate) fn rejection(failure: &CertificateFailure) -> Error {
    Error::InvalidCertificate(CertificateError::Other(OtherError::new(failure.clone())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ml_dsa_signs_tls13_handshakes_only() {
        for scheme in [SignatureScheme::ML_DSA_44, SignatureScheme::ML_DSA_65, SignatureScheme::ML_DSA_87] {
            assert!(handshake_algorithm(scheme, Version::Tls12).is_none(), "{scheme:?}");
            assert!(handshake_algorithm(scheme, Version::Tls13).is_some(), "{scheme:?}");
        }
    }
}
