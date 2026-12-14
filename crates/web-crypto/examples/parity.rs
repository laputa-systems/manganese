use web_crypto::{AesGcmKey, Error, Extractability, HashAlgorithm, HkdfKey, HkdfParameters, HmacKey, KeyUsage, digest};

fn output(name: &str, bytes: &[u8]) {
    print!("{name}=");
    for byte in bytes { print!("{byte:02x}"); }
    println!();
}

fn main() -> Result<(), Error> {
    for (name, hash) in [("sha256", HashAlgorithm::Sha256), ("sha384", HashAlgorithm::Sha384), ("sha512", HashAlgorithm::Sha512)] {
        output(name, &digest(hash, b"abc"));
    }
    let hmac = HmacKey::import_raw(&[0x0b; 20], HashAlgorithm::Sha256, Extractability::NonExtractable, &[KeyUsage::Sign, KeyUsage::Verify])?;
    let signature = hmac.sign(b"Hi There")?;
    output("hmac", &signature);
    println!("hmac_verify={}", hmac.verify(&signature, b"Hi There")?);
    println!("hmac_reject={}", hmac.verify(&signature, b"wrong")?);
    for (name, key) in [("aes128", vec![0; 16]), ("aes256", vec![0; 32])] {
        let aes = AesGcmKey::import_raw(&key, Extractability::NonExtractable, &[KeyUsage::Encrypt, KeyUsage::Decrypt])?;
        let ciphertext = aes.encrypt(&[0; 12], &[], 128, &[0; 16])?;
        output(name, &ciphertext);
        output(&format!("{name}_decrypt"), &aes.decrypt(&[0; 12], &[], 128, &ciphertext)?);
        let mut altered = ciphertext;
        altered[0] ^= 1;
        println!("{name}_tamper={}", match aes.decrypt(&[0; 12], &[], 128, &altered) {
            Err(Error::Operation) => "OperationError",
            _ => "unexpected",
        });
    }
    let aes = AesGcmKey::import_raw(&[0; 32], Extractability::NonExtractable, &[KeyUsage::Encrypt, KeyUsage::Decrypt])?;
    let ciphertext = aes.encrypt(&[0; 12], b"header", 128, b"message")?;
    output("aes_aad", &ciphertext);
    output("aes_aad_decrypt", &aes.decrypt(&[0; 12], b"header", 128, &ciphertext)?);
    let hkdf = HkdfKey::import_raw(&[0x0b; 22], Extractability::NonExtractable, &[KeyUsage::DeriveBits])?;
    let parameters = HkdfParameters { hash: HashAlgorithm::Sha256, salt: &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12],
        info: &[0xf0, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9] };
    output("hkdf", &hkdf.derive_bits(parameters, Some(336))?);
    Ok(())
}
