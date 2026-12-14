use web_crypto::{AesGcmKey, Error, Extractability, HashAlgorithm, HmacKey, JsonWebKey, KeyUsage};

fn jwk(k: &str) -> JsonWebKey {
    let mut key = JsonWebKey::default();
    key.set_string("kty", "oct");
    key.set_string("k", k);
    key
}

#[test]
fn symmetric_jwk_round_trip_and_policy() {
    let mut input = jwk("AAAAAAAAAAAAAAAAAAAAAB");
    input.set_string("alg", "A128GCM");
    input.set_string("use", "enc");
    input.set_strings("key_ops", ["encrypt", "deriveBits"]);
    input.set_bool("ext", true);
    let key = AesGcmKey::import_jwk(&input, Extractability::Extractable, &[KeyUsage::Encrypt]).unwrap();
    let exported = key.export_jwk().unwrap();
    assert_eq!(exported.to_json(), br#"{"alg":"A128GCM","ext":true,"k":"AAAAAAAAAAAAAAAAAAAAAA","key_ops":["encrypt"],"kty":"oct"}"#);
    assert_eq!(key.export_raw().unwrap(), [0; 16]);
    input.set_strings("key_ops", ["encrypt", "encrypt"]);
    assert!(matches!(AesGcmKey::import_jwk(&input, Extractability::Extractable, &[KeyUsage::Encrypt]), Err(Error::JwkDuplicateKeyOps)));
    input.set_strings("key_ops", ["encrypt", "sign"]);
    assert!(matches!(AesGcmKey::import_jwk(&input, Extractability::Extractable, &[KeyUsage::Encrypt]), Err(Error::JwkUseAndKeyOpsInconsistent)));
    input.remove("key_ops");
    input.set_bool("ext", false);
    assert!(matches!(AesGcmKey::import_jwk(&input, Extractability::Extractable, &[KeyUsage::Encrypt]), Err(Error::JwkExtInconsistent)));
    let key = AesGcmKey::import_jwk(&input, Extractability::NonExtractable, &[KeyUsage::Encrypt]).unwrap();
    assert_eq!(key.export_jwk(), Err(Error::NotExtractable));
}

#[test]
fn jwk_failure_precedence_and_hmac() {
    let bad = JsonWebKey::default();
    assert!(matches!(AesGcmKey::import_jwk(&bad, Extractability::Extractable, &[KeyUsage::Sign]), Err(Error::UsagesNotPermitted)));
    assert!(matches!(AesGcmKey::import_jwk(&bad, Extractability::Extractable, &[]), Err(Error::JwkMemberMissing("kty"))));
    assert!(matches!(AesGcmKey::import_jwk(&jwk("AAAAAAAAAAAAAAAAAAAAAA=="), Extractability::Extractable, &[KeyUsage::Encrypt]), Err(Error::JwkBase64("k"))));
    let mut input = jwk("a2V5");
    input.set_string("alg", "HS512");
    input.set_string("use", "sig");
    let key = HmacKey::import_jwk(&input, HashAlgorithm::Sha512, Extractability::Extractable, &[KeyUsage::Sign]).unwrap();
    assert_eq!(key.export_jwk().unwrap().string("alg"), Some("HS512"));
    assert_eq!(key.sign(b"data").unwrap().len(), 64);
    input.set_string("alg", "HS256");
    assert!(matches!(HmacKey::import_jwk(&input, HashAlgorithm::Sha512, Extractability::Extractable, &[KeyUsage::Sign]), Err(Error::JwkAlgorithmInconsistent)));
}
