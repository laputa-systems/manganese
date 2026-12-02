use crate::cache::Cached;
use crate::headers;
use http1::response_headers::HttpResponseHeaders;

const WINDOWS_EPOCH_MICROS: i64 = 11_644_473_600_000_000;
const EXTRA_FLAGS: u32 = 1 << 31;
const ORIGINAL_RESPONSE_TIME: u32 = 1 << 2;
const PROXY_CHAIN: u32 = 1 << 1;
const VARY_DATA: u32 = 1 << 11;
const CONNECTION_INFO: u32 = 1 << 18;
const SHA256_VARY_TYPE: u32 = 1;

/// Encodes metadata for a complete plain HTTP GET.
/// The caller must establish the request scheme and body completeness.
pub fn encode(cached: &Cached) -> Option<Vec<u8>> {
    let (headers, request_time, response_time, vary) = cached.chromium_parts()?;
    if !supported_status(headers.status_line()) { return None; }
    let request_time = request_time.checked_add(WINDOWS_EPOCH_MICROS)?;
    let response_time = response_time.checked_add(WINDOWS_EPOCH_MICROS)?;
    let mut raw = headers.status_line().to_vec();
    raw.push(0);
    for (name, value) in headers::lines(headers) {
        if name.is_empty() || name.iter().any(|c| matches!(c, 0 | b'\r' | b'\n' | b':'))
            || value.iter().any(|c| matches!(c, 0 | b'\r' | b'\n')) { return None; }
        raw.extend_from_slice(&name);
        raw.extend_from_slice(b": ");
        raw.extend_from_slice(&value);
        raw.push(0);
    }
    raw.push(0);
    let mut payload = Vec::new();
    let flags = EXTRA_FLAGS | 3 | if vary.is_some() { VARY_DATA } else { 0 };
    payload.extend_from_slice(&flags.to_le_bytes());
    payload.extend_from_slice(&ORIGINAL_RESPONSE_TIME.to_le_bytes());
    payload.extend_from_slice(&request_time.to_le_bytes());
    payload.extend_from_slice(&response_time.to_le_bytes());
    payload.extend_from_slice(&response_time.to_le_bytes());
    write_string(&mut payload, &raw)?;
    if let Some(digest) = vary {
        payload.extend_from_slice(&SHA256_VARY_TYPE.to_le_bytes());
        payload.extend_from_slice(&digest);
    }
    write_string(&mut payload, b"")?;
    payload.extend_from_slice(&0u32.to_le_bytes());
    let mut out = Vec::new();
    out.extend_from_slice(&u32::try_from(payload.len()).ok()?.to_le_bytes());
    out.extend_from_slice(&payload);
    Some(out)
}

fn write_string(out: &mut Vec<u8>, value: &[u8]) -> Option<()> {
    out.extend_from_slice(&i32::try_from(value.len()).ok()?.to_le_bytes());
    out.extend_from_slice(value);
    out.resize(out.len().checked_add((4 - value.len() % 4) % 4)?, 0);
    Some(())
}

/// Decodes a complete plain HTTP GET's metadata, including SHA-256 Vary data.
/// The caller must establish the request scheme and body completeness.
pub fn decode(data: &[u8]) -> Option<Cached> {
    let mut all = Reader { data, at: 0 };
    let size = usize::try_from(all.u32()?).ok()?;
    if size != data.len().checked_sub(4)? || size % 4 != 0 { return None; }
    let flags = all.u32()?;
    if flags & !(EXTRA_FLAGS | CONNECTION_INFO | VARY_DATA) != 3 { return None; }
    let extra = if flags & EXTRA_FLAGS != 0 { all.u32()? } else { 0 };
    if extra & !(ORIGINAL_RESPONSE_TIME | PROXY_CHAIN) != 0 { return None; }
    let request_time = all.i64()?.checked_sub(WINDOWS_EPOCH_MICROS)?;
    let response_time = all.i64()?.checked_sub(WINDOWS_EPOCH_MICROS)?;
    if extra & ORIGINAL_RESPONSE_TIME != 0 { all.i64()?; }
    let raw = all.string()?;
    if !raw.ends_with(b"\0\0") { return None; }
    let mut lines = raw[..raw.len() - 2].split(|byte| *byte == 0);
    let status = lines.next()?;
    if !supported_status(status) { return None; }
    let mut wire = status.to_vec();
    for line in lines {
        if line.is_empty() || line.iter().any(|c| matches!(c, b'\r' | b'\n')) || !line.contains(&b':') { return None; }
        wire.extend_from_slice(b"\r\n");
        wire.extend_from_slice(line);
    }
    wire.extend_from_slice(b"\r\n\r\n");
    let headers = HttpResponseHeaders::try_to_create(&wire)?;
    let vary = if flags & VARY_DATA != 0 {
        if all.u32()? != SHA256_VARY_TYPE { return None; }
        Some(all.bytes(32)?.try_into().ok()?)
    } else { None };
    all.string()?;
    if all.u32()? > u16::MAX.into() { return None; }
    if flags & CONNECTION_INFO != 0 && !matches!(all.u32()?, 1 | 8 | 9) { return None; }
    if extra & PROXY_CHAIN != 0 {
        if all.u32()? != u32::MAX { return None; }
        match all.u32()? {
            0 => (),
            1 => {
                if all.u32()? != 16 { return None; }
                let endpoint = std::str::from_utf8(all.string()?).ok()?;
                let (host, port) = endpoint.rsplit_once(':')?;
                if host.is_empty() || port.parse::<u16>().ok()? == 0 { return None; }
            }
            _ => return None,
        }
    }
    if all.at != data.len() { return None; }
    Cached::from_chromium(&headers, request_time, response_time, vary)
}

