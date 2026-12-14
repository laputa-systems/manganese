use web_crypto::{CipherParameters, CryptoKey, DerivedKeyAlgorithm, Error, ExportedKey, Extractability, HashAlgorithm, JsonWebKey,
    KeyFormat, KeyUsage, Pbkdf2Hash, Pbkdf2Key, Pbkdf2Parameters, SignatureAlgorithm, encrypt, export_key, sign};
fn hex(bytes: &[u8]) -> String { bytes.iter().map(|byte| format!("{byte:02x}")).collect() }
fn output<T: std::fmt::Display>(name: &str, result: Result<T, Error>) {
    match result { Ok(value) => println!("{name}={value}"), Err(error) => println!("{name}={}", error.name()) }
}
fn raw(key: CryptoKey) -> Result<String, Error> {
    let ExportedKey::Bytes(bytes) = export_key(KeyFormat::Raw, &key)? else { unreachable!("raw export yields bytes") };
    Ok(hex(&bytes))
}
fn jwk(key: CryptoKey) -> Result<JsonWebKey, Error> {
    let ExportedKey::Jwk(jwk) = export_key(KeyFormat::Jwk, &key)? else { unreachable!("JWK export yields a JWK") };
    Ok(jwk)
}
fn main() {
    let key = Pbkdf2Key::import_raw(b"password", Extractability::NonExtractable, &[KeyUsage::DeriveBits]).unwrap();
    for (name, hash) in [("SHA-1", Pbkdf2Hash::Sha1), ("SHA-256", Pbkdf2Hash::Sha256), ("SHA-384", Pbkdf2Hash::Sha384), ("SHA-512", Pbkdf2Hash::Sha512)] {
        for iterations in [1, 2, 4096] {
            output(&format!("{name}-{iterations}"), key.derive_bits(Pbkdf2Parameters { hash, salt: b"salt", iterations }, Some(256)).map(|v| hex(&v)));
        }
    }
    let derive = |iterations, length, salt: &[u8]| key.derive_bits(Pbkdf2Parameters { hash: Pbkdf2Hash::Sha256, salt, iterations }, length).map(|v| hex(&v));
    output("multiblock", derive(2, Some(520), b"salt"));
    output("empty_salt", derive(1, Some(128), b""));
    output("zero_iterations", derive(0, Some(128), b"salt"));
    output("zero_length", derive(1, Some(0), b"salt"));
    output("odd_length", derive(1, Some(7), b"salt"));
    output("null_length", derive(1, None, b"salt"));
    output("invalid_usage", Pbkdf2Key::import_raw(b"password", Extractability::NonExtractable, &[KeyUsage::Sign]).map(|_| "unexpected"));
    output("empty_usage", Pbkdf2Key::import_raw(b"password", Extractability::NonExtractable, &[]).map(|_| "unexpected"));
    output("extractable", Pbkdf2Key::import_raw(b"password", Extractability::Extractable, &[KeyUsage::DeriveBits]).map(|_| "unexpected"));
    let empty = Pbkdf2Key::import_raw(b"", Extractability::NonExtractable, &[KeyUsage::DeriveBits]).unwrap();
    let once = Pbkdf2Parameters { hash: Pbkdf2Hash::Sha256, salt: b"salt", iterations: 1 };
    output("empty_password", empty.derive_bits(once, Some(128)).map(|v| hex(&v)));
    let derive_key = Pbkdf2Key::import_raw(b"password", Extractability::NonExtractable, &[KeyUsage::DeriveKey]).unwrap();
    output("wrong_usage", derive_key.derive_bits(once, Some(128)).map(|v| hex(&v)));
    output("export", key.export_raw().map(|v| hex(&v)));
    use DerivedKeyAlgorithm::{AesCbc, AesGcm};
    let hmac = |hash, length_bits| DerivedKeyAlgorithm::Hmac { hash, length_bits };
    let encrypting = |key: &Pbkdf2Key, params, algorithm, extractable| key.derive_key(params, algorithm, extractable, &[KeyUsage::Encrypt]);
    let signing = |params, algorithm, extractable| derive_key.derive_key(params, algorithm, extractable, &[KeyUsage::Sign]);
    for (name, hash) in [("SHA-1", Pbkdf2Hash::Sha1), ("SHA-256", Pbkdf2Hash::Sha256), ("SHA-384", Pbkdf2Hash::Sha384), ("SHA-512", Pbkdf2Hash::Sha512)] {
        let params = Pbkdf2Parameters { hash, salt: b"salt", iterations: 2 };
        for length in [128, 256] {
            output(&format!("key-{name}-AES-GCM-{length}"), encrypting(&derive_key, params, AesGcm(length), Extractability::Extractable).and_then(raw));
            output(&format!("key-{name}-AES-CBC-{length}"), encrypting(&derive_key, params, AesCbc(length), Extractability::Extractable).and_then(raw));
        }
        for (target, hash) in [("SHA-1", HashAlgorithm::Sha1), ("SHA-256", HashAlgorithm::Sha256), ("SHA-384", HashAlgorithm::Sha384), ("SHA-512", HashAlgorithm::Sha512)] {
            output(&format!("key-{name}-HMAC-{target}"), signing(params, hmac(hash, None), Extractability::Extractable).and_then(raw));
        }
    }
    let params = Pbkdf2Parameters { hash: Pbkdf2Hash::Sha1, salt: b"salt", iterations: 2 };
    for length in [0, 7, 8, 9, 128] {
        output(&format!("key-hmac-length-{length}"), signing(params, hmac(HashAlgorithm::Sha256, Some(length)), Extractability::Extractable).and_then(raw));
    }
    let gcm = |key: &Pbkdf2Key, length, extractable| encrypting(key, params, AesGcm(length), extractable);
    output("key-wrong-usage", gcm(&key, 128, Extractability::Extractable).map(|_| "unexpected"));
    output("key-invalid-usage", derive_key.derive_key(params, AesGcm(128), Extractability::Extractable, &[KeyUsage::Sign]).map(|_| "unexpected"));
    output("key-empty-usage", derive_key.derive_key(params, AesGcm(128), Extractability::Extractable, &[]).map(|_| "unexpected"));
    output("key-invalid-length", gcm(&derive_key, 64, Extractability::Extractable).map(|_| "unexpected"));
    output("key-AES-GCM-192", gcm(&derive_key, 192, Extractability::Extractable).and_then(raw));
    output("key-AES-CBC-192", encrypting(&derive_key, params, AesCbc(192), Extractability::Extractable).and_then(raw));
    let sha1 = hmac(HashAlgorithm::Sha1, Some(128));
    output("key-nonextractable", signing(params, sha1, Extractability::NonExtractable).and_then(raw));
    output("key-hmac-sha1-alg", signing(params, sha1, Extractability::Extractable).and_then(jwk)
        .map(|jwk| jwk.string("alg").expect("an HMAC JWK names its algorithm").to_string()));
    let gcm_parameters = CipherParameters::AesGcm { iv: &[0; 12], additional_data: &[], tag_length: Some(128) };
    output("key-aes-gcm-encrypt", gcm(&derive_key, 128, Extractability::NonExtractable)
        .and_then(|key| encrypt(gcm_parameters, &key, b"message")).map(|v| hex(&v)));
    output("key-aes-cbc-encrypt", encrypting(&derive_key, params, AesCbc(128), Extractability::NonExtractable)
        .and_then(|key| encrypt(CipherParameters::AesCbc { iv: &[0; 16] }, &key, b"message")).map(|v| hex(&v)));
    output("key-hmac-sha1-sign", signing(params, sha1, Extractability::NonExtractable)
        .and_then(|key| sign(SignatureAlgorithm::Hmac, &key, b"message")).map(|v| hex(&v)));
}
