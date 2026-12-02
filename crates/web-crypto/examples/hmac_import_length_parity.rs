use web_crypto::{Error, Extractability, HashAlgorithm, HmacKey, JsonWebKey, KeyUsage};

fn hex(bytes: &[u8]) -> String { bytes.iter().map(|byte| format!("{byte:02x}")).collect() }

fn output(format: &str, name: &str, bytes: &[u8], length: Option<u32>) {
    let key = if format == "raw" {
        HmacKey::import_raw_with_length(bytes, HashAlgorithm::Sha256, length, Extractability::Extractable, &[KeyUsage::Sign])
    } else {
        let k = match bytes { [0xa5, 0xff] => "pf8", [0xff] => "_w", [] => "", _ => unreachable!() };
        let input = JsonWebKey { kty: Some("oct".into()), k: Some(k.into()), ..Default::default() };
        HmacKey::import_jwk_with_length(&input, HashAlgorithm::Sha256, length, Extractability::Extractable, &[KeyUsage::Sign])
    };
    match key {
        Ok(key) => println!("{format}-{name}={}|{}|{}|{}", key.length_bits(), hex(&key.export_raw().unwrap()),
            key.export_jwk().unwrap().k.unwrap(), hex(&key.sign(b"message").unwrap())),
        Err(error) => println!("{format}-{name}={}", match error { Error::Data => "DataError", Error::Syntax => "SyntaxError", _ => panic!("unexpected error {error}") }),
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
