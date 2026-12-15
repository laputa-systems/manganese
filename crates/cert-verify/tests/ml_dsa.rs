//! ML-DSA keys, certificates and signatures made with OpenSSL 3.5.

use cert_verify::{HandshakeKey, HandshakeSignatureError, SignatureAlgorithm, TrustEntry, TrustKind, Verifier, load_trust_data, verify_handshake_signature};

const HOST: &[u8] = b"verified.https.test";
const TIME: i64 = 1_800_000_000;
const ERR_CERT_AUTHORITY_INVALID: i32 = -202;
const CERTIFICATE_VERIFY_INPUT: &[u8] = include_bytes!("data/ml-dsa/certificate-verify.input");

struct ParameterSet {
    algorithm: SignatureAlgorithm,
    root: &'static [u8],
    leaf: &'static [u8],
    signature: &'static [u8],
}

macro_rules! parameter_set {
    ($algorithm:ident, $level:literal) => {
        ParameterSet {
            algorithm: SignatureAlgorithm::$algorithm,
            root: include_bytes!(concat!("data/ml-dsa/root-", $level, ".der")),
            leaf: include_bytes!(concat!("data/ml-dsa/leaf-", $level, ".der")),
            signature: include_bytes!(concat!("data/ml-dsa/certificate-verify-", $level, ".sig")),
        }
    };
}

fn parameter_sets() -> [ParameterSet; 3] {
    [parameter_set!(MlDsa44, "44"), parameter_set!(MlDsa65, "65"), parameter_set!(MlDsa87, "87")]
}

fn signed(set: &ParameterSet, algorithm: SignatureAlgorithm, message: &[u8], signature: &[u8]) -> Result<(), HandshakeSignatureError> {
    verify_handshake_signature(set.leaf, algorithm, HandshakeKey::Any, message, signature)
}

fn flipped(bytes: &[u8], at: usize) -> Vec<u8> {
    let mut bytes = bytes.to_vec();
    bytes[at] ^= 1;
    bytes
}

#[test]
fn a_handshake_signature_verifies_only_with_its_message_key_and_parameter_set() {
    let sets = parameter_sets();
    for (index, set) in sets.iter().enumerate() {
        let other = &sets[(index + 1) % sets.len()];
        let algorithm = set.algorithm;
        let bad = Err(HandshakeSignatureError::BadSignature);
        assert_eq!(signed(set, algorithm, CERTIFICATE_VERIFY_INPUT, set.signature), Ok(()), "{algorithm:?}");
        for at in [0, set.signature.len() / 2, set.signature.len() - 1] {
            assert_eq!(signed(set, algorithm, CERTIFICATE_VERIFY_INPUT, &flipped(set.signature, at)), bad, "{algorithm:?} byte {at}");
        }
        assert_eq!(signed(set, algorithm, &flipped(CERTIFICATE_VERIFY_INPUT, 0), set.signature), bad, "{algorithm:?}");
        assert_eq!(signed(set, algorithm, CERTIFICATE_VERIFY_INPUT, &set.signature[..set.signature.len() - 1]), bad, "{algorithm:?}");
        assert_eq!(signed(set, algorithm, CERTIFICATE_VERIFY_INPUT, &[set.signature, &[0]].concat()), bad, "{algorithm:?}");
        assert_eq!(signed(set, other.algorithm, CERTIFICATE_VERIFY_INPUT, set.signature), Err(HandshakeSignatureError::KeyMismatch), "{algorithm:?}");
        assert_eq!(signed(set, algorithm, CERTIFICATE_VERIFY_INPUT, other.signature), bad, "{algorithm:?}");
    }
}

#[test]
fn a_chain_signed_with_ml_dsa_verifies_and_a_bad_signature_does_not() {
    let verifier = Verifier::new(load_trust_data());
    for set in parameter_sets() {
        let trust = [TrustEntry { kind: TrustKind::AnchorWithEnforcedConstraints, der: set.root.to_vec(), dns_names: Vec::new(), cidrs: Vec::new() }];
        let error = |leaf: Vec<u8>| verifier.verify(TIME, HOST, &[leaf], &trust, &[], &[]).error;
        assert_eq!(error(set.leaf.to_vec()), cert_verify::OK, "{:?}", set.algorithm);
        assert_eq!(error(flipped(set.leaf, set.leaf.len() - 1)), ERR_CERT_AUTHORITY_INVALID, "{:?}", set.algorithm);
    }
}
