use serde_json::Value;
use web_crypto::{
    AkpAlgorithm, CryptoKey, EcAlgorithm, Error, ExportedKey, Extractability, GenerateAlgorithm, GeneratedKey,
    ImportAlgorithm, KemAlgorithm, KeyData, KeyFormat, KeyUsage, MlDsaAlgorithm, NamedCurve, SignatureAlgorithm,
    decapsulate_bits, encapsulate_bits, export_key, generate_key, import_key, sign, verify,
};

const KEMS: [KemAlgorithm; 3] = [KemAlgorithm::MlKem768, KemAlgorithm::MlKem1024, KemAlgorithm::MlKem768X25519];
const SIGNATURES: [MlDsaAlgorithm; 3] = [MlDsaAlgorithm::MlDsa44, MlDsaAlgorithm::MlDsa65, MlDsaAlgorithm::MlDsa87];

fn vectors() -> Value {
    serde_json::from_str(include_str!("data/post-quantum-vectors.json")).unwrap()
}

fn bytes(value: &Value) -> Vec<u8> {
    value.as_str().unwrap().as_bytes().as_chunks::<2>().0.iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

fn algorithms() -> impl Iterator<Item = AkpAlgorithm> {
    KEMS.into_iter().map(AkpAlgorithm::Kem).chain(SIGNATURES.into_iter().map(AkpAlgorithm::MlDsa))
}

fn algorithm(name: &Value) -> AkpAlgorithm {
    algorithms().find(|algorithm| algorithm.name() == name.as_str().unwrap()).unwrap()
}

fn import(algorithm: AkpAlgorithm, format: KeyFormat, data: &[u8], usages: &[KeyUsage]) -> Result<CryptoKey, Error> {
    import_key(format, KeyData::Bytes(data), ImportAlgorithm::Akp(algorithm), Extractability::Extractable, usages)
}

fn exported(format: KeyFormat, key: &CryptoKey) -> Vec<u8> {
    let ExportedKey::Bytes(bytes) = export_key(format, key).unwrap() else { panic!("{format:?} exports bytes") };
    bytes
}

fn private_usage(algorithm: AkpAlgorithm) -> KeyUsage {
    match algorithm {
        AkpAlgorithm::Kem(_) => KeyUsage::DecapsulateBits,
        AkpAlgorithm::MlDsa(_) => KeyUsage::Sign,
    }
}

#[test]
fn seeds_expand_to_the_published_public_keys() {
    let vectors = vectors();
    for (family, seed, public) in [("ml_kem", ["d", "z"].as_slice(), "ek"), ("ml_dsa", ["seed"].as_slice(), "pk")] {
        for set in vectors[family].as_array().unwrap() {
            let case = &set["key_generation"];
            let seed: Vec<u8> = seed.iter().flat_map(|member| bytes(&case[*member])).collect();
            let algorithm = algorithm(&set["set"]);
            let key = import(algorithm, KeyFormat::RawSeed, &seed, &[private_usage(algorithm)]).unwrap();
            let ExportedKey::Jwk(jwk) = export_key(KeyFormat::Jwk, &key).unwrap() else { panic!("a JWK") };
            let public_key = import(algorithm, KeyFormat::RawPublic, &bytes(&case[public]), &[]).unwrap();
            let ExportedKey::Jwk(expected) = export_key(KeyFormat::Jwk, &public_key).unwrap() else { panic!("a JWK") };
            assert_eq!(jwk.string("pub"), expected.string("pub"), "{}", set["set"]);
        }
    }
}

#[test]
fn ml_kem_decapsulation_matches_wycheproof() {
    for set in vectors()["ml_kem"].as_array().unwrap() {
        let AkpAlgorithm::Kem(kem) = algorithm(&set["set"]) else { panic!("a KEM") };
        for case in set["decapsulation"].as_array().unwrap() {
            let key = import(AkpAlgorithm::Kem(kem), KeyFormat::RawSeed, &bytes(&case["seed"]), &[KeyUsage::DecapsulateBits]).unwrap();
            assert_eq!(*decapsulate_bits(kem, &key, &bytes(&case["c"])).unwrap(), bytes(&case["k"]), "{}", set["set"]);
        }
    }
}

#[test]
fn ml_dsa_verification_matches_nist_acvp() {
    for set in vectors()["ml_dsa"].as_array().unwrap() {
        let AkpAlgorithm::MlDsa(parameters) = algorithm(&set["set"]) else { panic!("ML-DSA") };
        for case in set["verification"].as_array().unwrap() {
            let key = import(AkpAlgorithm::MlDsa(parameters), KeyFormat::RawPublic, &bytes(&case["pk"]), &[KeyUsage::Verify]).unwrap();
            let context = bytes(&case["context"]);
            let algorithm = SignatureAlgorithm::MlDsa { algorithm: parameters, context: &context };
            let valid = verify(algorithm, &key, &bytes(&case["signature"]), &bytes(&case["message"])).unwrap();
            assert_eq!(valid, case["valid"].as_bool().unwrap(), "{}", set["set"]);
        }
    }
}

#[test]
fn generated_keys_work_through_every_format() {
    for algorithm in algorithms() {
        let usages = match algorithm {
            AkpAlgorithm::Kem(_) => [KeyUsage::EncapsulateBits, KeyUsage::DecapsulateBits],
            AkpAlgorithm::MlDsa(_) => [KeyUsage::Verify, KeyUsage::Sign],
        };
        let GeneratedKey::Pair { public_key, private_key } =
            generate_key(GenerateAlgorithm::Akp(algorithm), Extractability::Extractable, &usages).unwrap() else { panic!("a pair") };
        let mut privates = vec![import(algorithm, KeyFormat::RawSeed, &exported(KeyFormat::RawSeed, &private_key), &usages[1..]).unwrap()];
        let mut publics = vec![import(algorithm, KeyFormat::RawPublic, &exported(KeyFormat::RawPublic, &public_key), &usages[..1]).unwrap()];
        for (key, format, imported, usages) in [(&private_key, KeyFormat::Pkcs8, &mut privates, &usages[1..]),
                                                 (&public_key, KeyFormat::Spki, &mut publics, &usages[..1])] {
            if algorithm == AkpAlgorithm::Kem(KemAlgorithm::MlKem768X25519) {
                assert_eq!(export_key(format, key), Err(Error::UnsupportedExportFormat));
            } else {
                imported.push(import(algorithm, format, &exported(format, key), usages).unwrap());
            }
            let ExportedKey::Jwk(jwk) = export_key(KeyFormat::Jwk, key).unwrap() else { panic!("a JWK") };
            imported.push(import_key(KeyFormat::Jwk, KeyData::Jwk(&jwk), ImportAlgorithm::Akp(algorithm),
                                     Extractability::Extractable, usages).unwrap());
        }
        for (private_key, public_key) in privates.iter().flat_map(|private| publics.iter().map(move |public| (private, public))) {
            match algorithm {
                AkpAlgorithm::Kem(kem) => {
                    let sent = encapsulate_bits(kem, public_key).unwrap();
                    assert_eq!(*decapsulate_bits(kem, private_key, &sent.ciphertext).unwrap(), *sent.shared_key, "{}", algorithm.name());
                }
                AkpAlgorithm::MlDsa(parameters) => {
                    let signed = SignatureAlgorithm::MlDsa { algorithm: parameters, context: b"context" };
                    let signature = sign(signed, private_key, b"message").unwrap();
                    assert!(verify(signed, public_key, &signature, b"message").unwrap(), "{}", algorithm.name());
                    let other = SignatureAlgorithm::MlDsa { algorithm: parameters, context: b"other" };
                    assert!(!verify(other, public_key, &signature, b"message").unwrap(), "{}", algorithm.name());
                }
            }
        }
    }
}

#[test]
fn pkcs8_ignores_what_follows_the_seed_and_nothing_else() {
    let algorithm = AkpAlgorithm::MlDsa(MlDsaAlgorithm::MlDsa44);
    let key = import(algorithm, KeyFormat::RawSeed, &[7; 32], &[KeyUsage::Sign]).unwrap();
    let der = exported(KeyFormat::Pkcs8, &key);
    let load = |der: &[u8]| import(algorithm, KeyFormat::Pkcs8, der, &[KeyUsage::Sign]).map(drop);
    let mut tail = der.clone();
    tail.extend_from_slice(&[0x05, 0x00]);
    tail[1] += 2;
    assert_eq!(load(&tail), Ok(()));
    let mut after = der.clone();
    after.extend_from_slice(&[0x05, 0x00]);
    assert_eq!(load(&after), Err(Error::Data));
    let mut version = der;
    version[4] = 1;
    assert_eq!(load(&version), Err(Error::Data));
}

#[test]
fn a_foreign_curve_is_reported_only_for_a_valid_key() {
    let mut spki = bytes(&Value::from(concat!(
        "304e301006072a8648ce3d020106052b81040021033a0004",
        "b70e0cbd6bb4bf7f321390b94a03c1d356c21122343280d6115c1d21",
        "bd376388b5f723fb4c22dfe6cd4375a05a07476444d5819985007e34")));
    let load = |der: &[u8]| {
        let algorithm = ImportAlgorithm::Ec(EcAlgorithm::Ecdsa(NamedCurve::P256));
        import_key(KeyFormat::Spki, KeyData::Bytes(der), algorithm, Extractability::Extractable, &[]).map(drop)
    };
    assert_eq!(load(&spki), Err(Error::EcIncorrectCurve));
    *spki.last_mut().unwrap() ^= 1;
    assert_eq!(load(&spki), Err(Error::Data));
}
