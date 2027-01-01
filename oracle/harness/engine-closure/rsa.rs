#[cfg(test)]
mod rsa_checks {
    use super::*;
    use std::fs::{self, File};
    use std::io::Write;
    use std::path::PathBuf;

    fn import(der: &[u8], private: bool) -> KeyHandle {
        let (info, complete) = if private {
            parse_private_key_info(der).unwrap()
        } else {
            parse_subject_public_key_info(der).unwrap()
        };
        assert!(complete && info.algorithm() == Some(KeyAlgorithm::Rsa) && info.has_parameters());
        let KeyMaterial::Key(key) = info.into_material() else { panic!("expected RSA key"); };
        assert!(rsa_key_is_valid(&key).unwrap());
        assert!(rsa_export_der(&key).unwrap() == der);
        assert_eq!(rsa_read_key_metadata(&key).unwrap(), (2048, vec![1, 0, 1]));
        let stored = key.to_stored();
        let mut buffers: Vec<&[u8]> = stored.buffers().iter().map(|b| &**b).collect();
        assert_eq!(buffers.len(), if private { 8 } else { 2 });
        let copy = KeyHandle::from_stored(stored.tag, &buffers, None, false, None, None).unwrap();
        assert!(rsa_export_der(&copy).unwrap() == der);
        if private {
            buffers.swap(1, 2);
        }
        let jwk = rsa_key_from_components(private, &buffers).unwrap();
        assert!(rsa_export_der(&jwk).unwrap() == der);
        let fields = [
            RsaJwkInteger::Modulus, RsaJwkInteger::PublicExponent, RsaJwkInteger::PrivateExponent,
            RsaJwkInteger::Prime1, RsaJwkInteger::Prime2, RsaJwkInteger::Exponent1,
            RsaJwkInteger::Exponent2, RsaJwkInteger::Coefficient,
        ];
        for (component, bytes) in fields.into_iter().zip(buffers.iter()) {
            assert!(rsa_export_jwk_integer(&key, component).unwrap().as_deref() == Some(*bytes));
        }
        if private {
            buffers[7] = &[1];
            assert!(!rsa_key_from_components(true, &buffers).is_some_and(|k| rsa_key_is_valid(&k).unwrap()));
        }
        key
    }

    #[test]
    fn hydrogen_and_provider_round_trips() {
        let anchor = PathBuf::from(std::env::var_os("RSA_ANCHOR").unwrap());
        let fixture = |name: &str| fs::read(anchor.join(name)).unwrap();
        let message = fixture("message");
        let label = fixture("label");
        let public = import(&fixture("spki"), false);
        let private = import(&fixture("pkcs8"), true);
        let sha = ShaHashKind::Sha256;
        let pkcs1 = RsaSignaturePadding::Pkcs1;
        let pss = RsaSignaturePadding::Pss { salt_length: 20 };
        assert!(rsa_verify(sha, &public, pss, &message, &fixture("pss")).unwrap());
        assert!(rsa_verify(sha, &public, pkcs1, &message, &fixture("pkcs1")).unwrap());
        assert!(rsa_oaep_cipher(false, sha, &private, &label, &fixture("oaep")).unwrap() == message);
        assert!(rsa_oaep_cipher(false, sha, &private, &[], &fixture("oaep")).is_err());
        assert!(rsa_oaep_cipher(false, sha, &private, &label, &fixture("oaep")[..255]).is_err());
        assert!(rsa_oaep_cipher(true, sha, &public, &label, &[0; 191]).is_err());
        let invalid = RsaSignaturePadding::Pss { salt_length: u32::MAX };
        assert!(rsa_sign(sha, &private, invalid, &message).is_err());
        assert!(!rsa_verify(sha, &public, invalid, &message, &fixture("pss")).unwrap());
        let path = PathBuf::from(std::env::var_os("PROVIDER_VECTORS").unwrap());
        let mode = ProviderMode::from_env();
        let hashes = [ShaHashKind::Sha1, sha, ShaHashKind::Sha384, ShaHashKind::Sha512,
            ShaHashKind::Sha3_256, ShaHashKind::Sha3_384, ShaHashKind::Sha3_512];
        for (index, hash) in hashes.into_iter().enumerate() {
            let exchange = |kind: &str, bytes: Vec<u8>| {
                let file = path.join(format!("rsa-{index}-{kind}"));
                match mode {
                    ProviderMode::Write => {
                        File::create_new(file).unwrap().write_all(&bytes).unwrap();
                        bytes
                    }
                    ProviderMode::Read => fs::read(file).unwrap(),
                }
            };
            for (name, padding) in [("pkcs", pkcs1), ("pss", pss), ("zero", RsaSignaturePadding::Pss { salt_length: 0 })] {
                let sig = exchange(name, rsa_sign(hash, &private, padding, &message).unwrap());
                assert!(rsa_verify(hash, &public, padding, &message, &sig).unwrap(), "hash {index}, {name}");
                assert!(!rsa_verify(hash, &public, padding, &message[1..], &sig).unwrap());
                assert!(!rsa_verify(hash, &public, padding, &message, &sig[1..]).unwrap());
            }
            let encrypted = exchange("oaep", rsa_oaep_cipher(true, hash, &public, &label, &message).unwrap());
            assert_eq!(rsa_oaep_cipher(false, hash, &private, &label, &encrypted).unwrap(), message);
        }
        let pair = rsa_generate_key_pair(2048, &[1, 0, 1]).unwrap();
        let public = public_key_for_private_key(&pair.private_key).unwrap();
        assert_eq!(rsa_export_der(&pair.public_key).unwrap(), rsa_export_der(&public).unwrap());
        let signature = rsa_sign(sha, &pair.private_key, pss, &message).unwrap();
        assert!(rsa_verify(sha, &public, pss, &message, &signature).unwrap());
        assert!(!rsa_validate_public_exponent(&[0, 1], 2048));
        assert!(!rsa_validate_public_exponent(&[2], 2048));
        assert!(rsa_validate_public_exponent(&[0, 1, 0, 1], 2048));
        assert!(!rsa_validate_public_exponent(&[0xff], 8));
        assert!(rsa_validate_public_exponent(&[0xff], 9));
    }
}
