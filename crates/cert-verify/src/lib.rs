mod cert;
mod chain;
mod ct;
mod der;
mod errors;
mod handshake;
mod hostname;
mod keys;
mod names;
mod path;
mod signature;
mod trust;
mod trust_data;
mod verify;

#[doc(inline)]
pub use ct::{SctHashAlgorithm, SctSignatureAlgorithm, SctStatus, SignedCertificateTimestamp};
#[doc(inline)]
pub use path::SctOrigin;
pub use handshake::{HandshakeKey, HandshakeSignatureError, LeafKey, leaf_key, verify_handshake_signature};
pub use keys::{Curve, sha256};
pub use path::CtCompliance;
pub use signature::{Digest, SignatureAlgorithm};
pub use trust_data::{TrustData, load as load_trust_data};
pub use verify::{ERR_CERT_INVALID, ERR_CERT_WEAK_KEY, ERR_SSL_SERVER_CERT_BAD_FORMAT, OK, Outcome, TrustEntry, TrustKind, Verifier};

/// Chromium net error label for a certificate verifier outcome.
#[must_use]
pub fn error_name(error: i32) -> Option<&'static str> {
    Some(match error {
        0 => "OK",
        -150 => "ERR_SSL_PINNED_KEY_NOT_IN_CERT_CHAIN",
        -167 => "ERR_SSL_SERVER_CERT_BAD_FORMAT",
        -200 => "ERR_CERT_COMMON_NAME_INVALID",
        -201 => "ERR_CERT_DATE_INVALID",
        -202 => "ERR_CERT_AUTHORITY_INVALID",
        -204 => "ERR_CERT_NO_REVOCATION_MECHANISM",
        -205 => "ERR_CERT_UNABLE_TO_CHECK_REVOCATION",
        -206 => "ERR_CERT_REVOKED",
        -207 => "ERR_CERT_INVALID",
        -208 => "ERR_CERT_WEAK_SIGNATURE_ALGORITHM",
        -210 => "ERR_CERT_NON_UNIQUE_NAME",
        -211 => "ERR_CERT_WEAK_KEY",
        -212 => "ERR_CERT_NAME_CONSTRAINT_VIOLATION",
        -213 => "ERR_CERT_VALIDITY_TOO_LONG",
        -214 => "ERR_CERTIFICATE_TRANSPARENCY_REQUIRED",
        -217 => "ERR_CERT_KNOWN_INTERCEPTION_BLOCKED",
        _ => return None,
    })
}
