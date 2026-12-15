use web_crypto::{EcAlgorithm::*, EcPrivateKey, EcPublicKey, Error, Extractability::Extractable, HashAlgorithm, KeyUsage::*, NamedCurve::*};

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

fn der(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    if body.len() < 0x80 {
        out.push(body.len() as u8);
    } else {
        let len_bytes = body.len().to_be_bytes();
        let start = len_bytes.iter().position(|&b| b != 0).unwrap();
        out.push(0x80 | (len_bytes.len() - start) as u8);
        out.extend_from_slice(&len_bytes[start..]);
    }
    out.extend_from_slice(body);
    out
}

fn asn1_uint(bytes: &[u8]) -> Vec<u8> {
    let start = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len() - 1);
    let trimmed = &bytes[start..];
    let mut body = Vec::with_capacity(trimmed.len() + 1);
    if trimmed[0] & 0x80 != 0 {
        body.push(0);
    }
    body.extend_from_slice(trimmed);
    der(0x02, &body)
}

fn explicit_p256_params(include_cofactor: bool, seed: Option<&[u8]>, compressed_base: bool) -> Vec<u8> {
    let prime = hex("ffffffff00000001000000000000000000000000ffffffffffffffffffffffff");
    let a = hex("ffffffff00000001000000000000000000000000fffffffffffffffffffffffc");
    let b = hex("5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604b");
    let g_uncompressed = hex(concat!(
        "04",
        "6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296",
        "4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5",
    ));
    let g_compressed = hex("036b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296");
    let order = hex("ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551");
    let field = der(0x30, &[hex("06072a8648ce3d0101"), asn1_uint(&prime)].concat());
    let mut curve_body = [der(0x04, &a), der(0x04, &b)].concat();
    if let Some(seed) = seed {
        curve_body.extend_from_slice(seed);
    }
    let curve = der(0x30, &curve_body);
    let base = der(0x04, if compressed_base { &g_compressed } else { &g_uncompressed });
    let mut body = [asn1_uint(&[1]), field, curve, base, asn1_uint(&order)].concat();
    if include_cofactor {
        body.extend_from_slice(&asn1_uint(&[1]));
    }
    der(0x30, &body)
}

#[test]
fn pkcs8_explicit_p256_parameters_import_and_export_as_named_curve() {
    let g = hex(concat!(
        "04",
        "6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296",
        "4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5",
    ));
    let mut scalar = [0u8; 32];
    scalar[31] = 1;
    let ec_priv = |inner_params: Option<&[u8]>| {
        let mut body = [hex("020101"), der(0x04, &scalar)].concat();
        if let Some(params) = inner_params {
            body.extend_from_slice(&der(0xa0, params));
        }
        body.extend_from_slice(&der(0xa1, &der(0x03, &[&[0], g.as_slice()].concat())));
        der(0x30, &body)
    };
    let pkcs8 = |alg_params: &[u8], inner: &[u8]| {
        der(0x30, &[hex("020100"), der(0x30, &[hex("06072a8648ce3d0201"), alg_params.to_vec()].concat()), der(0x04, inner)].concat())
    };
    let named_oid = hex("06082a8648ce3d030107");
    let explicit = explicit_p256_params(true, None, false);
    let named_key = EcPrivateKey::import_pkcs8(Ecdsa(P256), &pkcs8(&named_oid, &ec_priv(None)), Extractable, &[Sign]).unwrap();

    for doc in [
        pkcs8(&explicit, &ec_priv(None)),
        pkcs8(&explicit_p256_params(false, Some(&hex("0300")), false), &ec_priv(None)),
        pkcs8(&named_oid, &ec_priv(Some(&explicit))),
        pkcs8(&explicit, &ec_priv(Some(&explicit))),
    ] {
        let imported = EcPrivateKey::import_pkcs8(Ecdsa(P256), &doc, Extractable, &[Sign]).unwrap();
        assert_eq!(imported.export_pkcs8().unwrap(), named_key.export_pkcs8().unwrap());
    }

    assert_eq!(
        EcPrivateKey::import_pkcs8(Ecdsa(P384), &pkcs8(&explicit, &ec_priv(None)), Extractable, &[Sign]).unwrap_err(),
        Error::EcIncorrectCurve
    );
    assert_eq!(
        EcPrivateKey::import_pkcs8(Ecdsa(P256), &pkcs8(&explicit_p256_params(true, None, true), &ec_priv(None)), Extractable, &[Sign]).unwrap_err(),
        Error::Data
    );
    let spki = der(0x30, &[der(0x30, &[hex("06072a8648ce3d0201"), explicit].concat()), der(0x03, &[&[0], g.as_slice()].concat())].concat());
    assert_eq!(EcPublicKey::import_spki(Ecdsa(P256), &spki, Extractable, &[Verify]).unwrap_err(), Error::Data);
}

#[test]
fn pkcs8_ec_private_key_rejects_unknown_or_duplicate_context_tags() {
    let g = hex(concat!(
        "04",
        "6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296",
        "4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5",
    ));
    let mut scalar = [0u8; 32];
    scalar[31] = 1;
    let named_oid = hex("06082a8648ce3d030107");
    let pub_a1 = der(0xa1, &der(0x03, &[&[0], g.as_slice()].concat()));
    let pkcs8 = |inner: &[u8]| {
        der(0x30, &[hex("020100"), der(0x30, &[hex("06072a8648ce3d0201"), named_oid.clone()].concat()), der(0x04, inner)].concat())
    };

    let primitive_tag0 = der(0x30, &[hex("020101"), der(0x04, &scalar), hex("80046a756e6b"), pub_a1.clone()].concat());
    assert_eq!(EcPrivateKey::import_pkcs8(Ecdsa(P256), &pkcs8(&primitive_tag0), Extractable, &[Sign]).unwrap_err(), Error::Data);

    let mut bad_explicit = explicit_p256_params(true, None, false);
    bad_explicit[20] ^= 1;
    let duplicate_tag0 = der(
        0x30,
        &[hex("020101"), der(0x04, &scalar), der(0xa0, &named_oid), der(0xa0, &bad_explicit), pub_a1].concat(),
    );
    assert_eq!(EcPrivateKey::import_pkcs8(Ecdsa(P256), &pkcs8(&duplicate_tag0), Extractable, &[Sign]).unwrap_err(), Error::Data);
}
