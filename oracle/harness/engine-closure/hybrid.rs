#[cfg(test)]
mod hybrid_checks {
    use super::*;
    use std::fs::{self, File};
    use std::io::Write;
    use std::path::PathBuf;

    #[test]
    fn exchange_with_other_provider() {
        let directory = PathBuf::from(std::env::var_os("HYBRID_VECTORS").unwrap());
        let record = std::env::var("HYBRID_MODE").unwrap();
        let kinds = [HybridKemKind::MlKem768P256, HybridKemKind::MlKem768X25519, HybridKemKind::MlKem1024P384];
        for (index, kind) in kinds.into_iter().enumerate() {
            let pair = hybrid_kem_generate_key_pair(kind).unwrap();
            let (key, ciphertext) = hybrid_kem_encapsulate(&pair.public_key).unwrap();
            assert!(hybrid_kem_decapsulate(&pair.private_key, &ciphertext).unwrap() == key);
            assert!(hybrid_kem_decapsulate(&pair.private_key, &ciphertext[1..]).is_err());
            for (case, seed) in [[0; 32], std::array::from_fn(|i| i as u8)].iter().enumerate() {
                assert!(hybrid_kem_private_key_from_seed(kind, &seed[1..]).is_err());
                let private = hybrid_kem_private_key_from_seed(kind, seed).unwrap();
                let bytes = hybrid_kem_public_bytes(&private);
                let public = hybrid_kem_read_public_key(kind, bytes).unwrap();
                assert!(hybrid_kem_read_public_key(kind, &bytes[1..]).is_none());
                assert!(hybrid_kem_seed_bytes(&private) == seed);
                for handle in [&public, &private] {
                    let stored = handle.to_stored();
                    let buffers: Vec<&[u8]> = stored.buffers().iter().map(|b| &**b).collect();
                    let restored = KeyHandle::from_stored(stored.tag, &buffers, None, false, None, Some(kind)).unwrap();
                    assert_eq!(hybrid_kem_public_bytes(&restored), bytes);
                    if buffers.len() == 2 {
                        assert!(hybrid_kem_seed_bytes(&restored) == seed);
                        let foreign = hybrid_kem_public_bytes(&pair.public_key);
                        assert!(KeyHandle::from_stored(stored.tag, &[seed, foreign], None, false, None, Some(kind)).is_err());
                    }
                }
                let path = |field| directory.join(format!("{index}-{case}-{field}"));
                match record.as_str() {
                    "write" => {
                        let (secret, ct) = hybrid_kem_encapsulate(&public).unwrap();
                        let digest = sha_digest(ShaHashKind::Sha256, &secret).unwrap();
                        for (name, data) in [("public", bytes), ("ct", &ct), ("digest", &digest)] {
                            File::create_new(path(name)).unwrap().write_all(data).unwrap();
                        }
                    }
                    "read" => {
                        assert_eq!(bytes, fs::read(path("public")).unwrap());
                        let ct = fs::read(path("ct")).unwrap();
                        let secret = hybrid_kem_decapsulate(&private, &ct).unwrap();
                        assert_eq!(secret.len(), 32);
                        let digest = sha_digest(ShaHashKind::Sha256, &secret).unwrap();
                        assert_eq!(digest, fs::read(path("digest")).unwrap());
                    }
                    _ => panic!("unknown comparison mode"),
                }
            }
        }
    }
}
