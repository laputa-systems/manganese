use web_crypto::{AesCtrKey, AesKwKey, Error, Extractability::Extractable, KeyUsage::*};

fn hex(value: &str) -> Vec<u8> {
    value.as_bytes().chunks_exact(2).map(|pair| {
        u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap()
    }).collect()
}

#[test]
fn ctr_nist_sp800_38a_and_counter_wrap() {
    let key = AesCtrKey::import_raw(&hex("2b7e151628aed2a6abf7158809cf4f3c"), Extractable, &[Encrypt, Decrypt]).unwrap();
    let counter = hex("f0f1f2f3f4f5f6f7f8f9fafbfcfdfeff");
    let message = hex("6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e51");
    let encrypted = hex("874d6191b620e3261bef6864990db6ce9806f66b7970fdff8617187bb9fffdff");
    assert_eq!(key.encrypt(&counter, 128, &message).unwrap(), encrypted);
    assert_eq!(key.decrypt(&counter, 128, &encrypted).unwrap(), message);

    let mut wrapped_counter = counter.clone();
    wrapped_counter[15] &= 0xfe;
    let split = [key.encrypt(&counter, 1, &message[..16]).unwrap(),
        key.encrypt(&wrapped_counter, 1, &message[16..]).unwrap()].concat();
    assert_eq!(key.encrypt(&counter, 1, &message).unwrap(), split);
    assert_eq!(key.encrypt(&counter, 1, &[0; 33]), Err(Error::AesCtrInputTooLong));
}

#[test]
fn kw_rfc3394_and_tamper_rejection() {
    let key = AesKwKey::import_raw(&hex("000102030405060708090a0b0c0d0e0f"), Extractable, &[WrapKey, UnwrapKey]).unwrap();
    let data = hex("00112233445566778899aabbccddeeff");
    let mut wrapped = hex("1fa68b0a8112b447aef34bd8fb5a7b829d3e862371d2cfe5");
    assert_eq!(key.wrap_key(&data).unwrap(), wrapped);
    assert_eq!(*key.unwrap_key(&wrapped).unwrap(), data);
    wrapped[9] ^= 1;
    assert_eq!(key.unwrap_key(&wrapped), Err(Error::Operation));
    assert_eq!(key.wrap_key(&data[..8]), Err(Error::DataTooSmall));
}
