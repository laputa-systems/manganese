#[cfg(test)]
mod key_info_checks {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn envelope(algorithm: KeyAlgorithm, encoded: &[u8], private: bool) -> KeyMaterial {
        let parse = if private { parse_private_key_info } else { parse_subject_public_key_info };
        let (info, complete) = parse(encoded).unwrap();
        assert!(complete && info.algorithm() == Some(algorithm));
        assert_eq!(info.has_parameters(), matches!(algorithm, KeyAlgorithm::Rsa | KeyAlgorithm::Ec));
        assert_eq!(info.named_curve().is_some(), algorithm == KeyAlgorithm::Ec);
        let mut trailing = encoded.to_vec();
        trailing.push(0);
        assert!(!parse(&trailing).unwrap().1);
        assert!(parse(&encoded[..encoded.len() - 1]).is_err());
        assert!(parse(&[]).is_err());
        info.into_material()
    }

    #[test]
    fn okp_envelopes_and_attributes() {
        for (curve, size) in [
            (OkpCurve::Ed25519, 32), (OkpCurve::X25519, 32), (OkpCurve::Ed448, 57), (OkpCurve::X448, 56),
        ] {
            let algorithm = KeyAlgorithm::Okp(curve);
            let bytes = vec![0x41; size];
            let inner = der::element(der::OCTET_STRING, &[&bytes]);
            for private in [false, true] {
                let encode = if private { der::private_key_info } else { der::subject_public_key_info };
                let payload = if private { &inner } else { &bytes };
                let canonical = encode(algorithm.oid(), None, payload);
                let key = okp_key_from_raw(curve, private, &bytes).unwrap();
                assert_eq!(okp_export_der(&key).unwrap(), canonical);
                let KeyMaterial::Raw(raw) = envelope(algorithm, &canonical, private) else { panic!("expected raw key"); };
                assert_eq!(&*raw, payload);
                let parse = if private { parse_private_key_info } else { parse_subject_public_key_info };
                assert!(parse(&encode(algorithm.oid(), Some(&der::NULL), payload)).is_err());
                assert!(parse(&encode(algorithm.oid(), None, &payload[1..])).is_err());
            }

            let mut private = der::private_key_info(algorithm.oid(), None, &inner);
            assert!(private.len() < 100 && private[1] as usize == private.len() - 2);
            let attribute = |id, values: &[u8]| der::element(der::SEQUENCE, &[
                &der::object_identifier(&[0x2a, 0x03, id]),
                &der::element(0x31, &[values]),
            ]);
            let first = attribute(4, &[der::INTEGER, 1, 42]);
            let second = attribute(5, &[der::INTEGER, 1, 43]);
            let ordered = attribute(4, &[der::INTEGER, 1, 42, der::INTEGER, 1, 43]);
            let reversed = attribute(4, &[der::INTEGER, 1, 43, der::INTEGER, 1, 42]);
            let with_field = |field: &[u8]| der::element(der::SEQUENCE, &[&private[2..], field]);
            for attrs in [vec![], vec![&first[..]], vec![&first, &second], vec![&ordered]] {
                let valid = with_field(&der::element(0xa0, &attrs));
                envelope(algorithm, &valid, true);
            }
            for invalid in [
                vec![0xa0, 2, 5, 0], vec![0xa1, 0],
                der::element(0xa0, &[&second, &first]), der::element(0xa0, &[&reversed]),
            ] {
                assert!(parse_private_key_info(&with_field(&invalid)).is_err());
            }
            private[4] = 1;
            assert!(parse_private_key_info(&private).is_err());
        }
    }

