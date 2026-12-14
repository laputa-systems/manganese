use web_crypto::{AesCbcKey, Error, Extractability, JsonWebKey, KeyUsage};

#[test]
fn cbc_padding_and_known_answer() {
    let key = AesCbcKey::import_raw(&[0; 16], Extractability::Extractable, &[KeyUsage::Encrypt, KeyUsage::Decrypt]).unwrap();
    let ciphertext = key.encrypt(&[0; 16], &[0; 16]).unwrap();
    assert_eq!(ciphertext, [0x66, 0xe9, 0x4b, 0xd4, 0xef, 0x8a, 0x2c, 0x3b, 0x88, 0x4c, 0xfa, 0x59, 0xca, 0x34, 0x2b, 0x2e, 0x94, 0x34, 0xde, 0xc2, 0xd0, 0x0f, 0xda, 0xc7, 0x65, 0xf0, 0x0c, 0x0c, 0x11, 0x62, 0x8c, 0xd1]);
    assert_eq!(key.decrypt(&[0; 16], &ciphertext).unwrap(), [0; 16]);
    for length in [0, 1, 15, 16, 17, 31, 32] {
        let plain = vec![42; length];
        assert_eq!(key.decrypt(&[0; 16], &key.encrypt(&[0; 16], &plain).unwrap()).unwrap(), plain);
    }
    assert_eq!(key.encrypt(&[0; 15], b"x"), Err(Error::AesCbcIvLength));
    assert_eq!(key.decrypt(&[0; 17], &ciphertext), Err(Error::AesCbcIvLength));
    assert_eq!(key.decrypt(&[0; 16], &[]), Err(Error::Operation));
    assert_eq!(key.decrypt(&[0; 16], &ciphertext[..31]), Err(Error::Operation));
    let mut corrupted = ciphertext;
    corrupted[15] ^= 1;
    assert_eq!(key.decrypt(&[0; 16], &corrupted), Err(Error::Operation));
}

#[test]
fn cbc_key_policy() {
    assert!(matches!(AesCbcKey::generate(192, Extractability::Extractable, &[KeyUsage::Encrypt]), Err(Error::Aes192Unsupported)));
    assert!(matches!(AesCbcKey::import_raw(&[0; 24], Extractability::Extractable, &[KeyUsage::Encrypt]), Err(Error::Aes192Unsupported)));
    assert!(matches!(AesCbcKey::import_raw(&[0; 15], Extractability::Extractable, &[KeyUsage::Encrypt]), Err(Error::AesImportKeyLength)));
    let mut input = JsonWebKey::default();
    input.set_string("kty", "oct");
    input.set_string("k", "AAAAAAAAAAAAAAAAAAAAAA");
    input.set_string("alg", "A128CBC");
    let key = AesCbcKey::import_jwk(&input, Extractability::Extractable, &[KeyUsage::Decrypt]).unwrap();
    assert_eq!(key.export_jwk().unwrap().string("alg"), Some("A128CBC"));
    assert_eq!(key.encrypt(&[0; 16], &[]), Err(Error::UsageNotPermitted));
    let hidden = AesCbcKey::generate(256, Extractability::NonExtractable, &[KeyUsage::Encrypt]).unwrap();
    assert_eq!(hidden.length_bits(), 256);
    assert_eq!(hidden.export_raw(), Err(Error::NotExtractable));
    assert_eq!(hidden.export_jwk(), Err(Error::NotExtractable));
}
