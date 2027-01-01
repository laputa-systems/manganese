#[cfg(test)]
mod aes_stream_checks {
    use super::*;

    fn compare(actual: Result<Vec<u8>, CryptoError>, expected: Result<Vec<u8>, CryptoError>, case: &str) {
        match (actual, expected) {
            (Ok(a), Ok(b)) => assert_eq!(a, b, "{case}"),
            (Err(CryptoError::Backend), Err(CryptoError::Backend)) => (),
            (a, b) => panic!("{case}: current {a:?}, donor {b:?}"),
        }
    }

    #[test]
    fn cbc_differential() {
        for key_len in [16, 24, 32] {
            let key: Vec<_> = (0..key_len).map(|x| (x * 7 + 3) as u8).collect();
            let iv = [0x93; 16];
            for size in 0..=96 {
                let input: Vec<_> = (0..size).map(|x| (x * 13 + 9) as u8).collect();
                for encrypt in [false, true] {
                    let case = format!("key={key_len} size={size} encrypt={encrypt}");
                    compare(aes_cbc_cipher(encrypt, &key, &input, &iv), donor::aes_cbc_cipher(encrypt, &key, &input, &iv), &case);
                    compare(aes_cbc_cipher_without_padding(encrypt, &key, &input, &iv), donor::aes_cbc_cipher_without_padding(encrypt, &key, &input, &iv), &case);
                }
                let ct = donor::aes_cbc_cipher(true, &key, &input, &iv).unwrap();
                compare(aes_cbc_cipher(false, &key, &ct, &iv), donor::aes_cbc_cipher(false, &key, &ct, &iv), "padded round trip");
                if size % 16 == 0 {
                    let ct = donor::aes_cbc_cipher_without_padding(true, &key, &input, &iv).unwrap();
                    compare(aes_cbc_cipher_without_padding(false, &key, &ct, &iv), donor::aes_cbc_cipher_without_padding(false, &key, &ct, &iv), "raw round trip");
                }
            }
            // Create every valid PKCS#7 suffix, and deterministic invalid suffixes, through
            // the donor's raw CBC encryptor. Neither test constructs ciphertext itself.
            for pad in 1..=16 {
                let mut block = [0x42; 16];
                block[16-pad..].fill(pad as u8);
                let ct = donor::aes_cbc_cipher_without_padding(true, &key, &block, &iv).unwrap();
                let expected = donor::aes_cbc_cipher(false, &key, &ct, &iv).unwrap();
                assert_eq!(expected, block[..16-pad]);
                compare(aes_cbc_cipher(false, &key, &ct, &iv), Ok(expected), "valid padding");
                if pad > 1 {
                    block[16-pad] ^= 0x80;
                    let bad = donor::aes_cbc_cipher_without_padding(true, &key, &block, &iv).unwrap();
                    assert!(donor::aes_cbc_cipher(false, &key, &bad, &iv).is_err());
                    compare(aes_cbc_cipher(false, &key, &bad, &iv), donor::aes_cbc_cipher(false, &key, &bad, &iv), "bad padding byte");
                }
            }
            for pad in [0, 17, 255] {
                let mut block = [0x42; 16]; block[15] = pad;
                let ct = donor::aes_cbc_cipher_without_padding(true, &key, &block, &iv).unwrap();
                assert!(donor::aes_cbc_cipher(false, &key, &ct, &iv).is_err());
                compare(aes_cbc_cipher(false, &key, &ct, &iv), donor::aes_cbc_cipher(false, &key, &ct, &iv), "invalid padding length");
            }
        }
        for key_len in [16, 24, 32] {
            let key = vec![0x91; key_len];
            for size in [4096, 4097, 65536, 65537] {
                let data: Vec<_> = (0..size).map(|x| (x * 13 + 9) as u8).collect();
                let iv = [0x93; 16];
                for encrypt in [false, true] {
                    compare(aes_cbc_cipher(encrypt, &key, &data, &iv), donor::aes_cbc_cipher(encrypt, &key, &data, &iv), "large padded CBC");
                    compare(aes_cbc_cipher_without_padding(encrypt, &key, &data, &iv), donor::aes_cbc_cipher_without_padding(encrypt, &key, &data, &iv), "large raw CBC");
                }
            }
        }
        for key_len in [0, 1, 15, 16, 17, 23, 24, 25, 31, 32, 33] {
            for iv_len in [0, 15, 16, 17] {
                for size in [0, 1, 16, 17, 32] {
                    for encrypt in [false, true] {
                        let (key, iv, input) = (vec![1; key_len], vec![2; iv_len], vec![3; size]);
                        let case = format!("invalid CBC key={key_len} iv={iv_len} size={size} encrypt={encrypt}");
                        compare(aes_cbc_cipher(encrypt, &key, &input, &iv), donor::aes_cbc_cipher(encrypt, &key, &input, &iv), &case);
                        compare(aes_cbc_cipher_without_padding(encrypt, &key, &input, &iv), donor::aes_cbc_cipher_without_padding(encrypt, &key, &input, &iv), &case);
                    }
                }
            }
        }
    }

