#[cfg(test)]
mod argon2_checks {
    use super::*;

    #[test]
    fn derivation_matches_donor() {
        let algorithms: [(&str, fn() -> Argon2Type); 3] = [
            ("Argon2d", || Argon2Type::Argon2d),
            ("Argon2i", || Argon2Type::Argon2i),
            ("Argon2id", || Argon2Type::Argon2id),
        ];
        for (algorithm, kind) in algorithms {
            for (memory, lanes, passes) in [
                (8, 1, 1), (13, 1, 2), (16, 2, 2), (31, 3, 1), (32, 4, 3), (1024, 1, 2),
                (0, 1, 1), (7, 1, 1), (15, 2, 2), (32, 0, 1), (32, 1, 0),
            ] {
                for length in [0, 3, 4, 17, 32, 65] {
                    for (password, nonce, secret, ad) in [
                        (&[][..], b"12345678".as_slice(), None, None),
                        (&[1; 32], &[2; 16], Some(&[3; 8][..]), Some(&[4; 12][..])),
                        (b"a\0b", &[2; 32], Some(&[]), Some(&[])),
                        (b"binary\0", &[2; 9], None, Some(&[4; 33])),
                        (b"binary\0", &[2; 9], Some(b"test\0key"), Some(&[4; 1024])),
                    ] {
                        let params = Argon2Inputs {
                            password, nonce, memory, passes, parallelism: lanes,
                            secret_value: secret, associated_data: ad, tag_length: length,
                        };
                        let expected = donor::argon2_derive_key(kind(), &params);
                        let actual = argon2_derive_key(kind(), &params);
                        let case = format!("{algorithm} m={memory} p={lanes} t={passes} len={length} salt={} ad={:?}",
                            nonce.len(), ad.map(<[u8]>::len));
                        match (actual, expected) {
                            (Ok(actual), Ok(expected)) => assert_eq!(&*actual, &*expected, "{case}"),
                            (Err(CryptoError::Backend), Err(CryptoError::Backend)) => {}
                            (actual, expected) => panic!("{case} success={}, expected {}", actual.is_ok(), expected.is_ok()),
                        }
                    }
                }
            }
        }
    }
}
