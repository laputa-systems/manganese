use std::io;
use std::net::{IpAddr, SocketAddr};

use crate::network_role::mojo::{array, field, notification, object, string};

use http1::response_headers::HttpResponseHeaders;

use super::{Objects, message, protocol, wide};

const ON_RECEIVE_RESPONSE: u32 = 0x0e5fc21e;

/// HTTP metadata carried by a document URLLoaderClient response with a body pipe.
#[derive(Debug)]
pub struct DocumentResponseMetadata {
    pub headers: HttpResponseHeaders,
    pub mime_type: String,
    pub charset: String,
    pub content_length: Option<u64>,
    pub encoded_data_length: Option<u64>,
}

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

pub(in crate::network_role) fn http1_message(headers: &HttpResponseHeaders, relay: SocketAddr,
    start: ResponseTime, received: ResponseTime) -> io::Result<Vec<u8>> {
    let raw = headers.serialize_for_mojo();
    let content_type = headers.normalized_header(b"content-type").unwrap_or_default();
    let mime = crate::cdp::media_type(&content_type);
    let charset = charset(&content_type);
    if raw.len() + mime.len() + charset.len() + 2048 > services::MAX_FRAME_SIZE {
        return Err(protocol("document head exceeds channel capacity"));
    }
    let mut bytes = notification(ON_RECEIVE_RESPONSE, 96);
    field(&mut bytes, 56, 40);
    let head = object(&mut bytes, 64, 296);
    for (offset, time) in [(8, start.wall), (16, received.wall), (24, received.wall)] {
        scalar(&mut bytes, head + offset, time);
    }
    let wrapper = object(&mut bytes, head + 32, 16);
    string(&mut bytes, wrapper + 8, &raw);
    string(&mut bytes, head + 40, mime.as_bytes());
    string(&mut bytes, head + 48, charset.as_bytes());
    field(&mut bytes, head + 56, headers.content_length().unwrap_or(-1) as u64);
    field(&mut bytes, head + 64, crate::cdp::encoded_data_length(headers, 0) as u64);
    let version = headers.version();
    let connection = match (version.major, version.minor) { (1, 1) => 1, (1, 0) => 9, (0, 9) => 8, _ => 0 };
    // Network accessed, timing allowed for an initial browser navigation, credentials included.
    field(&mut bytes, head + 80, (connection << 32) | 0x0028_0001);
    let timing = object(&mut bytes, head + 88, 168);
    for (offset, value) in [(16, start.wall), (24, start.ticks), (32, 0), (40, 0)] {
        scalar(&mut bytes, timing + offset, value);
    }
    let connect = object(&mut bytes, timing + 48, 56);
    for offset in (8..56).step_by(8) { scalar(&mut bytes, connect + offset, 0); }
    for offset in (56..168).step_by(8) {
        scalar(&mut bytes, timing + offset, if offset == 80 { received.ticks } else { 0 });
    }
    string(&mut bytes, head + 104, b"");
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
    for offset in [152, 184, 208, 216] { array(&mut bytes, head + offset, 0, 8); }
    field(&mut bytes, head + 192, u64::from(u32::MAX));
    scalar(&mut bytes, head + 232, start.ticks);
    scalar(&mut bytes, head + 240, received.ticks);
    for offset in [264, 272] { array(&mut bytes, head + offset, 0, 8); }
    Ok(bytes)
}

impl DocumentResponseMetadata {
    /// Reads HTTP metadata from the Mojo payload in a received body-pipe parcel.
    /// The caller retains the parcel's body and control portal and handles transport security separately.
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
        let mut objects = Objects { bytes: payload, next: 96 };
        let head = objects.structure(64, 296)?;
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
        Ok(Self { headers, mime_type, charset, content_length: length(56)?, encoded_data_length: length(64)? })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frozen_document_headers_round_trip_with_cookie_fields_removed() {
        let frame = include_bytes!("../../../../services/tests/data/hydrogen-document-client-inline-head.bin");
        let length = u32::from_le_bytes(frame[116..120].try_into().unwrap()) as usize;
        let payload = &frame[120..120 + length];
        let metadata = DocumentResponseMetadata::decode(payload).unwrap();
        assert_eq!(metadata.headers.status_line(), b"HTTP/1.0 200 OK");
        assert_eq!(metadata.content_length, Some(8199));
        assert_eq!(metadata.mime_type, "text/html");
        assert_eq!(metadata.charset, "utf-8");
        let time = ResponseTime { wall: 1, ticks: 2 };
        let encoded = http1_message(&metadata.headers, "127.0.0.1:1080".parse().unwrap(), time, time).unwrap();
        let decoded = DocumentResponseMetadata::decode(&encoded).unwrap();
        assert_eq!(decoded.headers.serialize_for_mojo(), metadata.headers.serialize_for_mojo());
        assert_eq!((decoded.mime_type, decoded.charset, decoded.content_length), ("text/html".into(), "utf-8".into(), Some(8199)));
        let pointed = |bytes: &[u8], field| field + wide(bytes, field) as usize;
        for bytes in [payload, &encoded] {
            let head = pointed(bytes, 64);
            assert_eq!(super::super::word(bytes, head + 84), 9);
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
