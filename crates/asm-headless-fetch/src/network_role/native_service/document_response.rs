use std::io;
use std::net::{IpAddr, SocketAddr};

use crate::network_role::mojo::{array, field, notification, object, string};

use crate::cdp::NativeDocumentHead;
use http1::response_headers::HttpResponseHeaders;

use super::{Objects, message, protocol, wide, word};

const ON_RECEIVE_RESPONSE: u32 = 0x0e5fc21e;

/// HTTP metadata carried by a document URLLoaderClient response with a body pipe.
#[derive(Debug)]
pub struct DocumentResponseMetadata {
    pub headers: HttpResponseHeaders,
    pub mime_type: String,
    pub charset: String,
    pub content_length: Option<u64>,
    pub encoded_data_length: Option<u64>,
    pub alpn_negotiated_protocol: Option<String>,
    pub tls: Option<DocumentTlsInfo>,
}

/// Security information reported by the network service for the document connection.
#[derive(Debug)]
pub struct DocumentTlsInfo {
    pub verified_chain: Option<Vec<Vec<u8>>>,
    pub peer_chain: Option<Vec<Vec<u8>>>,
    pub public_key_hashes: Vec<[u8; 32]>,
    pub cert_status: u32,
    pub is_issued_by_known_root: bool,
    pub key_exchange_group: u16,
    pub peer_signature_algorithm: u16,
    /// Chromium's SSL connection status containing the negotiated protocol version and cipher suite.
    pub connection_status: u32,
    pub handshake: DocumentHandshake,
    pub certificate_transparency: tls_client::CtCompliance,
}

/// Handshake type carried by the network service's SSLInfo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentHandshake { Unknown, Resumed, Full }

#[derive(Clone, Copy)]
pub(in crate::network_role) struct ResponseTime {
    wall: u64,
    ticks: u64,
}

impl ResponseTime {
    pub(in crate::network_role) fn now() -> Self {
        use rustix::time::{ClockId, clock_gettime};
        let micros = |id| {
            let time = clock_gettime(id);
            (time.tv_sec * 1_000_000 + time.tv_nsec / 1000) as u64
        };
        Self { wall: micros(ClockId::Realtime) + 11_644_473_600_000_000, ticks: micros(ClockId::Monotonic) }
    }
}

fn scalar(bytes: &mut Vec<u8>, pointer: usize, value: u64) {
    let at = object(bytes, pointer, 16);
    field(bytes, at + 8, value);
}

fn charset(value: &[u8]) -> String {
    http1::http_util::quoted_values(value, b';').into_iter().skip(1).find_map(|(begin, end)| {
        let parameter = &value[begin..end];
        let equals = parameter.iter().position(|&c| c == b'=')?;
        if !http1::http_util::trim_lws(&parameter[..equals]).eq_ignore_ascii_case(b"charset") { return None; }
        let label = http1::http_util::trim_lws(&parameter[equals + 1..]);
        let label = label.strip_prefix(b"\"").and_then(|s| s.strip_suffix(b"\"")).unwrap_or(label);
        http1::http_util::is_token(label).then(|| String::from_utf8_lossy(label).to_ascii_lowercase())
    }).unwrap_or_default()
}

fn write_chain(bytes: &mut Vec<u8>, pointer: usize, chain: &[Vec<u8>]) -> io::Result<()> {
    let (leaf, intermediates) = chain.split_first().ok_or_else(|| protocol("missing TLS certificate"))?;
    let cert = object(bytes, pointer, 24);
    string(bytes, cert + 8, leaf);
    let entries = array(bytes, cert + 16, intermediates.len(), 8);
    for (i, der) in intermediates.iter().enumerate() { string(bytes, entries + 8 * i, der); }
    Ok(())
}

