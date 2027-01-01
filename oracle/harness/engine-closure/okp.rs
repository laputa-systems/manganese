#[cfg(test)]
mod okp_checks {
    use super::*;

    const CURVES: [(OkpCurve, &CStr, usize); 4] = [
        (OkpCurve::Ed25519, c"ED25519", 32),
        (OkpCurve::X25519, c"X25519", 32),
        (OkpCurve::Ed448, c"ED448", 57),
        (OkpCurve::X448, c"X448", 56),
    ];

    #[test]
    fn stored_keys_and_der_match_the_donor() {
        for (curve, name, size) in CURVES {
            for len in [0, size - 1, size, size + 1, 64] {
                let bytes = vec![0x41; len];
                let private = okp_key_from_raw(curve, true, &bytes);
                let public = okp_key_from_raw(curve, false, &bytes);
                assert_eq!(private.is_ok(), Pkey::from_raw_private_key(name, &bytes).is_ok());
                assert_eq!(public.is_ok(), Pkey::from_raw_public_key(name, &bytes).is_ok());
                if len != size {
                    assert!(private.is_err() && public.is_err());
                }
            }

            let pair = okp_generate_key_pair(curve).unwrap();
            let second = okp_generate_key_pair(curve).unwrap();
            assert_ne!(okp_raw_public_key(&pair.public_key).unwrap(), okp_raw_public_key(&second.public_key).unwrap());
            let seed = okp_raw_private_key(&pair.private_key).unwrap();
            assert_eq!(seed.len(), size);
            let donor = Pkey::from_raw_private_key(name, &seed).unwrap();
            let bytes = donor.raw_public_key().unwrap();
            assert_eq!(okp_raw_public_key(&pair.private_key).unwrap(), bytes);
            assert_eq!(okp_raw_public_key(&pair.public_key).unwrap(), bytes);
            assert!(okp_raw_private_key(&pair.public_key).is_err());
            let extracted = public_key_for_private_key(&pair.private_key).unwrap();
            assert_eq!(okp_raw_public_key(&extracted).unwrap(), bytes);
            assert!(public_key_for_private_key(&pair.public_key).is_none());
            assert_eq!(okp_export_der(&pair.public_key).unwrap(), donor.public_key_info().unwrap());
            let expected_pkcs8 = der::private_key_info(
                KeyAlgorithm::Okp(curve).oid(), None, &der::element(der::OCTET_STRING, &[&seed]),
            );
            assert_eq!(okp_export_der(&pair.private_key).unwrap(), expected_pkcs8);

            for (key, tag, raw) in [
                (&pair.private_key, HandleTag::OkpPrivate, &seed[..]),
                (&pair.public_key, HandleTag::OkpPublic, &bytes[..]),
            ] {
                let stored = key.to_stored();
                assert!(stored.tag == tag);
                assert_eq!(stored.buffers().len(), 1);
                assert!(stored.buffers()[0][..] == *raw);
                let restored = KeyHandle::from_stored(tag, &[raw], None, false, Some(curve), None).unwrap();
                assert_eq!(okp_export_der(&restored).unwrap(), okp_export_der(key).unwrap());
                assert!(KeyHandle::from_stored(tag, &[raw], None, false, None, None).is_err());
                assert!(KeyHandle::from_stored(tag, &[&raw[1..]], None, false, Some(curve), None).is_err());
            }
        }
    }

