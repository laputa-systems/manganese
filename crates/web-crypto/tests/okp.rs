use web_crypto::{CryptoKey, DerivedKeyAlgorithm, Error, Extractability::Extractable, KeyUsage::*, OkpAlgorithm::*, OkpPrivateKey, OkpPublicKey};

fn hex(value: &str) -> Vec<u8> {
    value.as_bytes().chunks_exact(2).map(|pair| {
        u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap()
    }).collect()
}

#[test]
fn ed25519_rfc8032_empty_message() {
    let pkcs8 = hex(concat!("302e020100300506032b657004220420",
        "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60"));
    let spki = hex(concat!("302a300506032b6570032100",
        "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"));
    let signature = hex(concat!("e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155",
        "5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b"));
    let private = OkpPrivateKey::import_pkcs8(Ed25519, &pkcs8, Extractable, &[Sign]).unwrap();
    let public = OkpPublicKey::import_spki(Ed25519, &spki, Extractable, &[Verify]).unwrap();
    assert_eq!(private.sign(&[]).unwrap().as_slice(), signature);
    assert!(public.verify(&signature, &[]).unwrap());
    assert!(!public.verify(&signature, b"changed").unwrap());
    assert_eq!(private.export_pkcs8().unwrap(), pkcs8);
    assert_eq!(public.export_spki().unwrap(), spki);
}

#[test]
fn x25519_rfc7748_agreement_and_zero_peer_rejection() {
    let private = hex(concat!("302e020100300506032b656e04220420",
        "77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a"));
    let peer = hex("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f");
    let expected = hex("4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742");
    let private = OkpPrivateKey::import_pkcs8(X25519, &private, Extractable, &[DeriveKey, DeriveBits]).unwrap();
    let peer = OkpPublicKey::import_raw(X25519, &peer, Extractable, &[]).unwrap();
    let bad_peer = OkpPublicKey::import_raw(X25519, &[0; 32], Extractable, &[]).unwrap();
    assert_eq!(private.derive_bits(&peer, None).unwrap(), expected);
    assert_eq!(private.derive_bits(&peer, Some(4)).unwrap(), [0x40]);
    assert_eq!(private.derive_bits(&bad_peer, Some(0)), Err(Error::Operation));
    let derived = private.derive_key(&peer, DerivedKeyAlgorithm::AesCtr(128), Extractable, &[Encrypt]).unwrap();
    let CryptoKey::AesCtr(derived) = derived else { panic!("expected an AES-CTR key") };
    assert_eq!(derived.export_raw().unwrap(), expected[..16]);
}
