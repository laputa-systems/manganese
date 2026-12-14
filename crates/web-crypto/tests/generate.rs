use web_crypto::{AesGcmKey, Error, Extractability, HashAlgorithm, HmacKey, KeyUsage, get_random_values};

#[test]
fn aes_generation_preserves_restrictions_and_validates_parameters() {
    let key = AesGcmKey::generate(128, Extractability::Extractable, &[KeyUsage::Decrypt, KeyUsage::Encrypt, KeyUsage::Decrypt]).unwrap();
    assert_eq!(key.length_bits(), 128);
    assert_eq!(key.usages(), &[KeyUsage::Encrypt, KeyUsage::Decrypt]);
    assert_eq!(key.export_raw().unwrap().len(), 16);
    let key = AesGcmKey::generate(256, Extractability::NonExtractable, &[KeyUsage::Encrypt]).unwrap();
    assert_eq!(key.export_raw(), Err(Error::NotExtractable));
    assert_eq!(key.decrypt(&[0; 12], &[], 128, &[]), Err(Error::UsageNotPermitted));
    assert!(matches!(AesGcmKey::generate(127, Extractability::Extractable, &[KeyUsage::Encrypt]), Err(Error::AesKeyLength)));
    assert!(matches!(AesGcmKey::generate(192, Extractability::Extractable, &[KeyUsage::Encrypt]), Err(Error::Aes192Unsupported)));
    assert!(matches!(AesGcmKey::generate(127, Extractability::Extractable, &[KeyUsage::Sign]), Err(Error::UsagesNotPermitted)));
    assert!(matches!(AesGcmKey::generate(128, Extractability::Extractable, &[]), Err(Error::EmptyUsages)));
}

#[test]
fn hmac_generation_uses_hash_block_size_and_masks_partial_bytes() {
    for (hash, bits) in [(HashAlgorithm::Sha256, 512), (HashAlgorithm::Sha384, 1024), (HashAlgorithm::Sha512, 1024)] {
        let key = HmacKey::generate(hash, None, Extractability::Extractable, &[KeyUsage::Verify, KeyUsage::Sign, KeyUsage::Verify]).unwrap();
        assert_eq!(key.length_bits(), bits);
        assert_eq!(key.usages(), &[KeyUsage::Sign, KeyUsage::Verify]);
        assert_eq!(key.export_raw().unwrap().len(), bits as usize / 8);
        let signature = key.sign(b"message").unwrap();
        assert!(key.verify(&signature, b"message").unwrap());
    }
    let key = HmacKey::generate(HashAlgorithm::Sha256, Some(9), Extractability::Extractable, &[KeyUsage::Sign]).unwrap();
    assert_eq!(key.length_bits(), 9);
    let bytes = key.export_raw().unwrap();
    assert_eq!(bytes.len(), 2);
    assert_eq!(bytes[1] & 0x7f, 0);
    let key = HmacKey::generate(HashAlgorithm::Sha512, None, Extractability::NonExtractable, &[KeyUsage::Verify]).unwrap();
    assert_eq!(key.export_raw(), Err(Error::NotExtractable));
    assert_eq!(key.sign(b"message"), Err(Error::UsageNotPermitted));
    assert!(matches!(HmacKey::generate(HashAlgorithm::Sha256, Some(0), Extractability::Extractable, &[KeyUsage::Sign]), Err(Error::HmacGenerateLengthZero)));
    assert!(matches!(HmacKey::generate(HashAlgorithm::Sha256, Some(0), Extractability::Extractable, &[KeyUsage::Encrypt]), Err(Error::UsagesNotPermitted)));
    assert!(matches!(HmacKey::generate(HashAlgorithm::Sha256, None, Extractability::Extractable, &[]), Err(Error::EmptyUsages)));
}

#[test]
fn random_values_enforce_web_crypto_byte_quota() {
    assert_eq!(get_random_values(&mut []), Ok(()));
    assert_eq!(get_random_values(&mut [0; 65536]), Ok(()));
    let mut too_large = [0; 65537];
    assert_eq!(get_random_values(&mut too_large), Err(Error::QuotaExceeded { length: 65537 }));
    assert!(too_large.iter().all(|byte| *byte == 0));
}