    #[test]
    fn named_curve_and_sec1_forms() {
        for (curve, width, oid) in [
            (EcCurve::P256, 32, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 3, 1, 7][..]),
            (EcCurve::P384, 48, &[0x2b, 0x81, 4, 0, 0x22]),
            (EcCurve::P521, 66, &[0x2b, 0x81, 4, 0, 0x23]),
        ] {
            let scalar = vec![1; width];
            let private = KeyHandle::from_stored(HandleTag::EcPrivate, &[&scalar], None, false, None, None).unwrap();
            let point = ec_export_uncompressed(&private).unwrap();
            let mut compressed = point[..=width].to_vec();
            compressed[0] = 2 | (point.last().unwrap() & 1);
            let params = der::object_identifier(oid);
            let algorithm = KeyAlgorithm::Ec;
            for public in [&point, &compressed] {
                let encoded = der::subject_public_key_info(algorithm.oid(), Some(&params), public);
                let KeyMaterial::Key(key) = envelope(algorithm, &encoded, false) else { panic!("expected EC key"); };
                assert!(ec_key_is_valid(curve, &key));
                assert_eq!(ec_export_uncompressed(&key).unwrap(), point);
            }
            for inner_params in [vec![], der::element(0xa0, &[&params])] {
                for public in [None, Some(&point), Some(&compressed)] {
                    let field = public.map(|bytes| der::element(0xa1, &[&der::element(der::BIT_STRING, &[&[0], bytes])]));
                    let sec1 = der::element(der::SEQUENCE, &[
                        &[der::INTEGER, 1, 1], &der::element(der::OCTET_STRING, &[&scalar]),
                        &inner_params, field.as_deref().unwrap_or_default(),
                    ]);
                    let encoded = der::private_key_info(algorithm.oid(), Some(&params), &sec1);
                    let KeyMaterial::Key(key) = envelope(algorithm, &encoded, true) else { panic!("expected EC key"); };
                    assert!(ec_key_is_valid(curve, &key));
                    assert_eq!(ec_export_private_scalar(&key).unwrap(), scalar);
                }
            }
            for parameters in [None, Some(&der::NULL[..])] {
                let invalid = der::subject_public_key_info(algorithm.oid(), parameters, &point);
                assert!(parse_subject_public_key_info(&invalid).is_err());
            }
        }
    }

    #[test]
    fn rsa_and_module_lattice_containers() {
        let anchor = PathBuf::from(std::env::var_os("RSA_ANCHOR").unwrap());
        for (name, private) in [("spki", false), ("pkcs8", true)] {
            let encoded = fs::read(anchor.join(name)).unwrap();
            let KeyMaterial::Key(key) = envelope(KeyAlgorithm::Rsa, &encoded, private) else { panic!("expected RSA key"); };
            assert!(rsa_key_is_valid(&key).unwrap());
        }
        for algorithm in [
            KeyAlgorithm::MlDsa(MlDsaSize::MlDsa44), KeyAlgorithm::MlDsa(MlDsaSize::MlDsa65),
            KeyAlgorithm::MlDsa(MlDsaSize::MlDsa87), KeyAlgorithm::MlKem(MlKemSize::MlKem512),
            KeyAlgorithm::MlKem(MlKemSize::MlKem768), KeyAlgorithm::MlKem(MlKemSize::MlKem1024),
        ] {
            let pair = match algorithm {
                KeyAlgorithm::MlDsa(size) => mldsa_generate_key_pair(size),
                KeyAlgorithm::MlKem(size) => mlkem_generate_key_pair(size),
                _ => unreachable!(),
            }.unwrap();
            let public = ml_export_der(&pair.public_key, algorithm).unwrap();
            let private = ml_export_der(&pair.private_key, algorithm).unwrap();
            assert!(matches!(envelope(algorithm, &public, false), KeyMaterial::Raw(_)));
            assert!(matches!(envelope(algorithm, &private, true), KeyMaterial::Key(_)));
            let short = der::subject_public_key_info(algorithm.oid(), None, &[1]);
            assert_eq!(parse_subject_public_key_info(&short).is_ok(), matches!(algorithm, KeyAlgorithm::MlKem(_)));
        }
    }
}
