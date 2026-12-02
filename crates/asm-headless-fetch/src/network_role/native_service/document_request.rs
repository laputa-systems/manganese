use std::io;

use http1::request::RequestInfo;
use http1::request_url::RequestUrl;

use super::context::NetworkContextHeaders;
use super::{Objects, message, protocol, wide, word};

const CREATE_LOADER_AND_START: u32 = 0x042bc559;

fn invalid() -> io::Error { protocol("invalid document URLRequest") }

struct RequestObjects<'a> {
    payload: &'a [u8],
    end: usize,
}

impl<'a> RequestObjects<'a> {
    fn at(&mut self, pointer: usize) -> io::Result<Objects<'a>> {
        let address = pointer.checked_add(wide(self.payload, pointer) as usize).ok_or_else(invalid)?;
        if address < self.end || address % 8 != 0 || address > self.payload.len() - 8 { return Err(invalid()); }
        Ok(Objects { bytes: self.payload, next: address })
    }

    fn url(&mut self, field: usize) -> io::Result<String> {
        let mut objects = self.at(field)?;
        let value = objects.structure(field, 16)?;
        let url = objects.string(value + 8)?;
        self.end = objects.next;
        Ok(url)
    }

    fn headers(&mut self, field: usize) -> io::Result<Vec<(Vec<u8>, Vec<u8>)>> {
        let mut objects = self.at(field)?;
        let map = objects.structure(field, 16)?;
        let (entries, count) = objects.array(map + 8, 8)?;
        let mut fields = Vec::new();
        for i in 0..count {
            let pair = objects.structure(entries + i * 8, 24)?;
            let (name, length) = objects.array(pair + 8, 1)?;
            let name = &self.payload[name..name + length];
            let wrapper = objects.structure(pair + 16, 16)?;
            let (value, length) = objects.array(wrapper + 8, 1)?;
            let value = &self.payload[value..value + length];
            if !http1::http_util::is_valid_header_name(name) || !http1::http_util::is_valid_header_value(value) { return Err(invalid()); }
            fields.push((name.to_vec(), value.to_vec()));
        }
        self.end = objects.next;
        Ok(fields)
    }
}

/// Reconstructs the HTTP fields of a browser-initiated top-level document GET from a native
/// CreateLoaderAndStart Mojo payload. The caller owns authorization, isolation and endpoint
/// binding. This projection does not validate the request for dispatch.
///
/// # Errors
/// Rejects malformed HTTP fields and unsupported navigation, cache, body or referrer settings.
pub fn document_get_http_fields(payload: &[u8], context: &NetworkContextHeaders) -> io::Result<RequestInfo> {
    if !(408..=services::MAX_FRAME_SIZE).contains(&payload.len()) || !message(payload, CREATE_LOADER_AND_START, 0, payload.len())
        || wide(payload, 56) != 48 || wide(payload, 80) != 24 || wide(payload, 104) != 304 {
        return Err(invalid());
    }
    let request = 104;
    if wide(payload, request + 40) != 0 || wide(payload, request + 56) != 0 || wide(payload, request + 136) != 0
        || word(payload, request + 88) & !0x8100 != 0 || word(payload, request + 92) != 0
        || word(payload, request + 104) != 4 || word(payload, request + 116) != 3 || payload[request + 33] & 2 == 0 {
        return Err(protocol("unsupported document GET fields"));
    }
    let mut method = Objects { bytes: payload, next: request + 304 };
    if method.string(request + 8)? != "GET" { return Err(protocol("expected a document GET")); }
    let mut objects = RequestObjects { payload, end: method.next };
    let url = objects.url(request + 16)?;
    if !crate::canonical_http_target(&url) && !crate::https::canonical_https_target(&url) { return Err(invalid()); }
    if !objects.url(request + 64)?.is_empty() { return Err(protocol("unsupported document referrer")); }
    let headers = objects.headers(request + 72)?;
    if !objects.headers(request + 80)?.is_empty() { return Err(protocol("unsupported CORS-exempt request headers")); }
    Ok(crate::navigation_info_from_headers(RequestUrl::parse(&url).map_err(|_| invalid())?,
        context.user_agent.as_bytes(), context.accept_language.as_bytes(), headers))
}

#[cfg(test)]
mod tests {
    use super::*;
    use services::parcel::{HEADER_BYTES, RouterTable};

    #[test]
    fn native_document_get_builds_the_frozen_origin_request_byte_for_byte() {
        let frame = include_bytes!("../../../../services/tests/data/hydrogen-document-start.bin");
        let (parcel, _) = RouterTable::from_header(frame[..HEADER_BYTES].try_into().unwrap()).unwrap();
        let bytes = &frame[HEADER_BYTES..HEADER_BYTES + parcel.payload_len];
        let context = NetworkContextHeaders::default();
        let frozen = include_bytes!("../../../../services/tests/data/hydrogen-document-get.http");
        for platform in [b'L', 0xa1] {
            let mut payload = bytes.to_vec();
            let mut expected = frozen.to_vec();
            for input in [&mut payload, &mut expected] {
                let offset = input.windows(7).position(|value| value == b"\"Linux\"").unwrap();
                input[offset + 1] = platform;
            }
            let request = document_get_http_fields(&payload, &context).unwrap();
            let prepared = http1::client::PreparedRequest::new(&request).unwrap();
            let mut relay = crate::test_support::spawn_relay(crate::test_support::RelayMode::Capture {
                response: b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok".to_vec(),
            });
            let fetched = crate::fetch_prepared(relay.address(), relay.counter().clone(), &prepared).unwrap();
            assert_eq!((fetched.status, fetched.body.as_slice()), (200, b"ok".as_slice()));
            assert_eq!(*relay.observations().request_bytes.lock().unwrap(), expected);
            relay.stop_and_join();
        }
        for index in [80, 104, 112, 120, 144, 176, 184, 196, 208, 220, 240] {
            let mut changed = bytes.to_vec();
            changed[index] ^= 1;
            assert!(document_get_http_fields(&changed, &context).is_err(), "accepted modified field {index}");
        }
    }
}
