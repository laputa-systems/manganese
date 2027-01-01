#[cfg(test)]
mod parity {
    use super::{ShaHashKind, end_parameter, hmac_sign, openssl, sha_digest, utf8_parameter};

    #[test]
    fn hashes_match_reference() {
        use ShaHashKind::*;
        for kind in [Sha1, Sha256, Sha384, Sha512, Sha3_256, Sha3_384, Sha3_512] {
            for length in [0, 1, 55, 56, 63, 64, 65, 111, 112, 127, 128, 129, 4097] {
                let message = vec![0x61; length];
                let old = openssl::digest(kind.name(), &message).ok().unwrap();
                assert_eq!(sha_digest(kind, &message).ok().unwrap(), old);
                for size in [0, 1, 16, 64, 65, 128, 129, 256] {
                    let key = vec![0x0b; size];
                    let params = [utf8_parameter(c"digest", kind.name()), end_parameter()];
                    let tag = openssl::mac(c"HMAC", &key, &message, old.len(), &params).ok().unwrap();
                    assert_eq!(hmac_sign(kind, &key, &message).ok().unwrap(), tag);
                }
            }
        }
    }
}
