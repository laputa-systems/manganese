use web_crypto::{Error, Extractability, HashAlgorithm, HmacKey, JsonWebKey, KeyUsage};

fn import(raw: bool, bytes: &[u8], length: Option<u32>, usages: &[KeyUsage]) -> Result<HmacKey, Error> {
    if raw {
        HmacKey::import_raw_with_length(bytes, HashAlgorithm::Sha256, length, Extractability::Extractable, usages)
    } else {
        let k = match bytes { [0xa5, 0xff] => "pf8", [0xff] => "_w", [] => "", _ => panic!("unrecognized fixture") };
        let mut jwk = JsonWebKey::default();
        jwk.set_string("kty", "oct");
        jwk.set_string("k", k);
        HmacKey::import_jwk_with_length(&jwk, HashAlgorithm::Sha256, length, Extractability::Extractable, usages)
    }
}

#[test]
fn import_length_masks_the_low_bits_and_changes_exports_and_signature() {
    for raw in [true, false] {
        for (length, final_byte) in [(16, 0xff), (15, 0xfe), (14, 0xfc), (13, 0xf8), (12, 0xf0), (11, 0xe0), (10, 0xc0), (9, 0x80)] {
            let key = import(raw, &[0xa5, 0xff], Some(length), &[KeyUsage::Sign]).unwrap();
            assert_eq!(key.length_bits(), length as usize);
            assert_eq!(key.export_raw().unwrap(), [0xa5, final_byte]);
            let exported = key.export_jwk().unwrap();
            assert_eq!(exported.string("alg"), Some("HS256"));
        }
        let key = import(raw, &[0xa5, 0xff], Some(9), &[KeyUsage::Sign]).unwrap();
        assert_eq!(key.export_jwk().unwrap().string("k"), Some("pYA"));
        assert_eq!(key.sign(b"message").unwrap(), [0x9f,0x61,0x33,0x82,0xcc,0xab,0x40,0xdd,0x1a,0xc0,0x24,0x50,0xa8,0x21,0xbb,0x91,0x88,0xa6,0x40,0xa3,0xbf,0x92,0x4b,0x28,0xe7,0x6c,0x0d,0x49,0x15,0x1a,0x86,0xa5]);
        let full = import(raw, &[0xa5, 0xff], None, &[KeyUsage::Sign]).unwrap();
        assert_eq!(full.length_bits(), 16);
        assert_eq!(full.export_raw().unwrap(), [0xa5, 0xff]);
        let one = import(raw, &[0xff], Some(1), &[KeyUsage::Sign]).unwrap();
        assert_eq!(one.export_raw().unwrap(), [0x80]);
        for length in [Some(0), Some(8), Some(17)] {
            assert!(matches!(import(raw, &[0xa5, 0xff], length, &[KeyUsage::Sign]), Err(Error::HmacImportLength)));
        }
        for length in [None, Some(0), Some(1)] {
            assert!(matches!(import(raw, &[], length, &[KeyUsage::Sign]), Err(Error::HmacEmptyKey)));
        }
        assert!(matches!(import(raw, &[0xa5, 0xff], Some(0), &[KeyUsage::Encrypt]), Err(Error::UsagesNotPermitted)));
    }
}
