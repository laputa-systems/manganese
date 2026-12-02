use std::io;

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
