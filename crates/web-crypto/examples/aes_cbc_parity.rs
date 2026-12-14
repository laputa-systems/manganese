use web_crypto::{AesCbcKey, Error, Extractability, JsonWebKey, KeyUsage};
fn output<T: std::fmt::Display>(name: &str, value: Result<T, Error>) {
    match value { Ok(value) => println!("{name}={value}"), Err(error) => println!("{name}={}", error.name()) }
}
fn hex(bytes: &[u8]) -> String { bytes.iter().map(|byte| format!("{byte:02x}")).collect() }
fn main() {
    let usages = [KeyUsage::Encrypt, KeyUsage::Decrypt];
    for bits in [128, 192, 256] {
        let bytes = vec![0; bits / 8];
        output(&format!("import{bits}"), AesCbcKey::import_raw(&bytes, Extractability::Extractable, &usages).map(|key| key.length_bits()));
        output(&format!("generate{bits}"), AesCbcKey::generate(bits as u16, Extractability::Extractable, &usages).map(|key| key.length_bits()));
        output(&format!("cipher{bits}"), AesCbcKey::import_raw(&bytes, Extractability::Extractable, &usages).and_then(|key| key.encrypt(&[0; 16], &[0; 16])).map(|v| hex(&v)));
    }
    let key = AesCbcKey::import_raw(&[0; 16], Extractability::Extractable, &usages).unwrap();
    let cipher = key.encrypt(&[0; 16], &[0; 16]).unwrap();
    output("decrypt", key.decrypt(&[0; 16], &cipher).map(|v| hex(&v)));
    output("empty", key.encrypt(&[0; 16], &[]).map(|v| hex(&v)));
    output("bad_iv_encrypt", key.encrypt(&[0; 15], &[]).map(|v| hex(&v)));
    output("bad_iv_decrypt", key.decrypt(&[0; 17], &cipher).map(|v| hex(&v)));
    output("empty_cipher", key.decrypt(&[0; 16], &[]).map(|v| hex(&v)));
    output("short_cipher", key.decrypt(&[0; 16], &[0; 31]).map(|v| hex(&v)));
    let mut broken = cipher; broken[15] ^= 1;
    output("bad_padding", key.decrypt(&[0; 16], &broken).map(|v| hex(&v)));
    output("bad_key_length", AesCbcKey::import_raw(&[0; 15], Extractability::Extractable, &[KeyUsage::Encrypt]).map(|_| "unexpected"));
    output("bad_usage", AesCbcKey::import_raw(&[0; 16], Extractability::Extractable, &[KeyUsage::Sign]).map(|_| "unexpected"));
    output("empty_usage", AesCbcKey::import_raw(&[0; 16], Extractability::Extractable, &[]).map(|_| "unexpected"));
    let mut jwk = JsonWebKey::default();
    jwk.set_string("kty", "oct"); jwk.set_string("k", "AAAAAAAAAAAAAAAAAAAAAA"); jwk.set_string("alg", "A128CBC");
    jwk.set_strings("key_ops", ["encrypt"]); jwk.set_bool("ext", true);
    let import = |j: &JsonWebKey| AesCbcKey::import_jwk(j, Extractability::Extractable, &[KeyUsage::Encrypt]);
    let exported = import(&jwk).unwrap().export_jwk().unwrap();
    println!("jwk_export={}", String::from_utf8(exported.to_json()).expect("JSON is UTF-8"));
    jwk.set_string("alg", "A128GCM"); output("jwk_bad_alg", import(&jwk).map(|_| "unexpected"));
    jwk.set_string("alg", "A128CBC"); jwk.set_strings("key_ops", ["decrypt"]); output("jwk_bad_ops", import(&jwk).map(|_| "unexpected"));
    jwk.set_strings("key_ops", ["encrypt"]); jwk.set_bool("ext", false); output("jwk_bad_ext", import(&jwk).map(|_| "unexpected"));
    let hidden = AesCbcKey::generate(256, Extractability::NonExtractable, &[KeyUsage::Decrypt]).unwrap();
    output("hidden_export", hidden.export_jwk().map(|_| "unexpected"));
    output("wrong_usage", hidden.encrypt(&[0; 16], &[]).map(|v| hex(&v)));
}
