use crate::cert::ParsedCertificate;
use crate::der::BitString;
use crate::keys::{self, Curve, PublicKey};
use crate::signature::SignatureAlgorithm;

pub enum HandshakeKey {
    Any,
    Curve(Curve),
}

pub fn verify_handshake_signature(certificate: &[u8], algorithm: SignatureAlgorithm, key: HandshakeKey, message: &[u8], signature: &[u8]) -> bool {
    if matches!(algorithm, SignatureAlgorithm::MlDsa44 | SignatureAlgorithm::MlDsa65 | SignatureAlgorithm::MlDsa87 | SignatureAlgorithm::MtcProof) {
        return false;
    }
    let Some(parsed) = ParsedCertificate::parse(certificate) else {
        return false;
    };
    let Some(public_key) = keys::parse_public_key(&parsed.spki_tlv) else {
        return false;
    };
    if let (HandshakeKey::Curve(required), PublicKey::Ec(actual)) = (key, &public_key)
        && required != *actual
    {
        return false;
    }
    keys::verify_signed_data(algorithm, message, BitString { bytes: signature, unused_bits: 0 }, &public_key, &parsed.spki_tlv)
}