fn write_ssl_info(bytes: &mut Vec<u8>, pointer: usize, session: &tls_client::SessionInfo) -> io::Result<()> {
    let ssl = object(bytes, pointer, 64);
    write_chain(bytes, ssl + 8, &session.verified_chain)?;
    write_chain(bytes, ssl + 16, &session.peer_chain)?;
    field(bytes, ssl + 24, u64::from(session.cert_status) | (u64::from(session.key_exchange_group.unwrap_or(0)) << 32)
        | (u64::from(session.peer_signature_algorithm.unwrap_or(0)) << 48));
    let version = match session.version { 0x0303 => 5, 0x0304 => 6, _ => return Err(protocol("unsupported document TLS version")) };
    field(bytes, ssl + 32, u64::from(session.cipher_suite) | (version << 20) | (u64::from(session.is_issued_by_known_root) << 32));
    use tls_client::CtCompliance;
    let ct = match session.certificate_transparency {
        CtCompliance::Complies => 0, CtCompliance::NotEnoughScts => 1, CtCompliance::NotDiverseScts => 2,
        CtCompliance::BuildNotTimely => 3, CtCompliance::DetailsNotAvailable => 4,
    };
    field(bytes, ssl + 40, (ct << 32) | if session.resumed { 1 } else { 2 });
    let entries = array(bytes, ssl + 48, session.public_key_hashes.len(), 8);
    for (i, digest) in session.public_key_hashes.iter().enumerate() {
        let hash = object(bytes, entries + i * 8, 16);
        string(bytes, hash + 8, digest);
    }
    array(bytes, ssl + 56, 0, 8);
    Ok(())
}

pub(in crate::network_role) fn response_message(response: &NativeDocumentHead, relay: SocketAddr,
    start: ResponseTime, received: ResponseTime) -> io::Result<Vec<u8>> {
    let mut bytes = notification(ON_RECEIVE_RESPONSE, 96);
    field(&mut bytes, 56, 40);
    with_head(bytes, 64, response, relay, start, received)
}

pub(super) fn with_head(mut bytes: Vec<u8>, pointer: usize, response: &NativeDocumentHead, relay: SocketAddr,
    start: ResponseTime, received: ResponseTime) -> io::Result<Vec<u8>> {
    let headers = &response.headers;
    let raw = headers.serialize_for_mojo();
    let content_type = headers.normalized_header(b"content-type").unwrap_or_default();
    let mime = crate::cdp::media_type(&content_type);
    let charset = charset(&content_type);
    if raw.len() + mime.len() + charset.len() + 2048 > services::MAX_FRAME_SIZE {
        return Err(protocol("document head exceeds channel capacity"));
    }
    let head = object(&mut bytes, pointer, 296);
    for (offset, time) in [(8, start.wall), (16, received.wall), (24, received.wall)] {
        scalar(&mut bytes, head + offset, time);
    }
    let wrapper = object(&mut bytes, head + 32, 16);
    string(&mut bytes, wrapper + 8, &raw);
    string(&mut bytes, head + 40, mime.as_bytes());
    string(&mut bytes, head + 48, charset.as_bytes());
    let decoded_length = headers.content_length().filter(|_| !headers.is_redirect() && headers.enumerate_header(b"content-encoding").next().is_none());
    field(&mut bytes, head + 56, decoded_length.unwrap_or(-1) as u64);
    field(&mut bytes, head + 64, response.header_bytes);
    let version = headers.version();
    let alpn = response.session.as_ref().and_then(|s| s.alpn);
    let h2 = alpn == Some(tls_client::NextProto::Http2);
    let connection = if h2 { 4 } else { match (version.major, version.minor) { (1, 1) => 1, (1, 0) => 9, (0, 9) => 8, _ => 0 } };
    // Network accessed, timing allowed for an initial browser navigation, credentials included.
    field(&mut bytes, head + 80, (connection << 32) | (u64::from(h2) << 2) | (u64::from(alpn.is_some()) << 3) | 0x0028_0001);
    let timing = object(&mut bytes, head + 88, 168);
    for (offset, value) in [(16, start.wall), (24, start.ticks), (32, 0), (40, 0)] {
        scalar(&mut bytes, timing + offset, value);
    }
    let connect = object(&mut bytes, timing + 48, 56);
    for offset in (8..56).step_by(8) { scalar(&mut bytes, connect + offset, 0); }
    for offset in (56..168).step_by(8) {
        scalar(&mut bytes, timing + offset, if offset == 80 { received.ticks } else { 0 });
    }
    string(&mut bytes, head + 104, match alpn { Some(tls_client::NextProto::Http2) => b"h2",
        Some(tls_client::NextProto::Http11) => b"http/1.1", None => b"unknown" });
    field(&mut bytes, head + 112, 7 | (3 << 32));
    let endpoint = object(&mut bytes, head + 120, 24);
    let address = object(&mut bytes, endpoint + 8, 16);
    match relay.ip() {
        IpAddr::V4(ip) => string(&mut bytes, address + 8, &ip.octets()),
        IpAddr::V6(ip) => string(&mut bytes, address + 8, &ip.octets()),
    }
    field(&mut bytes, endpoint + 16, u64::from(relay.port()));
    field(&mut bytes, head + 128, 3);
    let chain = object(&mut bytes, head + 136, 24);
    let proxies = array(&mut bytes, chain + 8, 1, 8);
    field(&mut bytes, chain + 16, u64::from(u32::MAX));
    let proxy = object(&mut bytes, proxies, 24);
    field(&mut bytes, proxy + 8, 3);
    let pair = object(&mut bytes, proxy + 16, 24);
    string(&mut bytes, pair + 8, relay.ip().to_string().as_bytes());
    field(&mut bytes, pair + 16, u64::from(relay.port()));
    for offset in [152, 184] { array(&mut bytes, head + offset, 0, 8); }
    field(&mut bytes, head + 192, u64::from(u32::MAX));
    if let Some(session) = &response.session {
        bytes[head + 196..head + 200].copy_from_slice(&session.cert_status.to_le_bytes());
        write_ssl_info(&mut bytes, head + 200, session)?;
    }
    for offset in [208, 216] { array(&mut bytes, head + offset, 0, 8); }
    scalar(&mut bytes, head + 232, start.ticks);
    scalar(&mut bytes, head + 240, received.ticks);
    for offset in [264, 272] { array(&mut bytes, head + offset, 0, 8); }
    if bytes.len() > services::MAX_FRAME_SIZE { return Err(protocol("document head exceeds channel capacity")); }
    Ok(bytes)
}

