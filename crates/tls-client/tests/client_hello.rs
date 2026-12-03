struct Hello {
    extensions: Vec<(u16, Vec<u8>)>,
}

fn u16_at(data: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([data[at], data[at + 1]])
}

fn parse(message: &[u8]) -> Hello {
    let body = &message[4..];
    let mut at = 34;
    at += 1 + usize::from(body[at]);
    at += 2 + usize::from(u16_at(body, at));
    at += 1 + usize::from(body[at]);
    at += 2;
    let mut extensions = Vec::new();
    while at < body.len() {
        let size = usize::from(u16_at(body, at + 2));
        extensions.push((u16_at(body, at), body[at + 4..at + 4 + size].to_vec()));
        at += 4 + size;
    }
    Hello { extensions }
}

impl Hello {
    fn extension(&self, kind: u16) -> &[u8] {
        &self.extensions.iter().find(|(typ, _)| *typ == kind).expect("the extension is present").1
    }
}

fn hello() -> Hello {
    parse(&tls_client::client_hello(b"verified.https.test", &[b"h2".to_vec(), b"http/1.1".to_vec()]).expect("the engine emits a ClientHello"))
}

fn is_grease(value: u16) -> bool {
    value & 0x0f0f == 0x0a0a && value >> 8 == value & 0xff
}

#[test]
fn key_shares_use_independent_keys() {
    let hello = hello();
    let shares = hello.extension(0x0033);
    let mut at = 2;
    let mut keys = Vec::new();
    while at < shares.len() {
        let size = usize::from(u16_at(shares, at + 2));
        keys.push((u16_at(shares, at), shares[at + 4..at + 4 + size].to_vec()));
        at += 4 + size;
    }
    let groups: Vec<u16> = keys.iter().map(|(group, _)| *group).collect();
    assert!(is_grease(groups[0]));
    assert_eq!(groups[1..], [0x11ec, 0x001d]);
    let hybrid = &keys[1].1;
    assert_eq!(hybrid.len(), 1216);
    assert_ne!(&hybrid[1184..], &keys[2].1[..], "the X25519 share repeats the hybrid's classical key");
}

#[test]
fn grease_values_relate_as_boringssl_derives_them() {
    let hello = hello();
    let first = hello.extensions.first().expect("a first extension").0;
    let last = hello.extensions.last().expect("a last extension").0;
    assert!(is_grease(first) && is_grease(last));
    assert_ne!(first, last);
    assert_eq!(u16_at(hello.extension(0x000a), 2), u16_at(hello.extension(0x0033), 2), "the supported group and key share GREASE are one value");
}

#[test]
fn signature_algorithms_do_not_advertise_unimplemented_ml_dsa() {
    let hello = hello();
    let algorithms = hello.extension(0x000d);
    let mut at = 2;
    let mut values = Vec::new();
    while at < algorithms.len() {
        values.push(u16_at(algorithms, at));
        at += 2;
    }
    for ml_dsa in [0x0904, 0x0905, 0x0906] {
        assert!(!values.contains(&ml_dsa), "ML-DSA scheme {ml_dsa:#x} is advertised without verification support");
    }
}

#[test]
fn extension_order_changes_between_handshakes() {
    let orders: std::collections::HashSet<Vec<u16>> = (0..8).map(|_| hello().extensions.iter().map(|(kind, _)| *kind).filter(|kind| !is_grease(*kind)).collect()).collect();
    assert!(orders.len() > 1);
}
