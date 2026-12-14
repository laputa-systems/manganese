use rsa::pkcs8::SubjectPublicKeyInfoRef;
use rsa::pkcs8::der::{Decode, Encode};
use serde_json::Value;
use web_crypto::{Error, Extractability::Extractable, HashAlgorithm::Sha256, KeyUsage::*, RsaAlgorithm, RsaKeyPair, RsaPrivateKey, RsaPublicKey, RsaSignatureParameters};

fn bytes(anchor: &Value, field: &str) -> Vec<u8> {
    anchor[field].as_str().unwrap().as_bytes().chunks_exact(2).map(|pair| {
        u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap()
    }).collect()
}

#[test]
fn hydrogen_rsa_known_answers() {
    let anchor: Value = serde_json::from_str(include_str!("data/rsa-hydrogen.json")).unwrap();
    let pkcs8 = bytes(&anchor, "pkcs8");
    let spki = bytes(&anchor, "spki");
    let message = bytes(&anchor, "message");
    let label = bytes(&anchor, "label");

    let algorithm = RsaAlgorithm::Pss(Sha256);
    let pss = RsaPublicKey::import_spki(algorithm, &spki, Extractable, &[Verify]).unwrap();
    assert!(pss.verify(RsaSignatureParameters::Pss { salt_length: 20 }, &bytes(&anchor, "pss"), &message).unwrap());
    assert!(!pss.verify(RsaSignatureParameters::Pss { salt_length: 19 }, &bytes(&anchor, "pss"), &message).unwrap());

    let algorithm = RsaAlgorithm::Pkcs1v15(Sha256);
    let v15 = RsaPrivateKey::import_pkcs8(algorithm, &pkcs8, Extractable, &[Sign]).unwrap();
    assert_eq!(v15.sign(RsaSignatureParameters::Pkcs1v15, &message).unwrap(), bytes(&anchor, "pkcs1"));

    let algorithm = RsaAlgorithm::Oaep(Sha256);
    let oaep = RsaPrivateKey::import_pkcs8(algorithm, &pkcs8, Extractable, &[Decrypt]).unwrap();
    assert_eq!(oaep.decrypt(&label, &bytes(&anchor, "oaep")).unwrap(), message);
    assert_eq!(oaep.decrypt(b"wrong label", &bytes(&anchor, "oaep")), Err(Error::Operation));

    let mut malformed = oaep.export_jwk().unwrap();
    let dp = malformed.string("dp").unwrap().to_string();
    malformed.set_string("qi", dp);
    assert_eq!(RsaPrivateKey::import_jwk(algorithm, &malformed, Extractable, &[Decrypt]).unwrap_err(), Error::Data);
}

#[test]
fn rsa_generation_uses_hydrogen_minimum_and_exponents() {
    let algorithm = RsaAlgorithm::Pss(Sha256);
    let keys = RsaKeyPair::generate(algorithm, 512, &[0, 3], Extractable, &[Sign, Verify]).unwrap();
    assert_eq!(keys.public_key.modulus_bits(), 512);
    assert_eq!(keys.public_key.export_jwk().unwrap().string("e"), Some("Aw"));
    assert_eq!(RsaKeyPair::generate(algorithm, 512, &[17], Extractable, &[Sign, Verify]).unwrap_err(), Error::RsaPublicExponent);
    assert_eq!(RsaKeyPair::generate(algorithm, 513, &[3], Extractable, &[Sign, Verify]).unwrap_err(), Error::RsaModulusLength);
}

#[test]
fn an_rsa_spki_algorithm_without_null_parameters_is_rejected() {
    let anchor: Value = serde_json::from_str(include_str!("data/rsa-hydrogen.json")).unwrap();
    let spki = bytes(&anchor, "spki");
    let mut info = SubjectPublicKeyInfoRef::from_der(&spki).unwrap();
    info.algorithm.parameters = None;
    let without_parameters = info.to_der().unwrap();
    assert_eq!(RsaPublicKey::import_spki(RsaAlgorithm::Pss(Sha256), &without_parameters, Extractable, &[Verify]).unwrap_err(), Error::Data);
}
