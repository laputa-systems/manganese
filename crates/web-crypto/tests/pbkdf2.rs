use web_crypto::{Error, Extractability, HashAlgorithm, HmacKey, KeyUsage, Pbkdf2Hash, Pbkdf2Key, Pbkdf2Parameters, digest};

fn hex(s: &str) -> Vec<u8> {
    s.as_bytes().as_chunks::<2>().0.iter().map(|pair| {
        let digit = |x: u8| match x { b'0'..=b'9' => x - b'0', b'a'..=b'f' => x - b'a' + 10, _ => panic!() };
        digit(pair[0]) * 16 + digit(pair[1])
    }).collect()
}

#[test]
fn native_pbkdf2_answers_and_multiple_blocks() {
    let key = Pbkdf2Key::import_raw(b"password", Extractability::NonExtractable, &[KeyUsage::DeriveBits]).unwrap();
    for (hash, expected) in [
        (Pbkdf2Hash::Sha1, "ea6c014dc72d6f8ccd1ed92ace1d41f0d8de8957cae93136266537a8d7bf4b76"),
        (Pbkdf2Hash::Sha256, "ae4d0c95af6b46d32d0adff928f06dd02a303f8ef3c251dfd6e2d85a95474c43"),
        (Pbkdf2Hash::Sha384, "54f775c6d790f21930459162fc535dbf04a939185127016a04176a0730c6f1f4"),
        (Pbkdf2Hash::Sha512, "e1d9c16aa681708a45f5c7c4e215ceb66e011a2e9f0040713f18aefdb866d53c"),
    ] {
        assert_eq!(key.derive_bits(hash, b"salt", 2, Some(256)).unwrap(), hex(expected));
    }
    assert_eq!(key.derive_bits(Pbkdf2Hash::Sha256, b"salt", 2, Some(520)).unwrap(), hex("ae4d0c95af6b46d32d0adff928f06dd02a303f8ef3c251dfd6e2d85a95474c43830651afcb5c862f0b249bd031f7a67520d136470f5ec271ece91c07773253d93e"));
}

#[test]
fn pbkdf2_policy_and_parameters() {
    let key = Pbkdf2Key::import_raw(b"", Extractability::NonExtractable, &[KeyUsage::DeriveBits]).unwrap();
    assert_eq!(key.derive_bits(Pbkdf2Hash::Sha256, b"salt", 1, Some(128)).unwrap(), hex("f135c27993baf98773c5cdb40a5706ce"));
    assert_eq!(key.derive_bits(Pbkdf2Hash::Sha256, b"", 1, Some(0)).unwrap(), []);
    assert_eq!(key.derive_bits(Pbkdf2Hash::Sha256, b"", 0, Some(8)), Err(Error::Operation));
    assert_eq!(key.derive_bits(Pbkdf2Hash::Sha256, b"", 1, Some(7)), Err(Error::Operation));
    assert_eq!(key.derive_bits(Pbkdf2Hash::Sha256, b"", 1, None), Err(Error::Operation));
    assert!(matches!(Pbkdf2Key::import_raw(b"", Extractability::Extractable, &[KeyUsage::DeriveBits]), Err(Error::Syntax)));
    assert!(matches!(Pbkdf2Key::import_raw(b"", Extractability::NonExtractable, &[]), Err(Error::Syntax)));
    assert!(matches!(Pbkdf2Key::import_raw(b"", Extractability::NonExtractable, &[KeyUsage::Sign]), Err(Error::Syntax)));
    let key = Pbkdf2Key::import_raw(b"x", Extractability::NonExtractable, &[KeyUsage::DeriveKey]).unwrap();
    assert_eq!(key.derive_bits(Pbkdf2Hash::Sha256, b"", 1, Some(8)), Err(Error::InvalidAccess));
}

#[test]
fn pbkdf2_derive_key_preserves_usage_and_extractability() {
    let key = Pbkdf2Key::import_raw(b"password", Extractability::NonExtractable, &[KeyUsage::DeriveKey]).unwrap();
    let params = Pbkdf2Parameters { hash: Pbkdf2Hash::Sha1, salt: b"salt", iterations: 2 };
    let aes = key.derive_aes_gcm(params, 128, Extractability::Extractable, &[KeyUsage::Encrypt]).unwrap();
    assert_eq!(aes.export_raw().unwrap(), hex("ea6c014dc72d6f8ccd1ed92ace1d41f0"));
    let aes = key.derive_aes_cbc(params, 256, Extractability::NonExtractable, &[KeyUsage::Decrypt]).unwrap();
    assert_eq!(aes.export_raw(), Err(Error::InvalidAccess));
    let hmac = key.derive_hmac(params, HashAlgorithm::Sha1, None, Extractability::Extractable, &[KeyUsage::Sign]).unwrap();
    assert_eq!(hmac.length_bits(), 512);
    assert_eq!(hmac.export_raw().unwrap().len(), 64);
    assert_eq!(hmac.sign(b"payload").unwrap().len(), 20);
    assert!(matches!(key.derive_hmac(params, HashAlgorithm::Sha256, Some(9), Extractability::Extractable, &[KeyUsage::Sign]), Err(Error::Operation)));
    assert!(matches!(key.derive_aes_gcm(params, 128, Extractability::Extractable, &[KeyUsage::Sign]), Err(Error::Syntax)));
    assert!(matches!(key.derive_aes_gcm(params, 192, Extractability::Extractable, &[KeyUsage::Encrypt]), Err(Error::Operation)));
    let bits = Pbkdf2Key::import_raw(b"password", Extractability::NonExtractable, &[KeyUsage::DeriveBits]).unwrap();
    assert!(matches!(bits.derive_aes_gcm(params, 128, Extractability::Extractable, &[KeyUsage::Encrypt]), Err(Error::InvalidAccess)));
}

#[test]
fn sha1_derived_key_operations_use_the_real_digest_and_mac() {
    assert_eq!(digest(HashAlgorithm::Sha1, b"abc"), hex("a9993e364706816aba3e25717850c26c9cd0d89d"));
    let key = HmacKey::import_raw(b"key", HashAlgorithm::Sha1, Extractability::Extractable, &[KeyUsage::Sign, KeyUsage::Verify]).unwrap();
    let tag = hex("de7c9b85b8b78aa6bc8a7a36f70a90701c9db4d9");
    assert_eq!(key.sign(b"The quick brown fox jumps over the lazy dog").unwrap(), tag);
    assert!(key.verify(&tag, b"The quick brown fox jumps over the lazy dog").unwrap());
    assert!(!key.verify(&tag, b"different").unwrap());
}
