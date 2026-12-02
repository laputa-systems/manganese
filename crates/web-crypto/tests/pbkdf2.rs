use web_crypto::{Error, Extractability, KeyUsage, Pbkdf2Hash, Pbkdf2Key};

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
    assert_eq!(key.derive_bits(Pbkdf2Hash::Sha1, b"", 1, Some(8)), Err(Error::Unsupported));
    assert!(matches!(Pbkdf2Key::import_raw(b"", Extractability::Extractable, &[KeyUsage::DeriveBits]), Err(Error::Syntax)));
    assert!(matches!(Pbkdf2Key::import_raw(b"", Extractability::NonExtractable, &[]), Err(Error::Syntax)));
    assert!(matches!(Pbkdf2Key::import_raw(b"", Extractability::NonExtractable, &[KeyUsage::Sign]), Err(Error::Syntax)));
    let key = Pbkdf2Key::import_raw(b"x", Extractability::NonExtractable, &[KeyUsage::DeriveKey]).unwrap();
    assert_eq!(key.derive_bits(Pbkdf2Hash::Sha256, b"", 1, Some(8)), Err(Error::InvalidAccess));
}
