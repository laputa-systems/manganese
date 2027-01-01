#[cfg(test)]
mod chacha20_poly1305_tests {
    use super::{CryptoError, chacha20_poly1305_cipher, donor};

    fn error(result: Result<Vec<u8>, CryptoError>) -> &'static str {
        result.unwrap_err().message()
    }

    #[test]
    fn same_records_and_errors_as_the_ladybird_provider() {
        let key = [0x80; 32];
        let nonce = [0x19; 12];
        for aad in [b"".as_slice(), b"example header"] {
            for size in [0, 1, 15, 16, 17, 63, 64, 65, 4097] {
                let message = (0..size).map(|n| n as u8).collect::<Vec<_>>();
                let mut record = donor::chacha20_poly1305_cipher(true, &key, &nonce, &message, aad).unwrap();
                let sealed = chacha20_poly1305_cipher(true, &key, &nonce, &message, aad).unwrap();
                assert_eq!(sealed, record);
                assert_eq!(chacha20_poly1305_cipher(false, &key, &nonce, &record, aad).unwrap(), message);
                assert_eq!(donor::chacha20_poly1305_cipher(false, &key, &nonce, &sealed, aad).unwrap(), message);
                record[size] ^= 1;
                assert_eq!(
                    error(chacha20_poly1305_cipher(false, &key, &nonce, &record, aad)),
                    error(donor::chacha20_poly1305_cipher(false, &key, &nonce, &record, aad))
                );
            }
        }
        for (key_length, nonce_length) in [(31, 12), (33, 12), (32, 11), (32, 13), (32, 12)] {
            let key = vec![0; key_length];
            let iv = vec![0; nonce_length];
            let short = [0; 15];
            assert_eq!(
                error(chacha20_poly1305_cipher(false, &key, &iv, &short, &[])),
                error(donor::chacha20_poly1305_cipher(false, &key, &iv, &short, &[]))
            );
        }
    }
}
