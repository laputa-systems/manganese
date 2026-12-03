use web_crypto::{Error, Extractability, HashAlgorithm, KeyUsage, Pbkdf2Hash, Pbkdf2Key, Pbkdf2Parameters};
fn hex(bytes: &[u8]) -> String { bytes.iter().map(|byte| format!("{byte:02x}")).collect() }
fn output<T: std::fmt::Display>(name: &str, result: Result<T, Error>) {
    match result { Ok(value) => println!("{name}={value}"), Err(Error::Unsupported) => println!("{name}=NotSupportedError"), Err(error) => println!("{name}={error:?}Error") }
}
fn main() {
    let key = Pbkdf2Key::import_raw(b"password", Extractability::NonExtractable, &[KeyUsage::DeriveBits]).unwrap();
    for (name, hash) in [("SHA-1", Pbkdf2Hash::Sha1), ("SHA-256", Pbkdf2Hash::Sha256), ("SHA-384", Pbkdf2Hash::Sha384), ("SHA-512", Pbkdf2Hash::Sha512)] {
        for iterations in [1, 2, 4096] {
            output(&format!("{name}-{iterations}"), key.derive_bits(hash, b"salt", iterations, Some(256)).map(|v| hex(&v)));
        }
    }
    let derive = |iterations, length, salt: &[u8]| key.derive_bits(Pbkdf2Hash::Sha256, salt, iterations, length).map(|v| hex(&v));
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
    output("empty_password", empty.derive_bits(Pbkdf2Hash::Sha256, b"salt", 1, Some(128)).map(|v| hex(&v)));
    let derive_key = Pbkdf2Key::import_raw(b"password", Extractability::NonExtractable, &[KeyUsage::DeriveKey]).unwrap();
    output("wrong_usage", derive_key.derive_bits(Pbkdf2Hash::Sha256, b"salt", 1, Some(128)).map(|v| hex(&v)));
    output("export", key.export_raw().map(|v| hex(&v)));
    for (name, hash) in [("SHA-1", Pbkdf2Hash::Sha1), ("SHA-256", Pbkdf2Hash::Sha256), ("SHA-384", Pbkdf2Hash::Sha384), ("SHA-512", Pbkdf2Hash::Sha512)] {
        let params = Pbkdf2Parameters { hash, salt: b"salt", iterations: 2 };
        for length in [128, 256] {
            output(&format!("key-{name}-AES-GCM-{length}"), derive_key.derive_aes_gcm(params, length, Extractability::Extractable, &[KeyUsage::Encrypt]).and_then(|key| key.export_raw()).map(|v| hex(&v)));
            output(&format!("key-{name}-AES-CBC-{length}"), derive_key.derive_aes_cbc(params, length, Extractability::Extractable, &[KeyUsage::Encrypt]).and_then(|key| key.export_raw()).map(|v| hex(&v)));
        }
        for (target, hash) in [("SHA-1", HashAlgorithm::Sha1), ("SHA-256", HashAlgorithm::Sha256), ("SHA-384", HashAlgorithm::Sha384), ("SHA-512", HashAlgorithm::Sha512)] {
            output(&format!("key-{name}-HMAC-{target}"), derive_key.derive_hmac(params, hash, None, Extractability::Extractable, &[KeyUsage::Sign]).and_then(|key| key.export_raw()).map(|v| hex(&v)));
        }
    }
    let params = Pbkdf2Parameters { hash: Pbkdf2Hash::Sha1, salt: b"salt", iterations: 2 };
    for length in [0, 7, 8, 9, 128] {
        output(&format!("key-hmac-length-{length}"), derive_key.derive_hmac(params, HashAlgorithm::Sha256, Some(length), Extractability::Extractable, &[KeyUsage::Sign]).and_then(|key| key.export_raw()).map(|v| hex(&v)));
    }
    output("key-wrong-usage", key.derive_aes_gcm(params, 128, Extractability::Extractable, &[KeyUsage::Encrypt]).map(|_| "unexpected"));
    output("key-invalid-usage", derive_key.derive_aes_gcm(params, 128, Extractability::Extractable, &[KeyUsage::Sign]).map(|_| "unexpected"));
    output("key-empty-usage", derive_key.derive_aes_gcm(params, 128, Extractability::Extractable, &[]).map(|_| "unexpected"));
    output("key-invalid-length", derive_key.derive_aes_gcm(params, 64, Extractability::Extractable, &[KeyUsage::Encrypt]).map(|_| "unexpected"));
    output("key-AES-GCM-192", derive_key.derive_aes_gcm(params, 192, Extractability::Extractable, &[KeyUsage::Encrypt]).and_then(|key| key.export_raw()).map(|v| hex(&v)));
    output("key-AES-CBC-192", derive_key.derive_aes_cbc(params, 192, Extractability::Extractable, &[KeyUsage::Encrypt]).and_then(|key| key.export_raw()).map(|v| hex(&v)));
    output("key-nonextractable", derive_key.derive_hmac(params, HashAlgorithm::Sha1, Some(128), Extractability::NonExtractable, &[KeyUsage::Sign]).and_then(|key| key.export_raw()).map(|v| hex(&v)));
    output("key-hmac-sha1-alg", derive_key.derive_hmac(params, HashAlgorithm::Sha1, Some(128), Extractability::Extractable, &[KeyUsage::Sign]).and_then(|key| key.export_jwk()).map(|jwk| jwk.alg.unwrap()));
    output("key-aes-gcm-encrypt", derive_key.derive_aes_gcm(params, 128, Extractability::NonExtractable, &[KeyUsage::Encrypt]).and_then(|key| key.encrypt(&[0; 12], &[], 128, b"message")).map(|v| hex(&v)));
    output("key-aes-cbc-encrypt", derive_key.derive_aes_cbc(params, 128, Extractability::NonExtractable, &[KeyUsage::Encrypt]).and_then(|key| key.encrypt(&[0; 16], b"message")).map(|v| hex(&v)));
    output("key-hmac-sha1-sign", derive_key.derive_hmac(params, HashAlgorithm::Sha1, Some(128), Extractability::NonExtractable, &[KeyUsage::Sign]).and_then(|key| key.sign(b"message")).map(|v| hex(&v)));
}
