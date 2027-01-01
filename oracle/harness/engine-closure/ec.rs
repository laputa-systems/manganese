#[cfg(test)]
mod ec_checks {
    use super::*;
    use std::fs::{self, File};
    use std::io::Write;
    use std::path::PathBuf;

    fn key(seed: &[u8]) -> Result<KeyHandle, KeyDecodeError> {
        KeyHandle::from_stored(HandleTag::EcPrivate, &[seed], None, false, None, None)
    }

    fn round_trip(key: &KeyHandle, curve: EcCurve, private: bool) {
        let der = ec_export_der(key).unwrap();
        let (info, complete) = if private {
            parse_private_key_info(&der).unwrap()
        } else {
            parse_subject_public_key_info(&der).unwrap()
        };
        assert!(complete && info.algorithm() == Some(KeyAlgorithm::Ec) && info.named_curve() == Some(curve));
        let KeyMaterial::Key(restored) = info.into_material() else { panic!("expected EC key"); };
        assert!(ec_export_der(&restored).unwrap() == der);
        let stored = key.to_stored();
        let buffers: Vec<&[u8]> = stored.buffers().iter().map(|b| &**b).collect();
        assert_eq!(buffers.len(), if private { 3 } else { 2 });
        let copy = KeyHandle::from_stored(stored.tag, &buffers, None, private, None, None).unwrap();
        assert!(ec_export_der(&copy).unwrap() == der);
        let (x, y) = ec_export_public_coordinates(key).unwrap();
        let scalar = private.then(|| ec_export_private_scalar(key).unwrap());
        let copy = ec_key_from_coordinates(&x, &y, scalar.as_deref()).unwrap();
        assert!(ec_export_der(&copy).unwrap() == der);
        assert!(ec_key_from_coordinates(&x[1..], &y, None).is_none());
        if private {
            assert!(KeyHandle::from_stored(stored.tag, &buffers, Some(&[1, 2, 3]), true, None, None).is_err());
        }
        let point = ec_export_uncompressed(key).unwrap();
        let mut compressed = x;
        compressed.insert(0, 2 | (y.last().unwrap() & 1));
        for encoded in [&point, &compressed] {
            let public = ec_parse_raw_public_key(encoded).unwrap();
            assert_eq!(ec_export_uncompressed(&public).unwrap(), point);
        }
    }

    #[test]
    fn keys_agreement_and_prehashes() {
        let directory = PathBuf::from(std::env::var_os("PROVIDER_VECTORS").unwrap());
        let mode = ProviderMode::from_env();
        for (curve, width) in [(EcCurve::P256, 32), (EcCurve::P384, 48), (EcCurve::P521, 66)] {
            let mut seed = vec![1; width];
            let private = key(&seed).unwrap();
            let public = public_key_for_private_key(&private).unwrap();
            assert!(ec_key_is_valid(curve, &private) && ec_key_is_valid(curve, &public));
            assert_eq!(ec_public_key_scalar_size(&public), width);
            assert!(ec_export_private_scalar(&private).unwrap() == seed);
            round_trip(&private, curve, true);
            round_trip(&public, curve, false);
            let generated = ec_generate_key_pair(curve).unwrap();
            assert!(ec_compute_coordinate(&generated.private_key, &public).unwrap().as_ref()
                == ec_compute_coordinate(&private, &generated.public_key).unwrap().as_ref());
            assert!(key(&vec![0; width]).is_err());
            assert!(key(&vec![0xff; width]).is_err());
            assert!(key(&seed[1..]).is_err());
            seed[width - 1] = 2;
            let peer = public_key_for_private_key(&key(&seed).unwrap()).unwrap();
            let (x, y) = ec_export_public_coordinates(&public).unwrap();
            assert!(ec_key_from_coordinates(&x, &y, Some(&seed)).is_none());
            let point = ec_export_uncompressed(&public).unwrap();
            let secret = ec_compute_coordinate(&private, &peer).unwrap();
            assert_eq!(secret.len(), width);
            let hash = sha_digest(ShaHashKind::Sha256, &secret).unwrap();
            let path = |name: &str| directory.join(format!("ec-{width}-{name}"));
            for (field, value) in [("point", point), ("private", ec_export_der(&private).unwrap()),
                ("public", ec_export_der(&public).unwrap()), ("agreement", hash)] {
                match mode {
                    ProviderMode::Write => File::create_new(path(field)).unwrap().write_all(&value).unwrap(),
                    ProviderMode::Read => assert!(value == fs::read(path(field)).unwrap()),
                }
            }
            for size in [20, 32, 48, 64] {
                let digest = vec![0xab; size];
                let signature = ec_sign(&private, &digest).unwrap();
                assert_eq!(signature.len(), width * 2);
                assert!(ec_verify(&public, &digest, &signature).unwrap());
                assert!(!ec_verify(&public, &digest, &signature[1..]).unwrap());
                assert!(!ec_verify(&peer, &digest, &signature).unwrap());
                let file = path(&format!("signature-{size}"));
                match mode {
                    ProviderMode::Write => File::create_new(file).unwrap().write_all(&signature).unwrap(),
                    ProviderMode::Read => assert!(ec_verify(&public, &digest, &fs::read(file).unwrap()).unwrap()),
                }
            }
        }
        let peer = public_key_for_private_key(&key(&[1; 48]).unwrap()).unwrap();
        assert!(ec_compute_coordinate(&key(&[1; 32]).unwrap(), &peer).is_err());
    }
}
