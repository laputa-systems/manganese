#[cfg(test)]
mod ml_checks {
    use super::*;

    // SAFETY: The standalone build has no browser. Its page generator
    // import has this signature and this is its only definition.
    #[unsafe(no_mangle)]
    extern "C" fn manganese_page_random_word() -> u64 {
        let mut bytes = [0; 8];
        openssl::fill_with_random(&mut bytes).unwrap();
        u64::from_ne_bytes(bytes)
    }

    const DSA: [(MlDsaSize, &CStr); 3] = [
        (MlDsaSize::MlDsa44, c"ML-DSA-44"),
        (MlDsaSize::MlDsa65, c"ML-DSA-65"),
        (MlDsaSize::MlDsa87, c"ML-DSA-87"),
    ];
    const KEM: [(MlKemSize, &CStr); 3] = [
        (MlKemSize::MlKem512, c"ML-KEM-512"),
        (MlKemSize::MlKem768, c"ML-KEM-768"),
        (MlKemSize::MlKem1024, c"ML-KEM-1024"),
    ];

    fn reference(name: &CStr, seed: &[u8]) -> Pkey {
        let params = [openssl::octet_string_parameter(c"seed", seed), openssl::end_parameter()];
        let key = Pkey::from_data(name, sys::EVP_PKEY_KEYPAIR, &params).unwrap();
        assert!(*key.octet_string(c"seed").unwrap() == *seed);
        key
    }

    fn compare_storage(private: &KeyHandle, name: &CStr, algorithm: KeyAlgorithm) -> Pkey {
        let seed = ml_seed_bytes(private).unwrap();
        let original = reference(name, &seed);
        let public = public_key_for_private_key(private).unwrap();
        let raw = original.raw_public_key().unwrap();
        let expanded = original.raw_private_key().unwrap();
        let stored = private.to_stored();
        let buffers = stored.buffers();
        assert_eq!(buffers.len(), 3);
        assert!(*buffers[0] == seed);
        assert!(*buffers[1] == raw);
        assert!(*buffers[2] == *expanded);
        let private_der = ml_export_der(private, algorithm).unwrap();
        assert!(private_der == der::private_key_info(algorithm.oid(), None, &der::element(0x80, &[&seed])));
        assert_eq!(ml_export_der(&public, algorithm).unwrap(), original.public_key_info().unwrap());
        for key in [private, &public] {
            let stored = key.to_stored();
            let buffers: Vec<&[u8]> = stored.buffers().iter().map(|b| &**b).collect();
            let restored = KeyHandle::from_stored(stored.tag, &buffers, None, false, None, None).unwrap();
            assert!(ml_export_der(&restored, algorithm).unwrap() == ml_export_der(key, algorithm).unwrap());
        }
        assert!(KeyHandle::from_stored(stored.tag, &[&seed, &raw[1..], &expanded], None, false, None, None).is_err());
        let mut wrong_public = raw.clone();
        wrong_public[0] ^= 1;
        assert!(KeyHandle::from_stored(stored.tag, &[&seed, &wrong_public, &expanded], None, false, None, None).is_err());

        let encoded_seed = der::element(der::OCTET_STRING, &[&seed]);
        let encoded_key = der::element(der::OCTET_STRING, &[&expanded]);
        assert!(ml::parse_private_key(algorithm, &encoded_key).unwrap().is_none());
        let mut both = der::element(der::SEQUENCE, &[&encoded_seed, &encoded_key]);
        let decoded = ml::parse_private_key(algorithm, &both).unwrap().unwrap();
        assert!(ml_seed_bytes(&decoded).unwrap() == seed);
        *both.last_mut().unwrap() ^= 1;
        assert!(ml::parse_private_key(algorithm, &both).is_err());
        original
    }

