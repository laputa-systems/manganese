#[cfg(test)]
mod aes_authenticated_checks {
    use super::*;

    fn compare(actual: Result<Vec<u8>, CryptoError>, expected: Result<Vec<u8>, CryptoError>, case: &str) -> Option<Vec<u8>> {
        match (actual, expected) {
            (Ok(a), Ok(b)) => {
                assert_eq!(a, b, "{case}");
                Some(a)
            }
            (Err(CryptoError::Backend), Err(CryptoError::Backend)) => None,
            (Err(CryptoError::Invalid(a)), Err(CryptoError::Invalid(b))) if a == b => None,
            (a, b) => panic!("{case}: current {a:?}, donor {b:?}"),
        }
    }

    fn input(size: usize) -> Vec<u8> {
        (0..size).map(|n| n as u8).collect()
    }

    #[test]
    fn wrap_and_unwrap() {
        for key_size in [0, 15, 16, 24, 32, 33] {
            let key = input(key_size);
            for size in [0, 1, 7, 8, 15, 16, 17, 23, 24, 32, 40, 128] {
                let plain = input(size);
                let case = format!("KW key={key_size} input={size}");
                let expected = donor::aes_kw_cipher(true, &key, &plain);
                let actual = aes_kw_cipher(true, &key, &plain);
                let wrapped = compare(actual, expected, &case);
                let valid_key = matches!(key_size, 16 | 24 | 32);
                let valid_input = size == 0 || (size >= 16 && size % 8 == 0);
                assert_eq!(wrapped.is_some(), valid_key && valid_input, "{case}");
                let Some(mut wrapped) = wrapped else { continue };
                let valid = compare(
                    aes_kw_cipher(false, &key, &wrapped), donor::aes_kw_cipher(false, &key, &wrapped), &case,
                );
                assert_eq!(valid.as_ref(), Some(&plain), "{case}");
                if size == 0 {
                    assert!(wrapped.is_empty());
                    continue;
                }
                wrapped[0] ^= 1;
                assert!(compare(
                    aes_kw_cipher(false, &key, &wrapped), donor::aes_kw_cipher(false, &key, &wrapped), &case,
                ).is_none());
            }
        }
        for size in [1, 8, 16, 23, 24, 25] {
            let wrapped = input(size);
            let key = input(16);
            assert!(compare(
                aes_kw_cipher(false, &key, &wrapped), donor::aes_kw_cipher(false, &key, &wrapped), "invalid unwrap",
            ).is_none());
        }
    }

    #[test]
    fn gcm_providers() {
        for key_size in [16, 24, 32] {
            let key = input(key_size);
            for iv_size in [1, 8, 12, 13, 16, 32, 128] {
                let iv = input(iv_size);
                for tag in [1, 4, 8, 12, 13, 14, 15, 16] {
                    for size in [0, 1, 15, 16, 17, 63, 64, 65, 257] {
                        let plain = input(size);
                        for aad in [b"".as_slice(), b"additional authenticated data"] {
                            let case = format!("GCM key={key_size} iv={iv_size} tag={tag} input={size}");
                            let expected = donor::aes_gcm_cipher(true, &key, &plain, &iv, aad, tag);
                            let sealed = aes_gcm_cipher(true, &key, &plain, &iv, aad, tag);
                            let mut sealed = compare(sealed, expected, &case).expect(&case);
                            let open = |s: &[u8]| compare(
                                aes_gcm_cipher(false, &key, s, &iv, aad, tag),
                                donor::aes_gcm_cipher(false, &key, s, &iv, aad, tag), &case,
                            );
                            assert_eq!(open(&sealed).as_ref(), Some(&plain), "{case}");
                            *sealed.last_mut().unwrap() ^= 1;
                            assert!(open(&sealed).is_none(), "{case}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn ocb_dispatch() {
        for size in [16, 24, 32, 33] {
            let key = input(size);
            let iv = input(12);
            let plain = b"unchanged OCB";
            let actual = aes_ocb_cipher(true, &key, plain, &iv, b"aad", 128);
            let reference = donor::aes_ocb_cipher(true, &key, plain, &iv, b"aad", 128);
            assert_eq!(compare(actual, reference, "OCB").is_some(), size != 33);
        }
    }

    #[test]
    fn ocb_records_and_tag_lengths() {
        for key_size in [16, 24, 32] {
            let key = input(key_size);
            for nonce_size in 1..=15 {
                let iv = input(nonce_size);
                for tag in [64, 96, 128] {
                    for (size, aad_size) in [(0, 0), (0, 16), (1, 1), (15, 17), (16, 0), (17, 15), (32, 32), (255, 47)] {
                        let plain = input(size);
                        let aad = input(aad_size);
                        let case = format!("OCB key={key_size} nonce={nonce_size} tag={tag} message={size} aad={aad_size}");
                        let mut record = compare(
                            aes_ocb_cipher(true, &key, &plain, &iv, &aad, tag),
                            donor::aes_ocb_cipher(true, &key, &plain, &iv, &aad, tag),
                            &case,
                        ).unwrap();
                        assert_eq!(record.len(), size + tag / 8, "{case}");
                        let open = |record: &[u8]| compare(
                            aes_ocb_cipher(false, &key, record, &iv, &aad, tag),
                            donor::aes_ocb_cipher(false, &key, record, &iv, &aad, tag),
                            &case,
                        );
                        assert_eq!(open(&record).as_ref(), Some(&plain), "{case}");
                        *record.last_mut().unwrap() ^= 1;
                        assert!(open(&record).is_none(), "{case}");
                    }
                }
            }
        }
    }

    #[test]
    fn ocb_validation_order() {
        for (key_size, nonce_size, tag, size) in [
            (0, 0, 0, 0), (15, 0, 64, 0), (16, 0, 128, 16), (16, 16, 128, 16),
            (24, 12, 136, 17), (32, 12, 96, 11), (33, 12, 128, 16),
        ] {
            let key = input(key_size);
            let nonce = input(nonce_size);
            let data = input(size);
            for encrypt in [true, false] {
                let case = format!("OCB key={key_size} nonce={nonce_size} tag={tag} input={size} encrypt={encrypt}");
                let result = compare(
                    aes_ocb_cipher(encrypt, &key, &data, &nonce, &[], tag),
                    donor::aes_ocb_cipher(encrypt, &key, &data, &nonce, &[], tag),
                    &case,
                );
                assert_eq!(result.is_some(), encrypt && size == 11, "{case}");
            }
        }
    }

    #[test]
    fn gcm_validation_order() {
        for (key_size, iv_size, tag, size) in [
            (0, 0, 16, 0), (15, 12, 16, 16), (33, 12, 16, 0), (16, 0, 16, 16),
            (16, 12, 0, 16), (16, 12, 17, 17), (16, 129, 16, 16), (16, 0, 16, 15),
        ] {
            let key = input(key_size);
            let iv = input(iv_size);
            let data = input(size);
            for encrypt in [false, true] {
                let case = format!("GCM encrypt={encrypt} key={key_size} iv={iv_size} tag={tag} input={size}");
                assert!(compare(
                    aes_gcm_cipher(encrypt, &key, &data, &iv, &[], tag),
                    donor::aes_gcm_cipher(encrypt, &key, &data, &iv, &[], tag), &case,
                ).is_none(), "{case}");
            }
        }
    }
}
