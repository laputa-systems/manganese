#[cfg(test)]
mod xof_parity {
    use super::{CShakeKind, CryptoError, KmacKind, cshake_digest, donor, kmac_sign};

    fn outcome(result: Result<Vec<u8>, CryptoError>) -> Result<Vec<u8>, core::mem::Discriminant<CryptoError>> {
        result.map_err(|err| core::mem::discriminant(&err))
    }

    #[test]
    fn cshake_matches_donor() {
        let binary = [0, 255, 0, 42];
        let long = vec![0x5a; 168];
        let params: [Option<&[u8]>; 5] = [
            None,
            Some(b""),
            Some(b"Email Signature"),
            Some(&binary),
            Some(&long),
        ];
        for kind in 0..2 {
            for len in [0, 1, 135, 136, 137, 167, 168, 169, 4097] {
                let data = vec![0xa5; len];
                for &custom in &params {
                    for &name in &params {
                        for bits in [0, 1, 7, 8, 128, 1088, 1344, 1352, 4096] {
                            let k = || {
                                if kind == 0 {
                                    CShakeKind::CShake128
                                } else {
                                    CShakeKind::CShake256
                                }
                            };
                            assert_eq!(
                                outcome(cshake_digest(k(), &data, bits, custom, name)),
                                outcome(donor::cshake_digest(k(), &data, bits, custom, name)),
                                "kind={kind} data={len} bits={bits} custom={:?} name={:?}",
                                custom.map(<[u8]>::len),
                                name.map(<[u8]>::len)
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn realistic_messages_match_donor() {
        let sequence: Vec<u8> = (0..=255).collect();
        let messages: [&[u8]; 4] = [
            b"abc",
            b"The quick brown fox jumps over the lazy dog",
            b"\0browser\xff payload\0",
            &sequence,
        ];
        for message in messages {
            for kind in 0..2 {
                let ckind = || {
                    if kind == 0 {
                        CShakeKind::CShake128
                    } else {
                        CShakeKind::CShake256
                    }
                };
                assert_eq!(
                    outcome(cshake_digest(
                        ckind(),
                        message,
                        512,
                        Some(b"Email Signature"),
                        Some(b"function")
                    )),
                    outcome(donor::cshake_digest(
                        ckind(),
                        message,
                        512,
                        Some(b"Email Signature"),
                        Some(b"function")
                    ))
                );
                let kkind = if kind == 0 {
                    KmacKind::Kmac128
                } else {
                    KmacKind::Kmac256
                };
                let key = b"a realistic 32-byte secret key!!";
                assert_eq!(
                    outcome(kmac_sign(kkind, key, message, 256, Some(b"application"))),
                    outcome(donor::kmac_sign(kkind, key, message, 256, Some(b"application")))
                );
            }
        }
    }

    #[test]
    fn kmac_matches_donor() {
        let custom512 = vec![0x55; 512];
        let custom513 = vec![0x55; 513];
        let customs: [Option<&[u8]>; 5] = [
            None,
            Some(b""),
            Some(b"\0binary\xff"),
            Some(&custom512),
            Some(&custom513),
        ];
        for kind in [KmacKind::Kmac128, KmacKind::Kmac256] {
            for key_len in [0, 1, 3, 4, 16, 32, 511, 512, 513] {
                let key = vec![0x0b; key_len];
                for msg_len in [0, 1, 135, 136, 167, 168, 169, 4097] {
                    let msg = vec![0xa5; msg_len];
                    for &custom in &customs {
                        for bits in [0, 1, 7, 8, 128, 256, 1088, 1344, 1352] {
                            assert_eq!(
                                outcome(kmac_sign(kind, &key, &msg, bits, custom)),
                                outcome(donor::kmac_sign(kind, &key, &msg, bits, custom)),
                                "key={key_len} message={msg_len} bits={bits} custom={:?}",
                                custom.map(<[u8]>::len)
                            );
                        }
                    }
                }
            }
            // Largest accepted output and the first larger byte-aligned output.
            for bits in [0xff_fff8, 0x100_0000] {
                assert_eq!(
                    outcome(kmac_sign(kind, &[7; 32], b"limit", bits, None)),
                    outcome(donor::kmac_sign(kind, &[7; 32], b"limit", bits, None)),
                    "bits={bits}"
                );
            }
        }
    }
}
