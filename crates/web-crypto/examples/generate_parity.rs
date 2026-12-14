use web_crypto::{AesGcmKey, Error, Extractability, HashAlgorithm, HmacKey, KeyUsage, get_random_values};

fn usages(usages: &[KeyUsage]) -> String {
    usages.iter().map(|usage| match usage {
        KeyUsage::Encrypt => "encrypt", KeyUsage::Decrypt => "decrypt", KeyUsage::WrapKey => "wrapKey", KeyUsage::UnwrapKey => "unwrapKey",
        KeyUsage::Sign => "sign", KeyUsage::Verify => "verify", _ => unreachable!(),
    }).collect::<Vec<_>>().join(",")
}
fn bytes(result: Result<Vec<u8>, Error>) -> String {
    match result { Ok(bytes) => bytes.len().to_string(), Err(error) => error.name().to_string() }
}
fn aes(name: &str, length: u16, extractable: Extractability, requested: &[KeyUsage]) {
    match AesGcmKey::generate(length, extractable, requested) {
        Ok(key) => println!("{name}=secret|AES-GCM|{}||{}|{}|{}", key.length_bits(), extractable == Extractability::Extractable, usages(key.usages()), bytes(key.export_raw())),
        Err(error) => println!("{name}={}", error.name()),
    }
}
fn hmac(name: &str, hash: HashAlgorithm, length: Option<u32>, extractable: Extractability, requested: &[KeyUsage]) {
    match HmacKey::generate(hash, length, extractable, requested) {
        Ok(key) => println!("{name}=secret|HMAC|{}|{}|{}|{}|{}", key.length_bits(), match hash { HashAlgorithm::Sha1 => "SHA-1", HashAlgorithm::Sha256 => "SHA-256", HashAlgorithm::Sha384 => "SHA-384", HashAlgorithm::Sha512 => "SHA-512" }, extractable == Extractability::Extractable, usages(key.usages()), bytes(key.export_raw())),
        Err(error) => println!("{name}={}", error.name()),
    }
}
fn main() {
    use Extractability::{Extractable as Yes, NonExtractable as No};
    use KeyUsage::{Encrypt, Decrypt, Sign, Verify};
    aes("aes128", 128, Yes, &[Encrypt, Decrypt]);
    aes("aes256", 256, No, &[Encrypt]);
    aes("aes192", 192, Yes, &[Encrypt]);
    aes("aes_bad", 127, Yes, &[Encrypt]);
    aes("aes_bad_usage", 127, Yes, &[Sign]);
    aes("aes_empty", 128, Yes, &[]);
    aes("aes_empty_bad", 127, Yes, &[]);
    aes("aes_order", 128, Yes, &[Decrypt, Encrypt, Decrypt]);
    hmac("hmac256", HashAlgorithm::Sha256, None, Yes, &[Sign, Verify]);
    hmac("hmac384", HashAlgorithm::Sha384, None, Yes, &[Sign]);
    hmac("hmac512", HashAlgorithm::Sha512, None, No, &[Verify]);
    hmac("hmac8", HashAlgorithm::Sha256, Some(8), Yes, &[Sign]);
    hmac("hmac9", HashAlgorithm::Sha256, Some(9), Yes, &[Sign]);
    hmac("hmac0", HashAlgorithm::Sha256, Some(0), Yes, &[Sign]);
    hmac("hmac_bad_usage", HashAlgorithm::Sha256, Some(0), Yes, &[Encrypt]);
    hmac("hmac_empty", HashAlgorithm::Sha256, None, Yes, &[]);
    hmac("hmac_empty_bad", HashAlgorithm::Sha256, Some(0), Yes, &[]);
    hmac("hmac_order", HashAlgorithm::Sha256, None, Yes, &[Verify, Sign, Verify]);
    let partial = HmacKey::generate(HashAlgorithm::Sha256, Some(9), Yes, &[Sign]).unwrap().export_raw().unwrap();
    println!("hmac9_mask={}", partial[1] & 127 == 0);
    for size in [0, 65536, 65537] {
        let result = get_random_values(&mut vec![0; size]);
        println!("random{size}={}", match result { Ok(()) => "ok".to_string(), Err(error) => error.name().to_string() });
    }
}