    #[test]
    fn signature_keys_and_contexts() {
        for (size, name) in DSA {
            let pair = mldsa_generate_key_pair(size).unwrap();
            let key = &pair.private_key;
            let donor = compare_storage(key, name, KeyAlgorithm::MlDsa(size));
            let raw = donor.raw_public_key().unwrap();
            assert_eq!(mldsa_public_bytes(&pair.public_key), raw);
            assert!(mldsa_read_public_key(size, &raw[1..]).is_none());
            let public = mldsa_read_public_key(size, &raw).unwrap();
            let reference_public = Pkey::from_raw_public_key(name, &raw).unwrap();
            for (message, context) in [(&[][..], &[][..]), (&[9; 127][..], &[0, 1, 0][..]), (&[7][..], &[17; 255][..])] {
                let signed = mldsa_sign(size, key, message, context).unwrap();
                assert!(openssl::verify_message(&reference_public, name, message, &signed, context).unwrap());
                let signed = openssl::sign_message(&donor, name, message, context).unwrap();
                assert!(mldsa_verify(size, &public, message, &signed, context).unwrap());
                assert!(!mldsa_verify(size, &public, b"other", &signed, context).unwrap());
                assert!(!mldsa_verify(size, &public, message, &signed[1..], context).unwrap());
                assert!(!mldsa_verify(size, &public, message, &signed, b"other").unwrap());
            }
            let other = DSA.into_iter().find(|entry| entry.0 != size).unwrap().0;
            assert!(mldsa_sign(other, key, b"a", &[]).is_err());
            assert!(mldsa_read_public_key(other, &raw).is_none());
            assert!(mldsa_verify(other, &public, b"a", &[], &[]).is_err());
            assert!(mldsa_sign(size, key, b"a", &[3; 256]).is_err());
            assert!(mldsa_sign(size, &public, b"a", &[]).is_err());
            assert!(mldsa_verify(size, key, &[], &[], &[]).is_err());
            for length in [0, 31, 32, 33] {
                let seed: Vec<u8> = (0..length).collect();
                let result = mldsa_private_key_from_seed(size, &seed);
                assert_eq!(result.is_ok(), length == 32);
                if let Ok(result) = result {
                    assert!(ml_seed_bytes(&result).unwrap() == seed);
                    compare_storage(&result, name, KeyAlgorithm::MlDsa(size));
                }
            }
        }
    }

    #[test]
    fn encapsulation_keys_and_round_trips() {
        for (size, name) in KEM {
            let pair = mlkem_generate_key_pair(size).unwrap();
            let key = &pair.private_key;
            let donor = compare_storage(key, name, KeyAlgorithm::MlKem(size));
            let raw = donor.raw_public_key().unwrap();
            assert_eq!(mlkem_public_bytes(&pair.public_key), raw);
            let original = Pkey::from_raw_public_key(name, &raw).unwrap();
            let public = mlkem_read_public_key(&raw);
            for _ in 0..2 {
                let (secret, ciphertext) = mlkem_encapsulate(size, &public).unwrap();
                assert_eq!(secret.len(), 32);
                assert_eq!(ciphertext.len(), size.ciphertext_size());
                assert!(*openssl::decapsulate(&donor, &ciphertext).unwrap() == secret);
                let (secret, ciphertext) = openssl::encapsulate(&original).unwrap();
                assert!(mlkem_decapsulate(size, key, &ciphertext).unwrap() == *secret);
                assert!(mlkem_decapsulate(size, key, &ciphertext[1..]).is_err());
            }
            for bytes in [&raw[1..], &vec![255; raw.len()]] {
                let unusable = mlkem_read_public_key(bytes);
                assert_eq!(mlkem_public_bytes(&unusable), bytes);
                assert!(mlkem_encapsulate(size, &unusable).is_err());
            }
            let other = KEM.into_iter().find(|entry| entry.0 != size).unwrap().0;
            assert!(mlkem_encapsulate(other, &public).is_err());
            assert!(mlkem_decapsulate(other, key, &vec![0; other.ciphertext_size()]).is_err());
            assert!(mlkem_encapsulate(size, key).is_err());
            assert!(mlkem_decapsulate(size, &public, &[]).is_err());
            for length in [0, 63, 64, 65] {
                let seed: Vec<u8> = (0..length).collect();
                let result = mlkem_private_key_from_seed(size, &seed);
                assert_eq!(result.is_ok(), length == 64);
                if let Ok(result) = result {
                    assert!(ml_seed_bytes(&result).unwrap() == seed);
                    compare_storage(&result, name, KeyAlgorithm::MlKem(size));
                }
            }
        }
    }
}
