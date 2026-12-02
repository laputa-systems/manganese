use crate::cache::{Cached, VaryDigest};
use crate::headers;
use http1::request_url::Scheme;
use http1::response_headers::{HttpResponseHeaders, HttpVersion};

const WINDOWS_EPOCH_MICROS: i64 = 11_644_473_600_000_000;
const EXTRA_FLAGS: u32 = 1 << 31;
const ORIGINAL_RESPONSE_TIME: u32 = 1 << 2;
const PROXY_CHAIN: u32 = 1 << 1;
const CERTIFICATE: u32 = 1 << 8;
const CERTIFICATE_STATUS: u32 = 1 << 10;
const VARY_DATA: u32 = 1 << 11;
const TRUNCATED: u32 = 1 << 12;
const WAS_SPDY: u32 = 1 << 13;
const WAS_ALPN: u32 = 1 << 14;
const TLS_CONNECTION_STATUS: u32 = 1 << 16;
const ALPN_PROTOCOL: u32 = 1 << 17;
const CONNECTION_INFO: u32 = 1 << 18;
const KEY_EXCHANGE_GROUP: u32 = 1 << 22;
const PKP_BYPASSED: u32 = 1 << 23;
const PEER_SIGNATURE_ALGORITHM: u32 = 1 << 25;
const SHA256_VARY_TYPE: u32 = 1;
const MD5_VARY_TYPE: u32 = 0;
const TLS_REQUIRED: u32 = CERTIFICATE | CERTIFICATE_STATUS | TLS_CONNECTION_STATUS;
const TLS_SUPPORTED: u32 = TLS_REQUIRED | WAS_SPDY | WAS_ALPN | ALPN_PROTOCOL | KEY_EXCHANGE_GROUP
    | PKP_BYPASSED | PEER_SIGNATURE_ALGORITHM;

#[derive(Clone, Copy, PartialEq, Eq)]
enum StoredBody { Complete, Sparse, Truncated }

/// Application protocol on the connection serving a cached HTTPS response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HttpsProtocol {
    /// HTTP/1.0.
    Http10,
    /// HTTP/1.1.
    Http11,
    /// HTTP/2, negotiated as `h2`.
    H2,
}

/// The recorded negotiation for a complete HTTPS response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HttpsConnection {
    /// Application protocol that delivered the response.
    pub protocol: HttpsProtocol,
    /// Negotiated TLS protocol version as a wire number.
    pub tls_version: u16,
    /// Negotiated TLS cipher suite as a wire number.
    pub cipher_suite: u16,
}

/// TLS metadata loaded from the profile of the browser that verified the response.
#[derive(Debug, PartialEq, Eq)]
pub struct HttpsMetadata {
    /// The recorded negotiation.
    pub connection: HttpsConnection,
    /// The stored DER chain, in order from the leaf.
    pub chain: Vec<Vec<u8>>,
}

/// Encodes metadata for a complete plain HTTP GET.
/// The caller must establish the request scheme and body completeness.
pub fn encode(cached: &Cached) -> Option<Vec<u8>> {
    encode_entry(cached, None, StoredBody::Complete)
}

/// Encodes the stream-zero metadata for a sparse plain HTTP response.
pub fn encode_sparse(cached: &Cached) -> Option<Vec<u8>> {
    encode_entry(cached, None, StoredBody::Sparse)
}

/// Encodes a plain HTTP response whose body stream contains a prefix.
pub fn encode_truncated(cached: &Cached) -> Option<Vec<u8>> {
    encode_entry(cached, None, StoredBody::Truncated)
}

/// Encodes a complete HTTPS GET and the metadata from its verified connection.
pub fn encode_https(cached: &Cached, connection: HttpsConnection, verified_chain: &[Vec<u8>]) -> Option<Vec<u8>> {
    encode_entry(cached, Some((connection, verified_chain)), StoredBody::Complete)
}

/// Encodes the stream-zero metadata for a sparse HTTPS response verified on the wire.
pub fn encode_sparse_https(cached: &Cached, connection: HttpsConnection, verified_chain: &[Vec<u8>]) -> Option<Vec<u8>> {
    encode_entry(cached, Some((connection, verified_chain)), StoredBody::Sparse)
}