fn supported_status(status: &[u8]) -> bool {
    (status.starts_with(b"HTTP/1.0 200") || status.starts_with(b"HTTP/1.1 200"))
        && (status.len() == 12 || status.get(12) == Some(&b' '))
        && !status.iter().any(|c| matches!(c, 0 | b'\r' | b'\n'))
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn bytes(&mut self, size: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(size)?;
        let bytes = self.data.get(self.at..end)?;
        self.at = end;
        Some(bytes)
    }

    fn u32(&mut self) -> Option<u32> { Some(u32::from_le_bytes(self.bytes(4)?.try_into().ok()?)) }
    fn i64(&mut self) -> Option<i64> { Some(i64::from_le_bytes(self.bytes(8)?.try_into().ok()?)) }
    fn string(&mut self) -> Option<&'a [u8]> {
        let size = usize::try_from(i32::from_le_bytes(self.bytes(4)?.try_into().ok()?)).ok()?;
        let value = self.bytes(size)?;
        self.bytes((4 - size % 4) % 4)?;
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chromium_pickle_preserves_freshness_and_headers() {
        let headers = HttpResponseHeaders::try_to_create(b"HTTP/1.1 200 OK\r\nCache-Control: max-age=60\r\nETag: abc\r\n\r\n").unwrap();
        let cached = Cached::complete_get(&headers, |_| None, 1_000_000, 2_000_000).unwrap();
        let encoded = encode(&cached).unwrap();
        assert_eq!(&encoded[..12], &[100, 0, 0, 0, 3, 0, 0, 128, 4, 0, 0, 0]);
        let decoded = decode(&encoded).unwrap();
        assert_eq!(decoded.headers().status_line(), b"HTTP/1.1 200 OK");
        assert_eq!(headers::lines(decoded.headers()), headers::lines(cached.headers()));
        assert!(decoded.fresh_for(|_| None, 3_000_000));
        assert!(!decoded.fresh_for(|_| None, 63_000_000));
        assert_eq!(decoded.validation_headers(|_| None).get(b"if-none-match"), Some(&b"abc"[..]));
    }

    #[test]
    fn rejects_incomplete_or_unsupported_metadata() {
        let headers = HttpResponseHeaders::try_to_create(b"HTTP/1.1 200 OK\r\nCache-Control: max-age=60\r\n\r\n").unwrap();
        let cached = Cached::complete_get(&headers, |_| None, 0, 0).unwrap();
        let data = encode(&cached).unwrap();
        for end in 0..data.len() { assert!(decode(&data[..end]).is_none()); }
        for flag in [1 << 8, 1 << 11, 1 << 12, 1 << 29] {
            let mut invalid = data.clone();
            invalid[4..8].copy_from_slice(&(EXTRA_FLAGS | 3 | flag).to_le_bytes());
            assert!(decode(&invalid).is_none());
        }
        let mut invalid = data.clone();
        invalid[8..12].copy_from_slice(&(ORIGINAL_RESPONSE_TIME | 16).to_le_bytes());
        assert!(decode(&invalid).is_none());
    }

    #[test]
    fn persisted_vary_hash_uses_field_order_and_an_empty_value_for_absence() {
        let headers = HttpResponseHeaders::try_to_create(b"HTTP/1.1 200 OK\r\nCache-Control: max-age=60\r\nVary: First, Second\r\nVary: Missing\r\n\r\n").unwrap();
        let fields = |name: &[u8]| match name {
            b"First" => Some(&b"12"[..]),
            b"Second" => Some(&b"3"[..]),
            _ => None,
        };
        let encoded = encode(&Cached::complete_get(&headers, fields, 1_000_000, 2_000_000).unwrap()).unwrap();
        let expected = [
            0x60, 0x4e, 0x0e, 0x2e, 0xa1, 0x48, 0xdf, 0x70, 0xfb, 0x2b, 0xe3, 0xa2, 0xaf, 0x2c, 0xc6, 0xb3,
            0x30, 0xd7, 0x2c, 0x0c, 0x02, 0x4d, 0x76, 0x4a, 0x52, 0x0b, 0xe8, 0x02, 0x35, 0x79, 0xf4, 0xea,
        ];
        let digest_at = encoded.len() - 8 - expected.len();
        assert_eq!(&encoded[digest_at..digest_at + expected.len()], &expected);
        let decoded = decode(&encoded).unwrap();
        assert!(decoded.fresh_for(fields, 3_000_000));
        assert!(!decoded.fresh_for(|name| (name == b"Missing").then_some(&b"new"[..]).or_else(|| fields(name)), 3_000_000));
        let mut invalid = encoded;
        invalid[4..8].copy_from_slice(&(EXTRA_FLAGS | 3).to_le_bytes());
        assert!(decode(&invalid).is_none());
    }

    #[test]
    fn persisted_wildcard_vary_never_matches() {
        let headers = HttpResponseHeaders::try_to_create(b"HTTP/1.1 200 OK\r\nCache-Control: max-age=60\r\nVary: *\r\n\r\n").unwrap();
        let encoded = encode(&Cached::complete_get(&headers, |_| None, 1_000_000, 2_000_000).unwrap()).unwrap();
        let decoded = decode(&encoded).unwrap();
        assert!(!decoded.fresh_for(|_| None, 3_000_000));
        assert_eq!(encode(&decoded).unwrap(), encoded);
    }

    #[test]
    fn reads_frozen_browser_http10_socks_metadata() {
        let bytes = [
            0xfc, 0x00, 0x00, 0x00, 0x03, 0x00, 0x04, 0x80, 0x06, 0x00, 0x00, 0x00, 0x56, 0x78, 0x04, 0xed,
            0x34, 0xc0, 0x2f, 0x00, 0xea, 0x79, 0x04, 0xed, 0x34, 0xc0, 0x2f, 0x00, 0xea, 0x79, 0x04, 0xed,
            0x34, 0xc0, 0x2f, 0x00, 0x9f, 0x00, 0x00, 0x00, 0x48, 0x54, 0x54, 0x50, 0x2f, 0x31, 0x2e, 0x30,
            0x20, 0x32, 0x30, 0x30, 0x20, 0x46, 0x69, 0x6e, 0x65, 0x00, 0x53, 0x65, 0x72, 0x76, 0x65, 0x72,
            0x3a, 0x20, 0x42, 0x61, 0x73, 0x65, 0x48, 0x54, 0x54, 0x50, 0x20, 0x50, 0x79, 0x74, 0x68, 0x6f,
            0x6e, 0x2f, 0x33, 0x2e, 0x31, 0x35, 0x2e, 0x31, 0x00, 0x44, 0x61, 0x74, 0x65, 0x3a, 0x20, 0x57,
            0x65, 0x64, 0x2c, 0x20, 0x30, 0x32, 0x20, 0x44, 0x65, 0x63, 0x20, 0x32, 0x30, 0x32, 0x36, 0x20,
            0x30, 0x33, 0x3a, 0x35, 0x37, 0x3a, 0x33, 0x32, 0x20, 0x47, 0x4d, 0x54, 0x00, 0x43, 0x6f, 0x6e,
            0x74, 0x65, 0x6e, 0x74, 0x2d, 0x54, 0x79, 0x70, 0x65, 0x3a, 0x20, 0x74, 0x65, 0x78, 0x74, 0x2f,
            0x70, 0x6c, 0x61, 0x69, 0x6e, 0x00, 0x43, 0x61, 0x63, 0x68, 0x65, 0x2d, 0x43, 0x6f, 0x6e, 0x74,
            0x72, 0x6f, 0x6c, 0x3a, 0x20, 0x6d, 0x61, 0x78, 0x2d, 0x61, 0x67, 0x65, 0x3d, 0x38, 0x36, 0x34,
            0x30, 0x30, 0x00, 0x43, 0x6f, 0x6e, 0x74, 0x65, 0x6e, 0x74, 0x2d, 0x4c, 0x65, 0x6e, 0x67, 0x74,
            0x68, 0x3a, 0x20, 0x33, 0x30, 0x00, 0x00, 0x00, 0x09, 0x00, 0x00, 0x00, 0x31, 0x32, 0x37, 0x2e,
            0x30, 0x2e, 0x30, 0x2e, 0x31, 0x00, 0x00, 0x00, 0x77, 0x8a, 0x00, 0x00, 0x09, 0x00, 0x00, 0x00,
            0xff, 0xff, 0xff, 0xff, 0x01, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x0f, 0x00, 0x00, 0x00,
            0x31, 0x32, 0x37, 0x2e, 0x30, 0x2e, 0x30, 0x2e, 0x31, 0x3a, 0x33, 0x35, 0x34, 0x34, 0x37, 0x00,
        ];
        let cached = decode(&bytes).unwrap();
        assert_eq!(cached.headers().status_line(), b"HTTP/1.0 200 Fine");
        assert_eq!(headers::first_value(cached.headers(), b"content-length"), Some(b"30".to_vec()));
        assert!(cached.fresh_for(|_| None, 1_796_183_900_000_000));
        assert!(!cached.fresh_for(|_| None, 1_796_300_000_000_000));
        let mut invalid = bytes;
        invalid[232..236].copy_from_slice(&4u32.to_le_bytes());
        assert!(decode(&invalid).is_none());
    }

}
