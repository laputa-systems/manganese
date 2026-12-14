use web_crypto::{AesGcmKey, Error, Extractability, HashAlgorithm, HmacKey, KeyUsage, digest};

fn hex(s: &str) -> Vec<u8> {
    s.as_bytes().as_chunks::<2>().0.iter().map(|pair| {
        let digit = |x: u8| match x { b'0'..=b'9' => x - b'0', b'a'..=b'f' => x - b'a' + 10, _ => panic!() };
        digit(pair[0]) * 16 + digit(pair[1])
    }).collect()
}

#[test]
fn sha2_known_answers() {
    assert_eq!(digest(HashAlgorithm::Sha256, b"abc"), hex("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"));
    assert_eq!(digest(HashAlgorithm::Sha384, b"abc"), hex("cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7"));
    assert_eq!(digest(HashAlgorithm::Sha512, b"abc"), hex("ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"));
}

#[test]
fn gcm_nist_vector_and_authentication() {
    let key = AesGcmKey::import_raw(&[0; 16], Extractability::Extractable, &[KeyUsage::Encrypt, KeyUsage::Decrypt]).unwrap();
    let result = key.encrypt(&[0; 12], &[], 128, &[0; 16]).unwrap();
    assert_eq!(result, hex("0388dace60b6a392f328c2b971b2fe78ab6e47d42cec13bdf53a67b21257bddf"));
    assert_eq!(key.decrypt(&[0; 12], &[], 128, &result).unwrap(), [0; 16]);
    let mut bad = result.clone();
    bad[0] ^= 1;
    assert_eq!(key.decrypt(&[0; 12], &[], 128, &bad), Err(Error::Operation));
    assert_eq!(key.decrypt(&[0; 12], b"wrong aad", 128, &result), Err(Error::Operation));
    assert_eq!(key.decrypt(&[1; 12], &[], 128, &result), Err(Error::Operation));
    assert_eq!(key.decrypt(&[0; 12], &[], 128, &[0; 15]), Err(Error::DataTooSmall));
}

#[test]
fn gcm_aad_and_long_key_known_answer() {
    let key = AesGcmKey::import_raw(&[0; 32], Extractability::NonExtractable, &[KeyUsage::Encrypt, KeyUsage::Decrypt]).unwrap();
    let data = key.encrypt(&[0; 12], &[], 128, &[0; 16]).unwrap();
    assert_eq!(data, hex("cea7403d4d606b6e074ec5d3baf39d18d0d1c8a799996bf0265b98b5d48ab919"));
    let with_aad = key.encrypt(&[0; 12], b"header", 128, b"message").unwrap();
    assert_eq!(key.decrypt(&[0; 12], b"header", 128, &with_aad).unwrap(), b"message");
    assert_eq!(key.export_raw(), Err(Error::NotExtractable));
}

#[test]
fn usage_and_capability_errors_are_distinct() {
    assert!(matches!(AesGcmKey::import_raw(&[0; 15], Extractability::Extractable, &[KeyUsage::Encrypt]), Err(Error::AesImportKeyLength)));
    assert!(matches!(AesGcmKey::import_raw(&[0; 24], Extractability::Extractable, &[KeyUsage::Encrypt]), Err(Error::Aes192Unsupported)));
    assert!(matches!(AesGcmKey::import_raw(&[0; 16], Extractability::Extractable, &[KeyUsage::Sign]), Err(Error::UsagesNotPermitted)));
    assert!(matches!(AesGcmKey::import_raw(&[0; 16], Extractability::Extractable, &[]), Err(Error::EmptyUsages)));
    let key = AesGcmKey::import_raw(&[0; 16], Extractability::Extractable, &[KeyUsage::Encrypt]).unwrap();
    assert_eq!(key.export_raw().unwrap(), [0; 16]);
    assert_eq!(key.decrypt(&[0; 12], &[], 128, &[]), Err(Error::UsageNotPermitted));
    assert_eq!(key.encrypt(&[0; 12], &[], 127, &[]), Err(Error::AesGcmTagLength));
    assert_eq!(key.encrypt(&[0; 12], &[], 96, &[]).unwrap(), hex("58e2fccefa7e3061367f1d57"));
    assert_eq!(key.encrypt(&[], &[], 128, &[]), Err(Error::Operation));
}

