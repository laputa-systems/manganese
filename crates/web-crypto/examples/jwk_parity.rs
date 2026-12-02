use web_crypto::{AesGcmKey, Error, Extractability, HashAlgorithm, HmacKey, JsonWebKey, KeyUsage};

fn base() -> JsonWebKey { JsonWebKey { kty: Some("oct".into()), k: Some("AAAAAAAAAAAAAAAAAAAAAA".into()), ..Default::default() } }
fn output(name: &str, result: Result<JsonWebKey, Error>) {
    match result {
        Ok(key) => println!("{name}={{\"alg\":\"{}\",\"ext\":true,\"k\":\"{}\",\"key_ops\":[{}],\"kty\":\"oct\"}}", key.alg.unwrap(), key.k.unwrap(), key.key_ops.unwrap().iter().map(|op| format!("\"{op}\"")).collect::<Vec<_>>().join(",")),
        Err(error) => println!("{name}={error:?}Error"),
    }
}
fn aes(key: &JsonWebKey, usages: &[KeyUsage]) -> Result<JsonWebKey, Error> {
    AesGcmKey::import_jwk(key, Extractability::Extractable, usages)?.export_jwk()
}
fn hmac(key: &JsonWebKey) -> Result<JsonWebKey, Error> {
    HmacKey::import_jwk(key, HashAlgorithm::Sha256, Extractability::Extractable, &[KeyUsage::Sign])?.export_jwk()
}
fn main() {
    let mut key = base();
    key.alg = Some("A128GCM".into()); key.key_use = Some("enc".into()); key.key_ops = Some(vec!["encrypt".into()]); key.ext = Some(true);
    output("aes_ok", aes(&key, &[KeyUsage::Encrypt]));
    output("aes_missing", aes(&JsonWebKey::default(), &[KeyUsage::Encrypt]));
    let mut key = base(); key.kty = Some("RSA".into()); output("aes_bad_kty", aes(&key, &[KeyUsage::Encrypt]));
    let mut key = base(); key.alg = Some("A256GCM".into()); output("aes_bad_alg", aes(&key, &[KeyUsage::Encrypt]));
    let mut key = base(); key.key_use = Some("sig".into()); output("aes_bad_use", aes(&key, &[KeyUsage::Encrypt])); output("aes_use_empty", aes(&key, &[]));
    let mut key = base(); key.key_ops = Some(vec!["decrypt".into()]); output("aes_bad_ops", aes(&key, &[KeyUsage::Encrypt]));
    key.key_ops = Some(vec!["encrypt".into(), "sign".into()]); output("aes_ops_extra", aes(&key, &[KeyUsage::Encrypt]));
    key.key_ops = Some(vec!["encrypt".into(), "encrypt".into()]); output("aes_ops_duplicate", aes(&key, &[KeyUsage::Encrypt]));
    let mut key = base(); key.ext = Some(false); output("aes_ext", aes(&key, &[KeyUsage::Encrypt]));
    let key = JsonWebKey { kty: Some("wrong".into()), ..Default::default() }; output("aes_invalid_usage", aes(&key, &[KeyUsage::Sign])); output("aes_empty_usage", aes(&key, &[]));
    let mut key = base(); key.k = Some("AAAAAAAAAAAAAAAAAAAAAA==".into()); output("aes_padding", aes(&key, &[KeyUsage::Encrypt]));
    key.k = Some("+++++++++++++++++++++w".into()); output("aes_plus", aes(&key, &[KeyUsage::Encrypt]));
    key.k = Some("AAAAAAAAAAAAAAAAAAAAAB".into()); output("aes_noncanonical", aes(&key, &[KeyUsage::Encrypt]));
    let mut key = base(); key.alg = Some("HS256".into()); key.key_use = Some("sig".into()); key.key_ops = Some(vec!["sign".into()]); key.ext = Some(true); output("hmac_ok", hmac(&key));
    let mut key = base(); key.alg = Some("HS384".into()); output("hmac_bad_alg", hmac(&key));
    let mut key = base(); key.key_use = Some("enc".into()); output("hmac_bad_use", hmac(&key));
    let mut key = base(); key.k = Some("".into()); output("hmac_empty", hmac(&key));
}
