use web_crypto::{Error, Extractability, KeyUsage, Pbkdf2Hash, Pbkdf2Key};
fn hex(bytes: &[u8]) -> String { bytes.iter().map(|byte| format!("{byte:02x}")).collect() }
fn output<T: std::fmt::Display>(name: &str, result: Result<T, Error>) {
    match result { Ok(value) => println!("{name}={value}"), Err(error) => println!("{name}={error:?}Error") }
}
fn main() {
    let key = Pbkdf2Key::import_raw(b"password", Extractability::NonExtractable, &[KeyUsage::DeriveBits]).unwrap();
    for (name, hash) in [("SHA-256", Pbkdf2Hash::Sha256), ("SHA-384", Pbkdf2Hash::Sha384), ("SHA-512", Pbkdf2Hash::Sha512)] {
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
}