#[test]
fn gcm_nist_nonstandard_iv_and_truncated_tag() {
    let key = AesGcmKey::import_raw(&hex("feffe9928665731c6d6a8f9467308308"), Extractability::Extractable,
        &[KeyUsage::Encrypt, KeyUsage::Decrypt]).unwrap();
    let iv = hex("cafebabefacedbad");
    let aad = hex("feedfacedeadbeeffeedfacedeadbeefabaddad2");
    let message = hex(concat!("d9313225f88406e5a55909c5aff5269a", "86a7a9531534f7da2e4c303d8a318a72",
        "1c3c0c95956809532fcf0e2449a6b525", "b16aedf5aa0de657ba637b39"));
    let ciphertext = hex(concat!("61353b4c2806934a777ff51fa22a4755", "699b2a714fcdc6f83766e5f97b6c7423",
        "73806900e49f24b22b097544d4896b42", "4989b5e1ebac0f07c23f4598", "3612d2e79e3b0785561be14aac"));
    assert_eq!(key.encrypt(&iv, &aad, 104, &message).unwrap(), ciphertext);
    assert_eq!(key.decrypt(&iv, &aad, 104, &ciphertext).unwrap(), message);
}

#[test]
fn hmac_rfc4231_and_key_policy() {
    let key = HmacKey::import_raw(&[0x0b; 20], HashAlgorithm::Sha256, Extractability::NonExtractable, &[KeyUsage::Sign, KeyUsage::Verify]).unwrap();
    let signature = key.sign(b"Hi There").unwrap();
    assert_eq!(signature, hex("b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"));
    assert!(key.verify(&signature, b"Hi There").unwrap());
    assert!(!key.verify(&signature, b"wrong").unwrap());
    assert!(!key.verify(&signature[..16], b"Hi There").unwrap());
    assert_eq!(key.export_raw(), Err(Error::NotExtractable));
    let verify_only = HmacKey::import_raw(b"key", HashAlgorithm::Sha512, Extractability::Extractable, &[KeyUsage::Verify]).unwrap();
    assert_eq!(verify_only.export_raw().unwrap(), b"key");
    assert_eq!(verify_only.sign(b"data"), Err(Error::UsageNotPermitted));
    assert!(matches!(HmacKey::import_raw(&[], HashAlgorithm::Sha256, Extractability::Extractable, &[KeyUsage::Sign]), Err(Error::HmacEmptyKey)));
    assert!(matches!(HmacKey::import_raw(b"key", HashAlgorithm::Sha256, Extractability::Extractable, &[KeyUsage::Encrypt]), Err(Error::UsagesNotPermitted)));
}

#[test]
fn hkdf_rfc5869_and_policy() {
    use web_crypto::{HkdfKey, HkdfParameters};
    let key = HkdfKey::import_raw(&[0x0b; 22], Extractability::NonExtractable, &[KeyUsage::DeriveBits]).unwrap();
    let salt = hex("000102030405060708090a0b0c");
    let info = hex("f0f1f2f3f4f5f6f7f8f9");
    let parameters = HkdfParameters { hash: HashAlgorithm::Sha256, salt: &salt, info: &info };
    assert_eq!(key.derive_bits(parameters, Some(42 * 8)).unwrap(), hex("3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865"));
    assert_eq!(key.derive_bits(parameters, Some(7)), Err(Error::HkdfLengthNotByte));
    assert_eq!(key.derive_bits(parameters, None), Err(Error::HkdfLengthMissing));
    assert_eq!(key.derive_bits(parameters, Some(256 * 32 * 8)), Err(Error::HkdfLengthTooLong));
    assert!(matches!(HkdfKey::import_raw(b"secret", Extractability::Extractable, &[KeyUsage::DeriveBits]), Err(Error::ExtractableKdfKey)));
    let key = HkdfKey::import_raw(b"secret", Extractability::NonExtractable, &[KeyUsage::DeriveKey]).unwrap();
    assert_eq!(key.derive_bits(parameters, Some(8)), Err(Error::UsageNotPermitted));
}

#[test]
fn hkdf_rfc5869_sha1_known_answer() {
    use web_crypto::{HkdfKey, HkdfParameters};
    let key = HkdfKey::import_raw(&[0x0b; 11], Extractability::NonExtractable, &[KeyUsage::DeriveBits]).unwrap();
    let salt = hex("000102030405060708090a0b0c");
    let info = hex("f0f1f2f3f4f5f6f7f8f9");
    let sha1 = HkdfParameters { hash: HashAlgorithm::Sha1, salt: &salt, info: &info };
    let sha512 = HkdfParameters { hash: HashAlgorithm::Sha512, salt: &salt, info: &info };
    assert_eq!(key.derive_bits(sha1, Some(42 * 8)).unwrap(),
        hex("085a01ea1b10f36933068b56efa5ad81a4f14b822f5b091568a9cdd4f155fda2c22e422478d305f3f896"));
    assert!(key.derive_bits(sha512, Some(16_320 * 8)).is_ok());
    assert_eq!(key.derive_bits(sha512, Some(16_321 * 8)), Err(Error::HkdfLengthTooLong));
}
