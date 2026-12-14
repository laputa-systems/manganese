use web_crypto::{
    CipherParameters, CryptoKey, DeriveParameters, EcAlgorithm, Error, ExportedKey, Extractability, GenerateAlgorithm,
    GeneratedKey, HashAlgorithm, ImportAlgorithm, JsonWebKey, KeyData, KeyFormat, KeyType, KeyUsage, NamedCurve,
    SignatureAlgorithm, decrypt, derive_bits, encrypt, export_key, generate_key, import_key, public_key, sign,
    unwrap_key, verify, wrap_key,
};

fn pair(algorithm: EcAlgorithm, usages: &[KeyUsage]) -> (CryptoKey, CryptoKey) {
    match generate_key(GenerateAlgorithm::Ec(algorithm), Extractability::Extractable, usages).unwrap() {
        GeneratedKey::Pair { public_key, private_key } => (public_key, private_key),
        GeneratedKey::Secret(_) => panic!("an EC algorithm generates a pair"),
    }
}

fn aes(usages: &[KeyUsage]) -> CryptoKey {
    let format = KeyFormat::RawSecret;
    import_key(format, KeyData::Bytes(&[0; 16]), ImportAlgorithm::AesGcm, Extractability::Extractable, usages).unwrap()
}

#[test]
fn p521_signatures_verify_with_the_derived_public_key() {
    let (_, private) = pair(EcAlgorithm::Ecdsa(NamedCurve::P521), &[KeyUsage::Sign, KeyUsage::Verify]);
    let public = public_key(&private, &[KeyUsage::Verify]).unwrap();
    assert_eq!(public.key_type(), KeyType::Public);
    let algorithm = SignatureAlgorithm::Ecdsa { hash: HashAlgorithm::Sha512 };
    let signature = sign(algorithm, &private, b"message").unwrap();
    assert_eq!(signature.len(), 132);
    assert_eq!(verify(algorithm, &public, &signature, b"message"), Ok(true));
    assert_eq!(verify(algorithm, &public, &signature, b"messagf"), Ok(false));
}

#[test]
fn p521_agreement_is_symmetric() {
    let usages = [KeyUsage::DeriveBits];
    let (first_public, first_private) = pair(EcAlgorithm::Ecdh(NamedCurve::P521), &usages);
    let (second_public, second_private) = pair(EcAlgorithm::Ecdh(NamedCurve::P521), &usages);
    let first = derive_bits(DeriveParameters::Ecdh { public: &second_public }, &first_private, None).unwrap();
    let second = derive_bits(DeriveParameters::Ecdh { public: &first_public }, &second_private, None).unwrap();
    assert_eq!(first, second);
    assert_eq!(first.len(), 66);
}

#[test]
fn chacha20_poly1305_round_trips_and_authenticates() {
    let usages = [KeyUsage::Encrypt, KeyUsage::Decrypt];
    let GeneratedKey::Secret(key) =
        generate_key(GenerateAlgorithm::ChaCha20Poly1305, Extractability::Extractable, &usages).unwrap()
    else {
        panic!("a symmetric algorithm generates one key");
    };
    let parameters = CipherParameters::ChaCha20Poly1305 { iv: &[1; 12], additional_data: b"header", tag_length: None };
    let mut sealed = encrypt(parameters, &key, b"message").unwrap();
    assert_eq!(decrypt(parameters, &key, &sealed).unwrap(), b"message");
    sealed[0] ^= 1;
    assert_eq!(decrypt(parameters, &key, &sealed), Err(Error::Operation));
}

#[test]
fn the_key_algorithm_is_checked_before_its_usages() {
    let key = aes(&[KeyUsage::Decrypt]);
    let gcm = CipherParameters::AesGcm { iv: &[0; 12], additional_data: &[], tag_length: None };
    assert_eq!(encrypt(CipherParameters::AesCbc { iv: &[0; 16] }, &key, b""), Err(Error::AlgorithmMismatch));
    assert_eq!(encrypt(gcm, &key, b""), Err(Error::UsageNotPermitted));
}