fn certificate_chain(objects: &mut Objects<'_>, pointer: usize) -> io::Result<Option<Vec<Vec<u8>>>> {
    if wide(objects.bytes, pointer) == 0 { return Ok(None); }
    let cert = objects.structure(pointer, 24)?;
    let read_der = |objects: &mut Objects<'_>, field| {
        let (begin, len) = objects.array(field, 1)?;
        if len == 0 { return Err(protocol("empty document certificate")); }
        Ok(objects.bytes[begin..begin + len].to_vec())
    };
    let mut chain = vec![read_der(objects, cert + 8)?];
    let (entries, count) = objects.array(cert + 16, 8)?;
    for i in 0..count { chain.push(read_der(objects, entries + i * 8)?); }
    Ok(Some(chain))
}

impl DocumentTlsInfo {
    fn decode(objects: &mut Objects<'_>, pointer: usize) -> io::Result<Self> {
        let ssl = objects.structure(pointer, 64)?;
        let verified_chain = certificate_chain(objects, ssl + 8)?;
        let peer_chain = certificate_chain(objects, ssl + 16)?;
        let (entries, count) = objects.array(ssl + 48, 8)?;
        let mut public_key_hashes = Vec::with_capacity(count);
        for i in 0..count {
            let hash = objects.structure(entries + i * 8, 16)?;
            let (at, size) = objects.array(hash + 8, 1)?;
            public_key_hashes.push(objects.bytes[at..at + size].try_into().map_err(|_| protocol("invalid document public key hash size"))?);
        }
        let handshake = match word(objects.bytes, ssl + 40) {
            0 => DocumentHandshake::Unknown, 1 => DocumentHandshake::Resumed, 2 => DocumentHandshake::Full,
            _ => return Err(protocol("invalid document handshake type")),
        };
        use tls_client::CtCompliance;
        let certificate_transparency = match word(objects.bytes, ssl + 44) {
            0 => CtCompliance::Complies, 1 => CtCompliance::NotEnoughScts, 2 => CtCompliance::NotDiverseScts,
            3 => CtCompliance::BuildNotTimely, 4 => CtCompliance::DetailsNotAvailable,
            _ => return Err(protocol("invalid document certificate transparency status")),
        };
        let algorithms = word(objects.bytes, ssl + 28);
        Ok(Self { verified_chain, peer_chain, public_key_hashes, cert_status: word(objects.bytes, ssl + 24),
            is_issued_by_known_root: objects.bytes[ssl + 36] & 1 != 0,
            key_exchange_group: algorithms as u16, peer_signature_algorithm: (algorithms >> 16) as u16,
            connection_status: word(objects.bytes, ssl + 32), handshake, certificate_transparency })
    }
}

impl DocumentResponseMetadata {
    /// Reads HTTP metadata from the Mojo payload in a received body-pipe parcel.
    /// Includes the connection's ALPN and any SSLInfo reported by the sender.
    ///
    /// # Errors
    /// Rejects unsupported callback layouts, missing body or HTTP headers, and malformed metadata.
    pub fn decode(payload: &[u8]) -> io::Result<Self> {
        let invalid = || protocol("invalid document OnReceiveResponse metadata");
        if !(392..=services::MAX_FRAME_SIZE).contains(&payload.len())
            || !message(payload, ON_RECEIVE_RESPONSE, 0, payload.len()) || wide(payload, 56) != 40
            || wide(payload, 72) != 0 || wide(payload, 80) != 0 || wide(payload, 88) != 0 {
            return Err(invalid());
        }
        Self::from_head(Objects { bytes: payload, next: 96 }, 64)
    }