/// Encodes a verified HTTPS response whose body stream contains a prefix.
pub fn encode_truncated_https(cached: &Cached, connection: HttpsConnection, verified_chain: &[Vec<u8>]) -> Option<Vec<u8>> {
    encode_entry(cached, Some((connection, verified_chain)), StoredBody::Truncated)
}

fn encode_entry(cached: &Cached, https: Option<(HttpsConnection, &[Vec<u8>])>, body: StoredBody) -> Option<Vec<u8>> {
    let (headers, request_time, response_time, vary) = cached.chromium_parts()?;
    let scheme = if https.is_some() { Scheme::Https } else { Scheme::Http };
    if !supported_status(headers.status_line(), scheme, body) { return None; }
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
    let mut flags = EXTRA_FLAGS | 3 | if vary.is_some() { VARY_DATA } else { 0 };
    if body == StoredBody::Truncated { flags |= TRUNCATED; }
    if let Some((connection, _)) = https {
        flags |= TLS_REQUIRED | CONNECTION_INFO;
        if connection.protocol == HttpsProtocol::H2 { flags |= WAS_SPDY | WAS_ALPN | ALPN_PROTOCOL; }
    }
    payload.extend_from_slice(&flags.to_le_bytes());
    payload.extend_from_slice(&ORIGINAL_RESPONSE_TIME.to_le_bytes());
    payload.extend_from_slice(&request_time.to_le_bytes());
    payload.extend_from_slice(&response_time.to_le_bytes());
    payload.extend_from_slice(&response_time.to_le_bytes());
    write_string(&mut payload, &raw)?;
    if let Some((connection, chain)) = https {
        if !matches!((connection.protocol, headers.version()),
            (HttpsProtocol::Http10, HttpVersion { major: 1, minor: 0 }) |
            (HttpsProtocol::Http11, HttpVersion { major: 1, minor: 1 }) |
            (HttpsProtocol::H2, HttpVersion { major: 1, minor: 1 } | HttpVersion { major: 2, minor: 0 })) { return None; }
        let ssl_version = match connection.tls_version { 0x0303 => 5u32, 0x0304 => 6, _ => return None };
        if chain.is_empty() || chain.iter().any(Vec::is_empty) || connection.cipher_suite == 0 { return None; }
        payload.extend_from_slice(&i32::try_from(chain.len()).ok()?.to_le_bytes());
        for der in chain { write_string(&mut payload, der)?; }
        payload.extend_from_slice(&0u32.to_le_bytes());
        payload.extend_from_slice(&((ssl_version << 20) | u32::from(connection.cipher_suite)).to_le_bytes());
    }
    if let Some(digest) = vary {
        let (kind, bytes) = match &digest {
            VaryDigest::Sha256(bytes) => (SHA256_VARY_TYPE, bytes.as_slice()),
            VaryDigest::Md5(bytes) => (MD5_VARY_TYPE, bytes.as_slice()),
        };
        payload.extend_from_slice(&kind.to_le_bytes());
        payload.extend_from_slice(bytes);
    }
    write_string(&mut payload, b"")?;
    payload.extend_from_slice(&0u32.to_le_bytes());
    if let Some((connection, _)) = https {
        let info = match connection.protocol {
            HttpsProtocol::Http10 => 9u32,
            HttpsProtocol::Http11 => 1,
            HttpsProtocol::H2 => { write_string(&mut payload, b"h2")?; 4 }
        };
        payload.extend_from_slice(&info.to_le_bytes());
    }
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

/// Decodes a complete plain HTTP GET's metadata, including its Vary digest.
/// The caller must establish the request scheme and body completeness.
pub fn decode(data: &[u8]) -> Option<Cached> {
    let (policy, _) = decode_entry(data, Scheme::Http, StoredBody::Complete)?;
    Some(policy)
}

/// Decodes the stream-zero metadata for a sparse plain HTTP response.
pub fn decode_sparse(data: &[u8]) -> Option<Cached> {
    let (policy, _) = decode_entry(data, Scheme::Http, StoredBody::Sparse)?;
    Some(policy)
}

/// Reads the metadata for a plain HTTP response marked as truncated.
pub fn decode_truncated(data: &[u8]) -> Option<Cached> {
    let (policy, _) = decode_entry(data, Scheme::Http, StoredBody::Truncated)?;
    Some(policy)
}

/// Decodes a complete HTTPS GET with recorded certificate and negotiation data.
/// The caller accepts the recorded TLS metadata from the browser's own profile.
pub fn decode_https(data: &[u8]) -> Option<(Cached, HttpsMetadata)> {
    let (policy, https) = decode_entry(data, Scheme::Https, StoredBody::Complete)?;
    Some((policy, https?))
}

/// Reads the sparse HTTPS response and negotiation from the browser's own profile.
pub fn decode_sparse_https(data: &[u8]) -> Option<(Cached, HttpsMetadata)> {
    let (policy, https) = decode_entry(data, Scheme::Https, StoredBody::Sparse)?;
    Some((policy, https?))
}

/// Reads the truncated HTTPS response and negotiation from the browser's own profile.
pub fn decode_truncated_https(data: &[u8]) -> Option<(Cached, HttpsMetadata)> {
    let (policy, https) = decode_entry(data, Scheme::Https, StoredBody::Truncated)?;
    Some((policy, https?))
}

fn decode_entry(data: &[u8], scheme: Scheme, body: StoredBody) -> Option<(Cached, Option<HttpsMetadata>)> {
    let mut all = Reader { data, at: 0 };
    let size = usize::try_from(all.u32()?).ok()?;
    if size != data.len().checked_sub(4)? || size % 4 != 0 { return None; }
    let flags = all.u32()?;
    let https = scheme == Scheme::Https;
    let tls_flags = if https { TLS_SUPPORTED } else { 0 };
    let partial_flag = if body == StoredBody::Truncated { TRUNCATED } else { 0 };
    if flags & !(EXTRA_FLAGS | CONNECTION_INFO | VARY_DATA | tls_flags) != (3 | partial_flag)
        || (https && flags & TLS_REQUIRED != TLS_REQUIRED) { return None; }
    let extra = if flags & EXTRA_FLAGS != 0 { all.u32()? } else { 0 };
    if extra & !(ORIGINAL_RESPONSE_TIME | PROXY_CHAIN) != 0 { return None; }
    let request_time = all.i64()?.checked_sub(WINDOWS_EPOCH_MICROS)?;
    let response_time = all.i64()?.checked_sub(WINDOWS_EPOCH_MICROS)?;
    if extra & ORIGINAL_RESPONSE_TIME != 0 { all.i64()?; }
    let raw = all.string()?;
    if !raw.ends_with(b"\0\0") { return None; }
    let mut lines = raw[..raw.len() - 2].split(|byte| *byte == 0);
    let status = lines.next()?;
    if !supported_status(status, scheme, body) { return None; }
    let mut wire = status.to_vec();
    for line in lines {
        if line.is_empty() || line.iter().any(|c| matches!(c, b'\r' | b'\n')) || !line.contains(&b':') { return None; }
        wire.extend_from_slice(b"\r\n");
        wire.extend_from_slice(line);
    }
    wire.extend_from_slice(b"\r\n\r\n");
    let headers = HttpResponseHeaders::try_to_create(&wire)?;
    let tls = if https { Some(all.stored_tls()?) } else { None };
    let vary = if flags & VARY_DATA != 0 {
        Some(match all.u32()? {
            SHA256_VARY_TYPE => VaryDigest::Sha256(all.bytes(32)?.try_into().ok()?),
            MD5_VARY_TYPE => VaryDigest::Md5(all.bytes(16)?.try_into().ok()?),
            _ => return None,
        })
    } else { None };
    all.string()?;
    if all.u32()? > u16::MAX.into() { return None; }
    let alpn = if flags & ALPN_PROTOCOL != 0 { Some(all.string()?) } else { None };
    let protocol = if flags & CONNECTION_INFO != 0 { Some(all.u32()?) } else { None };
    if flags & KEY_EXCHANGE_GROUP != 0 { all.u32()?; }
    if flags & PEER_SIGNATURE_ALGORITHM != 0 { all.u32()?; }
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
    let tls = if let Some((tls_version, cipher_suite, chain)) = tls {
        let protocol = match (protocol, alpn, headers.version().major, headers.version().minor) {
            (Some(4), Some(b"h2"), 1, 1) | (Some(4), Some(b"h2"), 2, 0) => HttpsProtocol::H2,
            (None | Some(9), None | Some(b"http/1.1"), 1, 0) => HttpsProtocol::Http10,
            (None | Some(1), None | Some(b"http/1.1"), 1, 1) => HttpsProtocol::Http11,
            _ => return None,
        };
        Some(HttpsMetadata { connection: HttpsConnection { protocol, tls_version, cipher_suite }, chain })
    } else {
        if !matches!(protocol, None | Some(1 | 8 | 9)) { return None; }
        None
    };
    Some((Cached::from_chromium(&headers, request_time, response_time, vary)?, tls))
}

fn supported_status(status: &[u8], scheme: Scheme, body: StoredBody) -> bool {
    let version = status.get(..9);
    let code = match body { StoredBody::Complete | StoredBody::Truncated => b"200", StoredBody::Sparse => b"206" };
    (matches!(version, Some(b"HTTP/1.0 " | b"HTTP/1.1 ")) || (scheme == Scheme::Https && version == Some(b"HTTP/2.0 ")))
        && status.get(9..12) == Some(code)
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

    fn stored_tls(&mut self) -> Option<(u16, u16, Vec<Vec<u8>>)> {
        let count = usize::try_from(self.u32()?).ok()?;
        if count == 0 || count > self.data.len().checked_sub(self.at)? / 4 { return None; }
        let mut chain = Vec::new();
        for _ in 0..count {
            let der = self.string()?;
            if der.is_empty() { return None; }
            chain.push(der.to_vec());
        }
        if self.u32()? != 0 { return None; }
        let connection = self.u32()?;
        let version = match connection >> 20 { 5 => 0x0303, 6 => 0x0304, _ => return None };
        let suite = connection as u16;
        if suite == 0 || connection & 0x000f_0000 != 0 { return None; }
        Some((version, suite, chain))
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
    fn truncated_metadata_preserves_the_complete_length_and_excludes_dense_reads() {
        let headers = HttpResponseHeaders::try_to_create(b"HTTP/1.1 200 OK\r\nContent-Length: 262144\r\nAccept-Ranges: bytes\r\nETag: \"original\"\r\n\r\n").unwrap();
        let response = Cached::complete_get(&headers, |_| None, 0, 0).unwrap();
        let partial = encode_truncated(&response).unwrap();
        assert_eq!(&partial[4..8], &(EXTRA_FLAGS | TRUNCATED | 3).to_le_bytes());
        assert!(decode(&partial).is_none());
        assert!(decode_truncated(&encode(&response).unwrap()).is_none());
        let decoded = decode_truncated(&partial).unwrap();
        assert_eq!(decoded.headers().content_length(), Some(262144));
        assert_eq!(decoded.headers().normalized_header(b"etag"), Some(b"\"original\"".to_vec()));
    }

    #[test]
    fn https_metadata_keeps_the_chain_and_connection_with_the_response() {
        let chain = vec![b"leaf".to_vec(), b"issuer".to_vec()];
        for (status, protocol) in [(b"HTTP/1.1 200 Fine".as_slice(), HttpsProtocol::Http11), (b"HTTP/2.0 200", HttpsProtocol::H2)] {
            let headers = headers::build(status, &[(b"Cache-Control".to_vec(), b"max-age=60".to_vec())]);
            let cached = Cached::complete_get(&headers, |_| None, 0, 0).unwrap();
            let connection = HttpsConnection { protocol, tls_version: 0x0304, cipher_suite: 0x1302 };
            let encoded = encode_https(&cached, connection, &chain).unwrap();
            assert!(decode(&encoded).is_none());
            assert!(encode_https(&cached, connection, &[]).is_none());
            let (decoded, security) = decode_https(&encoded).unwrap();
            assert_eq!(decoded.headers().status_line(), cached.headers().status_line());
            assert_eq!(security, HttpsMetadata { connection, chain: chain.clone() });
        }
        let headers = headers::build(b"HTTP/1.1 200 OK", &[]);
        let plain = encode(&Cached::complete_get(&headers, |_| None, 0, 0).unwrap()).unwrap();
        assert!(decode_https(&plain).is_none());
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
