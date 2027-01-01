mod arm64_unicode;

fn length_prefixed<'a>(data: &mut &'a [u8]) -> Option<&'a [u8]> {
    let size = u16::from_be_bytes(data.split_off(..2)?.try_into().ok()?);
    data.split_off(..usize::from(size))
}

fn offers_http2(message: &[u8]) -> Option<bool> {
    let [1, high, mid, low, body @ ..] = message else { return None };
    if u32::from_be_bytes([0, *high, *mid, *low]) as usize != body.len() || !body.starts_with(&[3, 3]) {
        return None;
    }
    // Skip legacy_version, random, session ID, cipher suites and compression methods.
    let mut rest = body.get(34..)?;
    let session = *rest.split_off_first()?;
    rest.split_off(..usize::from(session))?;
    length_prefixed(&mut rest)?;
    let compression = *rest.split_off_first()?;
    rest.split_off(..usize::from(compression))?;
    let mut extensions = length_prefixed(&mut rest)?;
    let mut sni = None;
    let mut alpn = None;
    while !extensions.is_empty() {
        let kind = u16::from_be_bytes(extensions.split_off(..2)?.try_into().ok()?);
        let value = length_prefixed(&mut extensions)?;
        match kind {
            0 if sni.is_none() => sni = Some(value),
            16 if alpn.is_none() => alpn = Some(value),
            0 | 16 => return None,
            _ => {}
        }
    }
    Some(rest.is_empty() && sni? == b"\0\x10\0\0\x0dprobe.invalid" && alpn? == b"\0\x03\x02h2")
}

// The offline ARM64 C++ driver calls this unique symbol without arguments.
#[unsafe(no_mangle)]
pub extern "C" fn check_client_hello() -> bool {
    let Ok(message) = tls_client::client_hello(b"probe.invalid", &[b"h2".to_vec()]) else {
        return false;
    };
    offers_http2(&message) == Some(true)
}