fn unwrap_document(document: &[u8]) -> Result<CryptoKey, Error> {
    let wrapping = aes(&[KeyUsage::Encrypt, KeyUsage::UnwrapKey]);
    let parameters = CipherParameters::AesGcm { iv: &[0; 12], additional_data: &[], tag_length: None };
    let wrapped = encrypt(parameters, &wrapping, document).unwrap();
    unwrap_key(KeyFormat::Jwk, &wrapped, &wrapping, parameters, ImportAlgorithm::AesGcm, Extractability::Extractable,
        &[KeyUsage::Encrypt])
}

#[test]
fn an_unwrapped_jwk_accepts_only_chromium_json_extensions() {
    let extended = b"\xEF\xBB\xBF{/* c */\"kty\":\"\\x6fct\",\"k\":\"AAAAAAAAAAAAAAAAAAAAAA\",\"x\":\"a\nb\"} // c";
    assert_eq!(unwrap_document(extended).map(|key| key.key_type()), Ok(KeyType::Secret));
    for rejected in [
        &b"{\"kty\":\"oct\",\"k\":\"AAAAAAAAAAAAAAAAAAAAAA\",}"[..],
        b"{\"kty\":\"oct\",\"k\":\"AAAAAAAAAAAAAAAAAAAAAA\",\"x\":\"a\tb\"}",
        b"{\"kty\":\"oct\",\"k\":\"AAAAAAAAAAAAAAAAAAAAAA\"}{}",
    ] {
        assert_eq!(unwrap_document(rejected).map(|key| key.key_type()), Err(Error::JwkNotDictionary));
    }
}

#[test]
fn a_wrapped_jwk_unwraps_to_the_same_key() {
    let wrapping = aes(&[KeyUsage::WrapKey, KeyUsage::UnwrapKey]);
    let (public, _) = pair(EcAlgorithm::Ecdsa(NamedCurve::P521), &[KeyUsage::Sign, KeyUsage::Verify]);
    let parameters = CipherParameters::AesGcm { iv: &[0; 12], additional_data: &[], tag_length: None };
    let wrapped = wrap_key(KeyFormat::Jwk, &public, &wrapping, parameters).unwrap();
    let unwrapped = unwrap_key(KeyFormat::Jwk, &wrapped, &wrapping, parameters,
        ImportAlgorithm::Ec(EcAlgorithm::Ecdsa(NamedCurve::P521)), Extractability::Extractable, &[KeyUsage::Verify])
        .unwrap();
    assert_eq!(export_key(KeyFormat::Raw, &unwrapped), export_key(KeyFormat::Raw, &public));
}

#[test]
fn a_jwk_reports_the_member_that_has_the_wrong_type() {
    let jwk = JsonWebKey::from_json(br#"{"kty":"oct","k":5}"#).unwrap();
    let error = import_key(KeyFormat::Jwk, KeyData::Jwk(&jwk), ImportAlgorithm::AesGcm, Extractability::Extractable,
        &[KeyUsage::Encrypt]).unwrap_err();
    assert_eq!((error.name(), error.message().as_ref()), ("DataError", "The JWK member \"k\" must be a string"));
}

#[test]
fn a_secret_key_has_no_public_key() {
    assert_eq!(public_key(&aes(&[KeyUsage::Encrypt]), &[]).unwrap_err(), Error::PublicKeyOfSymmetricKey);
    assert!(matches!(export_key(KeyFormat::Spki, &aes(&[KeyUsage::Encrypt])), Err(Error::UnsupportedExportFormat)));
    assert!(matches!(export_key(KeyFormat::Raw, &aes(&[KeyUsage::Encrypt])), Ok(ExportedKey::Bytes(_))));
}

#[test]
fn debug_output_omits_key_bytes() {
    let secret = [173; 16];
    let data = KeyData::Bytes(&secret);
    let key = import_key(KeyFormat::RawSecret, data, ImportAlgorithm::AesGcm, Extractability::Extractable,
        &[KeyUsage::Encrypt]).unwrap();
    let exported = export_key(KeyFormat::Raw, &key).unwrap();
    for shown in [format!("{data:?}"), format!("{key:?}"), format!("{exported:?}")] {
        assert!(!shown.contains("173"), "{shown}");
    }
}
