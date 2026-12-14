use web_crypto::{AesGcmKey, Error, Extractability, HashAlgorithm, HmacKey, JsonWebKey, KeyUsage};

fn base() -> JsonWebKey {
    let mut key = JsonWebKey::default();
    key.set_string("kty", "oct");
    key.set_string("k", "AAAAAAAAAAAAAAAAAAAAAA");
    key
}
fn output(name: &str, result: Result<JsonWebKey, Error>) {
    match result {
        Ok(key) => println!("{name}={}", String::from_utf8(key.to_json()).expect("JSON is UTF-8")),
        Err(error) => println!("{name}={}", error.name()),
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
    key.set_string("alg", "A128GCM"); key.set_string("use", "enc"); key.set_strings("key_ops", ["encrypt"]); key.set_bool("ext", true);
    output("aes_ok", aes(&key, &[KeyUsage::Encrypt]));
    output("aes_missing", aes(&JsonWebKey::default(), &[KeyUsage::Encrypt]));
    let mut key = base(); key.set_string("kty", "RSA"); output("aes_bad_kty", aes(&key, &[KeyUsage::Encrypt]));
    let mut key = base(); key.set_string("alg", "A256GCM"); output("aes_bad_alg", aes(&key, &[KeyUsage::Encrypt]));
    let mut key = base(); key.set_string("use", "sig"); output("aes_bad_use", aes(&key, &[KeyUsage::Encrypt])); output("aes_use_empty", aes(&key, &[]));
    let mut key = base(); key.set_strings("key_ops", ["decrypt"]); output("aes_bad_ops", aes(&key, &[KeyUsage::Encrypt]));
    key.set_strings("key_ops", ["encrypt", "sign"]); output("aes_ops_extra", aes(&key, &[KeyUsage::Encrypt]));
    key.set_strings("key_ops", ["encrypt", "encrypt"]); output("aes_ops_duplicate", aes(&key, &[KeyUsage::Encrypt]));
    let mut key = base(); key.set_bool("ext", false); output("aes_ext", aes(&key, &[KeyUsage::Encrypt]));
    let mut key = JsonWebKey::default(); key.set_string("kty", "wrong"); output("aes_invalid_usage", aes(&key, &[KeyUsage::Sign])); output("aes_empty_usage", aes(&key, &[]));
    let mut key = base(); key.set_string("k", "AAAAAAAAAAAAAAAAAAAAAA=="); output("aes_padding", aes(&key, &[KeyUsage::Encrypt]));
    key.set_string("k", "+++++++++++++++++++++w"); output("aes_plus", aes(&key, &[KeyUsage::Encrypt]));
    key.set_string("k", "AAAAAAAAAAAAAAAAAAAAAB"); output("aes_noncanonical", aes(&key, &[KeyUsage::Encrypt]));
    let mut key = base(); key.set_string("alg", "HS256"); key.set_string("use", "sig"); key.set_strings("key_ops", ["sign"]); key.set_bool("ext", true); output("hmac_ok", hmac(&key));
    let mut key = base(); key.set_string("alg", "HS384"); output("hmac_bad_alg", hmac(&key));
    let mut key = base(); key.set_string("use", "enc"); output("hmac_bad_use", hmac(&key));
    let mut key = base(); key.set_string("k", ""); output("hmac_empty", hmac(&key));
}
