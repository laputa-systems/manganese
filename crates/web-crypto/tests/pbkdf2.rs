use web_crypto::{CryptoKey, DerivedKeyAlgorithm, Error, Extractability, HashAlgorithm, HmacKey, KeyUsage, Pbkdf2Hash, Pbkdf2Key,
    Pbkdf2Parameters, digest};

fn hex(s: &str) -> Vec<u8> {
    s.as_bytes().as_chunks::<2>().0.iter().map(|pair| {
        let digit = |x: u8| match x { b'0'..=b'9' => x - b'0', b'a'..=b'f' => x - b'a' + 10, _ => panic!() };
        digit(pair[0]) * 16 + digit(pair[1])
    }).collect()
}

fn parameters(hash: Pbkdf2Hash, salt: &[u8], iterations: u32) -> Pbkdf2Parameters<'_> {
    Pbkdf2Parameters { hash, salt, iterations }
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
        assert_eq!(key.derive_bits(parameters(hash, b"salt", 2), Some(256)).unwrap(), hex(expected));
    }
    assert_eq!(key.derive_bits(parameters(Pbkdf2Hash::Sha256, b"salt", 2), Some(520)).unwrap(), hex("ae4d0c95af6b46d32d0adff928f06dd02a303f8ef3c251dfd6e2d85a95474c43830651afcb5c862f0b249bd031f7a67520d136470f5ec271ece91c07773253d93e"));
}

#[test]
fn pbkdf2_policy_and_parameters() {
    let key = Pbkdf2Key::import_raw(b"", Extractability::NonExtractable, &[KeyUsage::DeriveBits]).unwrap();
    let once = |salt| parameters(Pbkdf2Hash::Sha256, salt, 1);
    assert_eq!(key.derive_bits(once(b"salt"), Some(128)).unwrap(), hex("f135c27993baf98773c5cdb40a5706ce"));
    assert_eq!(key.derive_bits(once(b""), Some(0)).unwrap(), [0u8; 0]);
    assert_eq!(key.derive_bits(parameters(Pbkdf2Hash::Sha256, b"", 0), Some(8)), Err(Error::Pbkdf2NoIterations));
    assert_eq!(key.derive_bits(once(b""), Some(7)), Err(Error::Pbkdf2LengthNotByte));
    assert_eq!(key.derive_bits(once(b""), None), Err(Error::Pbkdf2LengthMissing));
    assert!(matches!(Pbkdf2Key::import_raw(b"", Extractability::Extractable, &[KeyUsage::DeriveBits]), Err(Error::ExtractableKdfKey)));
    assert!(matches!(Pbkdf2Key::import_raw(b"", Extractability::NonExtractable, &[]), Err(Error::EmptyUsages)));
    assert!(matches!(Pbkdf2Key::import_raw(b"", Extractability::NonExtractable, &[KeyUsage::Sign]), Err(Error::UsagesNotPermitted)));
    let key = Pbkdf2Key::import_raw(b"x", Extractability::NonExtractable, &[KeyUsage::DeriveKey]).unwrap();
    assert_eq!(key.derive_bits(once(b""), Some(8)), Err(Error::UsageNotPermitted));
}

#[test]
fn pbkdf2_derive_key_preserves_usage_and_extractability() {
    let key = Pbkdf2Key::import_raw(b"password", Extractability::NonExtractable, &[KeyUsage::DeriveKey]).unwrap();
    let params = parameters(Pbkdf2Hash::Sha1, b"salt", 2);
    let derive = |algorithm, extractable, usage| key.derive_key(params, algorithm, extractable, &[usage]);
    let Ok(CryptoKey::AesGcm(aes)) = derive(DerivedKeyAlgorithm::AesGcm(128), Extractability::Extractable, KeyUsage::Encrypt) else {
        panic!("expected an AES-GCM key");
    };
    assert_eq!(aes.export_raw().unwrap(), hex("ea6c014dc72d6f8ccd1ed92ace1d41f0"));
    let Ok(CryptoKey::AesCbc(aes)) = derive(DerivedKeyAlgorithm::AesCbc(256), Extractability::NonExtractable, KeyUsage::Decrypt) else {
        panic!("expected an AES-CBC key");
    };
    assert_eq!(aes.export_raw(), Err(Error::NotExtractable));
    let hmac = |hash, length_bits| DerivedKeyAlgorithm::Hmac { hash, length_bits };
    let Ok(CryptoKey::Hmac(mac)) = derive(hmac(HashAlgorithm::Sha1, None), Extractability::Extractable, KeyUsage::Sign) else {
        panic!("expected an HMAC key");
    };
    assert_eq!(mac.length_bits(), 512);
    assert_eq!(mac.export_raw().unwrap().len(), 64);
    assert_eq!(mac.sign(b"payload").unwrap().len(), 20);
    assert!(matches!(derive(hmac(HashAlgorithm::Sha256, Some(9)), Extractability::Extractable, KeyUsage::Sign), Err(Error::Pbkdf2LengthNotByte)));
    assert!(matches!(derive(DerivedKeyAlgorithm::AesGcm(128), Extractability::Extractable, KeyUsage::Sign), Err(Error::UsagesNotPermitted)));
    assert!(matches!(derive(DerivedKeyAlgorithm::AesGcm(192), Extractability::Extractable, KeyUsage::Encrypt), Err(Error::Aes192Unsupported)));
    let bits = Pbkdf2Key::import_raw(b"password", Extractability::NonExtractable, &[KeyUsage::DeriveBits]).unwrap();
    let refused = bits.derive_key(params, DerivedKeyAlgorithm::AesGcm(128), Extractability::Extractable, &[KeyUsage::Encrypt]);
    assert!(matches!(refused, Err(Error::UsageNotPermitted)));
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