    #[test]
    fn ctr_differential() {
        for key_len in [16, 24, 32] {
            let key: Vec<_> = (0..key_len).map(|x| (x * 11 + 5) as u8).collect();
            for bits in 1..=128u8 {
                let mask = u128::MAX >> (128 - u32::from(bits));
                for counter in [0, u128::MAX, 0xa5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5, mask.saturating_sub(1), mask] {
                    for size in [0, 1, 15, 16, 17, 31, 32, 33, 65, 129] {
                        let data: Vec<_> = (0..size).map(|x| (x * 17 + 1) as u8).collect();
                        for encrypt in [false, true] {
                            let case = format!("key={key_len} bits={bits} counter={counter:x} size={size} encrypt={encrypt}");
                            compare(aes_ctr_cipher(encrypt, &key, &data, &counter.to_be_bytes(), bits), donor::aes_ctr_cipher(encrypt, &key, &data, &counter.to_be_bytes(), bits), &case);
                        }
                    }
                }
            }
        }
        for key_len in [16, 24, 32] {
            let key = vec![0x91; key_len];
            for size in [4096, 4097, 65536, 65537] {
                let data: Vec<_> = (0..size).map(|x| (x * 17 + 1) as u8).collect();
                for bits in [8, 64, 127, 128] {
                    for encrypt in [false, true] {
                        compare(aes_ctr_cipher(encrypt, &key, &data, &[0xff; 16], bits), donor::aes_ctr_cipher(encrypt, &key, &data, &[0xff; 16], bits), "large wrapping CTR");
                    }
                }
            }
        }
        for key_len in [0, 1, 15, 16, 17, 23, 24, 25, 31, 32, 33] {
            for counter_len in [0, 15, 16, 17] {
                for bits in [0, 1, 7, 8, 127, 128, 129, 255] {
                    for size in [0, 1, 16, 17] {
                        for encrypt in [false, true] {
                            let (key, counter, input) = (vec![1; key_len], vec![2; counter_len], vec![3; size]);
                            let case = format!("invalid CTR key={key_len} counter={counter_len} bits={bits} size={size} encrypt={encrypt}");
                            compare(aes_ctr_cipher(encrypt, &key, &input, &counter, bits), donor::aes_ctr_cipher(encrypt, &key, &input, &counter, bits), &case);
                        }
                    }
                }
            }
        }
        // The donor intentionally accepts an invalid key with empty input, but not nonempty input.
        assert!(donor::aes_ctr_cipher(true, &[], &[], &[0; 16], 128).is_ok());
        assert!(donor::aes_ctr_cipher(true, &[], &[0], &[0; 16], 128).is_err());
        assert!(donor::aes_ctr_cipher(true, &[0; 16], &[], &[0; 15], 128).is_err());
    }
}