    pub(super) fn from_head(mut objects: Objects<'_>, pointer: usize) -> io::Result<Self> {
        let payload = objects.bytes;
        let invalid = || protocol("invalid document response head");
        let head = objects.structure(pointer, 296)?;
        for field in [8, 16, 24] { objects.structure(head + field, 16)?; }
        let wrapper = objects.structure(head + 32, 16)?;
        let (start, len) = objects.array(wrapper + 8, 1)?;
        let headers = HttpResponseHeaders::from_mojo(&payload[start..start + len]).ok_or_else(invalid)?;
        let mime_type = objects.string(head + 40)?;
        let charset = objects.string(head + 48)?;
        let length = |offset| match wide(payload, head + offset) as i64 {
            -1 => Ok(None),
            value => u64::try_from(value).map(Some).map_err(|_| invalid()),
        };
        objects.skip_to(head + 104)?;
        let protocol = objects.string(head + 104)?;
        let alpn_negotiated_protocol = (word(payload, head + 80) & 8 != 0).then_some(protocol);
        let tls = if wide(payload, head + 200) != 0 {
            objects.skip_to(head + 200)?;
            Some(DocumentTlsInfo::decode(&mut objects, head + 200)?)
        } else { None };
        Ok(Self { headers, mime_type, charset, alpn_negotiated_protocol, tls, content_length: length(56)?, encoded_data_length: length(64)? })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frozen_h2_document_exposes_the_negotiated_session_and_distinct_certificate_paths() {
        use graviola::hashing::{Hash, Sha256};

        let payload = include_bytes!("../../../data/hydrogen-h2-document-response.bin");
        let metadata = DocumentResponseMetadata::decode(payload).unwrap();
        assert_eq!(metadata.alpn_negotiated_protocol.as_deref(), Some("h2"));
        assert_eq!(metadata.content_length, Some(8238));
        let tls = metadata.tls.unwrap();
        assert_eq!((tls.cert_status, tls.connection_status, tls.key_exchange_group, tls.peer_signature_algorithm),
            (0, 0x601302, 4588, 2052));
        assert_eq!(tls.handshake, DocumentHandshake::Full);
        assert_eq!(tls.certificate_transparency, tls_client::CtCompliance::NotEnoughScts);
        let verified = tls.verified_chain.unwrap();
        let peer = tls.peer_chain.unwrap();
        assert_eq!(peer, verified[..2]);
        let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(verified.iter().map(|der| hex(Sha256::hash(der).as_ref())).collect::<Vec<_>>(), [
            "9c61a0e891faf13e2cf450c3ae9242556b849fc4ad8d6b5bbd3d84d9bde97b47",
            "c0925bf8004f20ee5aa9d063ab14a8c479bc6d18e875b28ab12f39bd525fae33",
            "378e9a8488fc23e6d258bad0a6dcfe7b55adb65c77610204235b4ae683eb930c",
        ]);
        assert_eq!(tls.public_key_hashes.iter().map(|hash| hex(hash)).collect::<Vec<_>>(), [
            "0606da3adf4cf615141cbb9ed098a45cdb7e010c5c6211c8cdd8f7eb27e03f09",
            "a3f02967f99bab084feeb98f1c840d66eefb5b3537ea1f816ceabf83eadb9467",
            "49b90f1655d2e0329cef58bf38f0d9219cce44095bbb94b92a69c265f7ffc605",
        ]);
        let head = 64 + wide(payload, 64) as usize;
        let ssl = head + 200 + wide(payload, head + 200) as usize;
        let session = tls_client::SessionInfo { verified_chain: verified, peer_chain: peer, public_key_hashes: tls.public_key_hashes,
            cert_status: 0, is_issued_by_known_root: false, has_signed_timestamps: false,
            certificate_transparency: tls.certificate_transparency, version: 0x0304, cipher_suite: 0x1302,
            key_exchange_group: Some(4588), peer_signature_algorithm: Some(2052), resumed: false, alpn: Some(tls_client::NextProto::Http2) };
        let mut encoded = vec![0; 8];
        write_ssl_info(&mut encoded, 0, &session).unwrap();
        let after_ssl = head + 208 + wide(payload, head + 208) as usize;
        assert_eq!(&encoded[8..], &payload[ssl..after_ssl]);
        for pos in [head + 104, head + 200, ssl + 8, ssl + 16, ssl + 40, ssl + 44, ssl + 48] {
            let mut corrupt = payload.to_vec();
            corrupt[pos..pos + 8].fill(0xff);
            assert!(DocumentResponseMetadata::decode(&corrupt).is_err(), "field {pos}");
        }
    }

    #[test]
    fn frozen_document_headers_round_trip_with_cookie_fields_removed() {
        let frame = include_bytes!("../../../../services/tests/data/hydrogen-document-client-inline-head.bin");
        let length = u32::from_le_bytes(frame[116..120].try_into().unwrap()) as usize;
        let payload = &frame[120..120 + length];
        let metadata = DocumentResponseMetadata::decode(payload).unwrap();
        assert!(metadata.tls.is_none());
        assert!(metadata.alpn_negotiated_protocol.is_none());
        assert_eq!(metadata.headers.status_line(), b"HTTP/1.0 200 OK");
        assert_eq!(metadata.content_length, Some(8199));
        assert_eq!(metadata.mime_type, "text/html");
        assert_eq!(metadata.charset, "utf-8");
        let time = ResponseTime { wall: 1, ticks: 2 };
        let head = NativeDocumentHead { headers: metadata.headers.clone(), header_bytes: crate::cdp::encoded_data_length(&metadata.headers, 0) as u64, session: None };
        let encoded = response_message(&head, "127.0.0.1:1080".parse().unwrap(), time, time).unwrap();
        let decoded = DocumentResponseMetadata::decode(&encoded).unwrap();
        assert_eq!(decoded.headers.serialize_for_mojo(), metadata.headers.serialize_for_mojo());
        assert_eq!((decoded.mime_type, decoded.charset, decoded.content_length), ("text/html".into(), "utf-8".into(), Some(8199)));
        let pointed = |bytes: &[u8], field| field + wide(bytes, field) as usize;
        for bytes in [payload, &encoded] {
            let head = pointed(bytes, 64);
            assert_eq!(super::super::word(bytes, head + 84), 9);
            let alpn = pointed(bytes, head + 104);
            assert_eq!(&bytes[alpn + 8..alpn + super::super::word(bytes, alpn) as usize], b"unknown");
        }
        let relay_data = |bytes: &[u8]| {
            let head = pointed(bytes, 64);
            let begin = pointed(bytes, head + 120);
            let end = pointed(bytes, head + 152);
            begin..end
        };
        assert_eq!(encoded[relay_data(&encoded)], payload[relay_data(payload)]);
        let marker = metadata.headers.enumerate_header(b"x-document-head").next().unwrap();
        assert_eq!(marker, vec![b'r'; 8192]);
        let head = 64 + wide(payload, 64) as usize;
        let wrapper = head + 32 + wide(payload, head + 32) as usize;
        let array = wrapper + 8 + wide(payload, wrapper + 8) as usize;
        let count = super::super::word(payload, array + 4) as usize;
        let frozen = &payload[array + 8..array + 8 + count];
        let mut original = b"HTTP/1.0 200 OK\r\nSet-Cookie: first=1\r\n".to_vec();
        for (key, value) in metadata.headers.header_lines() {
            original.extend_from_slice(key);
            original.extend_from_slice(b": ");
            original.extend_from_slice(value);
            original.extend_from_slice(b"\r\n");
        }
        original.extend_from_slice(b"sEt-CoOkIe2: second=2\r\nCLEAR-SITE-DATA: \"cookies\"\r\n\r\n");
        let headers = HttpResponseHeaders::try_to_create(&original).unwrap();
        assert_eq!(headers.serialize_for_mojo(), frozen);
        let mut unknown = payload.to_vec();
        unknown[head + 56..head + 72].fill(0xff);
        let metadata = DocumentResponseMetadata::decode(&unknown).unwrap();
        assert_eq!((metadata.content_length, metadata.encoded_data_length), (None, None));
        unknown[head + 56] = 0xfe;
        assert!(DocumentResponseMetadata::decode(&unknown).is_err());
        for byte in [12, 64, 72, 80, head + 8, head + 32, array + 4, head + 40] {
            let mut corrupt = payload.to_vec();
            corrupt[byte] ^= 1;
            assert!(DocumentResponseMetadata::decode(&corrupt).is_err(), "field {byte}");
        }
    }
}
