use web_crypto::{EcAlgorithm::*, EcPrivateKey, EcPublicKey, Extractability::Extractable, HashAlgorithm, KeyUsage::*, NamedCurve::*};

fn hex(value: &str) -> Vec<u8> {
    value.as_bytes().chunks_exact(2).map(|pair| {
        u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap()
    }).collect()
}

#[test]
fn p256_ecdsa_rfc6979_sha256_sample() {
    let point = hex(concat!("04",
        "60fed4ba255a9d31c961eb74c6356d68c049b8923b61fa6ce669622e60f29fb6",
        "7903fe1008b8bc99a41ae9e95628bc64f2f1b20c2d7e9f5177a3c294d4462299"));
    let mut signature = hex(concat!(
        "efd48b2aacb6a8fd1140dd9cd45e81d69d2c877b56aaf991c34d0ea84eaf3716",
        "f7cb1c942d657c41d436c7a1b6e29f65f3e900dbb9aff4064dc4ab2f843acda8"));
    let key = EcPublicKey::import_raw(Ecdsa(P256), &point, Extractable, &[Verify]).unwrap();
    assert!(key.verify(HashAlgorithm::Sha256, &signature, b"sample").unwrap());
    signature[0] ^= 1;
    assert!(!key.verify(HashAlgorithm::Sha256, &signature, b"sample").unwrap());
}

#[test]
fn p384_ecdh_generator_x_coordinate() {
    let point = hex(concat!("04",
        "aa87ca22be8b05378eb1c71ef320ad746e1d3b628ba79b9859f741e082542a385502f25dbf55296c3a545e3872760ab7",
        "3617de4a96262c6f5d9e98bf9292dc29f8f41dbd289a147ce9da3113b5f0b8c00a60b1ce1d7e819d7a431d7c90ea0e5f"));
    let mut der = hex("304e020100301006072a8648ce3d020106052b81040022043730350201010430");
    der.extend_from_slice(&[0; 47]);
    der.push(1);
    let private = EcPrivateKey::import_pkcs8(Ecdh(P384), &der, Extractable, &[DeriveBits]).unwrap();
    let peer = EcPublicKey::import_raw(Ecdh(P384), &point, Extractable, &[]).unwrap();
    assert_eq!(private.derive_bits(&peer, None).unwrap(), point[1..49]);
    assert_eq!(private.derive_bits(&peer, Some(4)).unwrap(), [0xa0]);
}