    #[test]
    fn signatures_interoperate() {
        for (curve, name, size) in CURVES {
            if !matches!(curve, OkpCurve::Ed25519 | OkpCurve::Ed448) {
                continue;
            }
            for &byte in &[1, 59, 177] {
                let seed = vec![byte; size];
                let private = okp_key_from_raw(curve, true, &seed).unwrap();
                let donor = Pkey::from_raw_private_key(name, &seed).unwrap();
                let raw = donor.raw_public_key().unwrap();
                let public = okp_key_from_raw(curve, false, &raw).unwrap();
                let verifier = Pkey::from_raw_public_key(name, &raw).unwrap();
                if curve == OkpCurve::Ed448 {
                    let message = b"message";
                    let valid = okp_sign(&private, message, b"").unwrap();
                    let context = [0; 256];
                    let params = openssl::context_string_parameters(&context);
                    assert!(openssl::digest_sign(&donor, None, &params, message).is_err());
                    assert!(okp_sign(&private, message, &context).is_err());
                    assert!(openssl::digest_verify(&verifier, None, &params, message, &valid).is_err());
                    assert!(okp_verify(&public, &valid, message, &context).is_err());
                }
                for context in [b"".as_slice(), b"application", &[0xa5; 255]] {
                    for length in [0, 1, 127, 128, 1025] {
                        let message = vec![33; length];
                        let signature = okp_sign(&private, &message, context).unwrap();
                        let params = openssl::context_string_parameters(context);
                        let empty = [end_parameter()];
                        let parameters = if curve == OkpCurve::Ed448 { &params[..] } else { &empty[..] };
                        assert_eq!(signature, openssl::digest_sign(&donor, None, parameters, &message).unwrap());
                        assert!(openssl::digest_verify(&verifier, None, parameters, &message, &signature).unwrap());
                        assert!(okp_verify(&public, &signature, &message, context).unwrap());
                        if curve == OkpCurve::Ed448 {
                            assert!(!okp_verify(&public, &signature, &message, b"other").unwrap());
                        }
                        assert!(!okp_verify(&public, &signature, b"other", context).unwrap());
                        assert!(!okp_verify(&public, &signature[1..], &message, context).unwrap());
                        assert!(!okp_verify(&public, &vec![0; signature.len()], &message, context).unwrap());
                    }
                }
            }
        }
    }

    #[test]
    fn ed25519_rejects_an_invalid_public_encoding_on_verify() {
        let pair = okp_generate_key_pair(OkpCurve::Ed25519).unwrap();
        let signature = okp_sign(&pair.private_key, b"message", b"").unwrap();
        assert!(okp_verify(&pair.public_key, &signature, b"message", b"").unwrap());
        for bytes in [[0; 32], [0xff; 32]] {
            let imported = okp_key_from_raw(OkpCurve::Ed25519, false, &bytes).unwrap();
            assert_eq!(okp_raw_public_key(&imported).unwrap(), bytes);
            assert!(!okp_verify(&imported, &signature, b"message", b"").unwrap());
        }
    }

    #[test]
    fn agreements_interoperate() {
        for (curve, name, size) in CURVES {
            if !matches!(curve, OkpCurve::X25519 | OkpCurve::X448) {
                continue;
            }
            for &byte in &[1, 59, 177] {
                let seed = vec![byte; size];
                let private = okp_key_from_raw(curve, true, &seed).unwrap();
                let donor = Pkey::from_raw_private_key(name, &seed).unwrap();
                let pair = okp_generate_key_pair(curve).unwrap();
                assert_eq!(&*okp_raw_private_key(&private).unwrap(), &seed[..]);
                let peer = Pkey::from_raw_public_key(name, &okp_raw_public_key(&pair.public_key).unwrap()).unwrap();
                let expected = openssl::derive(&donor, &peer, false).unwrap();
                let actual = okp_compute_coordinate(&private, &pair.public_key).unwrap();
                assert!(actual[..] == expected[..]);
                let public = public_key_for_private_key(&private).unwrap();
                assert!(okp_compute_coordinate(&pair.private_key, &public).unwrap()[..] == expected[..]);
                let empty = okp_key_from_raw(curve, false, &vec![0; size]).unwrap();
                assert!(okp_compute_coordinate(&private, &empty).is_err());
                assert!(okp_sign(&private, b"message", b"").is_err());
                assert!(okp_verify(&public, b"", b"message", b"").is_err());
            }
        }
        let ed = okp_generate_key_pair(OkpCurve::Ed25519).unwrap();
        let x = okp_generate_key_pair(OkpCurve::X25519).unwrap();
        assert!(okp_compute_coordinate(&ed.private_key, &x.public_key).is_err());
        assert!(okp_compute_coordinate(&x.private_key, &ed.public_key).is_err());
    }
}
