#[cfg(test)]
mod derivation_checks {
    use super::*;

    fn compare(actual: Result<SecretBytes, CryptoError>, reference: Result<SecretBytes, CryptoError>) {
        match (actual, reference) {
            (Ok(result), Ok(expected)) => assert_eq!(&result[..], &expected[..]),
            (Err(CryptoError::Backend), Err(CryptoError::Backend)) => (),
            (a, b) => panic!("different outcomes: current {} reference {}", a.is_ok(), b.is_ok()),
        }
    }

    #[test]
    fn hkdf_and_pbkdf2() {
        use ShaHashKind::*;
        for kind in [Sha1, Sha256, Sha384, Sha512, Sha3_256, Sha3_384, Sha3_512] {
            let n = hash_digest_size(kind) as u32;
            for (key, salt) in [(&b""[..], &b""[..]), (&[0xab; 155][..], &b"salt"[..])] {
                for length in [0, 1, n - 1, n, n + 1, 2 * n + 5, 255 * n, 255 * n + 1] {
                    let info = b"context";
                    compare(hkdf_derive_key(kind, salt, key, info, length), donor::hkdf_derive_key(kind, salt, key, info, length));
                }
                for size in [0, 2048, 2049, 4096, 4097, 8192, 8193, 32768, 32769, 65537, 1048576] {
                    let info = vec![1; size];
                    compare(hkdf_derive_key(kind, salt, key, &info, n), donor::hkdf_derive_key(kind, salt, key, &info, n));
                }
                for rounds in [0, 1, 2, 128] {
                    for length in [0, 1, n - 1, n, n + 1, 2 * n + 5] {
                        compare(pbkdf2_derive_key(kind, key, salt, rounds, length), donor::pbkdf2_derive_key(kind, key, salt, rounds, length));
                    }
                }
            }
        }
    }

    #[test]
    fn secret_data() {
        assert!(timing_safe_compare(&[], &[]));
        assert!(timing_safe_compare(b"abc", b"abc"));
        assert!(!timing_safe_compare(b"abc", b"abd"));
        assert!(!timing_safe_compare(b"abc", b"ab"));
        let mut bytes = vec![0xff; 64];
        bytes.truncate(17);
        key::clear_allocation(&mut bytes);
        assert_eq!(bytes, [0; 17]);
        // SAFETY: All 64 u8s were initialized before truncation and the allocation is unchanged.
        unsafe { bytes.set_len(64) };
        assert_eq!(bytes, [0; 64]);
    }
}
