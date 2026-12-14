use web_crypto::{Extractability, HashAlgorithm, HmacKey, JsonWebKey, KeyUsage};

fn hex(bytes: &[u8]) -> String { bytes.iter().map(|byte| format!("{byte:02x}")).collect() }

fn output(format: &str, name: &str, bytes: &[u8], length: Option<u32>) {
    let key = if format == "raw" {
        HmacKey::import_raw_with_length(bytes, HashAlgorithm::Sha256, length, Extractability::Extractable, &[KeyUsage::Sign])
    } else {
        let k = match bytes { [0xa5, 0xff] => "pf8", [0xff] => "_w", [] => "", _ => unreachable!() };
        let mut input = JsonWebKey::default();
        input.set_string("kty", "oct");
        input.set_string("k", k);
        HmacKey::import_jwk_with_length(&input, HashAlgorithm::Sha256, length, Extractability::Extractable, &[KeyUsage::Sign])
    };
    match key {
        Ok(key) => println!("{format}-{name}={}|{}|{}|{}", key.length_bits(), hex(&key.export_raw().unwrap()),
            key.export_jwk().unwrap().string("k").expect("a symmetric JWK has k"), hex(&key.sign(b"message").unwrap())),
        Err(error) => println!("{format}-{name}={}", error.name()),
    }
}

fn main() {
    for format in ["raw", "jwk"] {
        output(format, "omitted", &[0xa5, 0xff], None);
        output(format, "equal", &[0xa5, 0xff], Some(16));
        for length in [15, 14, 13, 12, 11, 10, 9, 8, 17, 0] {
            output(format, &format!("length{length}"), &[0xa5, 0xff], Some(length));
        }
        output(format, "empty-omitted", &[], None);
        output(format, "empty-zero", &[], Some(0));
        output(format, "empty-one", &[], Some(1));
        output(format, "one-byte", &[0xff], Some(1));
    }
}
