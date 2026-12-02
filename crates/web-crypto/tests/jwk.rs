use web_crypto::{AesGcmKey, Error, Extractability, HashAlgorithm, HmacKey, JsonWebKey, KeyUsage};

fn jwk(k: &str) -> JsonWebKey {
    JsonWebKey { kty: Some("oct".into()), k: Some(k.into()), ..Default::default() }
}

#[test]
fn symmetric_jwk_round_trip_and_policy() {
    let mut input = jwk("AAAAAAAAAAAAAAAAAAAAAB");
    input.alg = Some("A128GCM".into());
    input.key_use = Some("enc".into());
    input.key_ops = Some(vec!["encrypt".into(), "sign".into()]);
    input.ext = Some(true);
    let key = AesGcmKey::import_jwk(&input, Extractability::Extractable, &[KeyUsage::Encrypt]).unwrap();
    let exported = key.export_jwk().unwrap();
    assert_eq!(exported.k.as_deref(), Some("AAAAAAAAAAAAAAAAAAAAAA"));
    assert_eq!(exported.alg.as_deref(), Some("A128GCM"));
    assert_eq!(exported.key_ops, Some(vec!["encrypt".into()]));
    assert_eq!(key.export_raw().unwrap(), [0; 16]);
    input.key_ops = Some(vec!["encrypt".into(), "encrypt".into()]);
    assert!(matches!(AesGcmKey::import_jwk(&input, Extractability::Extractable, &[KeyUsage::Encrypt]), Err(Error::Data)));
    input.key_ops = None;
    input.ext = Some(false);
    assert!(matches!(AesGcmKey::import_jwk(&input, Extractability::Extractable, &[KeyUsage::Encrypt]), Err(Error::Data)));
    let key = AesGcmKey::import_jwk(&input, Extractability::NonExtractable, &[KeyUsage::Encrypt]).unwrap();
    assert_eq!(key.export_jwk(), Err(Error::InvalidAccess));
}

#[test]
fn jwk_failure_precedence_and_hmac() {
    let bad = JsonWebKey::default();
    assert!(matches!(AesGcmKey::import_jwk(&bad, Extractability::Extractable, &[KeyUsage::Sign]), Err(Error::Syntax)));
    assert!(matches!(AesGcmKey::import_jwk(&bad, Extractability::Extractable, &[]), Err(Error::Data)));
    assert!(matches!(AesGcmKey::import_jwk(&jwk("AAAAAAAAAAAAAAAAAAAAAA=="), Extractability::Extractable, &[KeyUsage::Encrypt]), Err(Error::Data)));
    let mut input = jwk("a2V5");
    input.alg = Some("HS512".into());
    input.key_use = Some("sig".into());
    let key = HmacKey::import_jwk(&input, HashAlgorithm::Sha512, Extractability::Extractable, &[KeyUsage::Sign]).unwrap();
    assert_eq!(key.export_jwk().unwrap().alg.as_deref(), Some("HS512"));
    assert_eq!(key.sign(b"data").unwrap().len(), 64);
    input.alg = Some("HS256".into());
    assert!(matches!(HmacKey::import_jwk(&input, HashAlgorithm::Sha512, Extractability::Extractable, &[KeyUsage::Sign]), Err(Error::Data)));
}
