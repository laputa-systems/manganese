use std::io;

use http1::request::RequestInfo;
use http1::request_url::RequestUrl;

use super::context::NetworkContextHeaders;
use super::document_start::DocumentKind;
use super::{Objects, message, protocol, wide, word};

pub(in crate::network_role) const CREATE_LOADER_AND_START: u32 = 0x042bc559;

fn invalid() -> io::Error { protocol("invalid document URLRequest") }

struct RequestObjects<'a> {
    payload: &'a [u8],
    end: usize,
}

impl<'a> RequestObjects<'a> {
    fn at(&self, pointer: usize) -> io::Result<Objects<'a>> {
        let mut objects = Objects { bytes: self.payload, next: self.end };
        objects.skip_to(pointer)?;
        Ok(objects)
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
        let fields = header_table(&mut objects, field)?;
        self.end = objects.next;
        Ok(fields.into_fields())
    }
}

pub(super) fn header_table(objects: &mut Objects<'_>, field: usize) -> io::Result<http1::request_headers::HttpRequestHeaders> {
    let map = objects.structure(field, 16)?;
    let (entries, count) = objects.array(map + 8, 8)?;
    let mut fields = http1::request_headers::HttpRequestHeaders::default();
    for i in 0..count {
        let pair = objects.structure(entries + i * 8, 24)?;
        let (name, length) = objects.array(pair + 8, 1)?;
        let name = &objects.bytes[name..name + length];
        let wrapper = objects.structure(pair + 16, 16)?;
        let (value, length) = objects.array(wrapper + 8, 1)?;
        let value = &objects.bytes[value..value + length];
        fields.set(name, value).map_err(|_| invalid())?;
    }
    Ok(fields)
}

/// Reconstructs HTTP fields for a top-level document or download resume GET from a native
/// CreateLoaderAndStart Mojo payload. The caller owns authorization, isolation and endpoint
/// binding. This projection does not validate the request for dispatch.
///
/// # Errors
/// Rejects malformed HTTP fields and unsupported navigation, cache or body settings.
pub fn document_get_http_fields(payload: &[u8], context: &NetworkContextHeaders) -> io::Result<RequestInfo> {
    DocumentRequestFields::decode(payload)?.into_request_info(context)
}

pub(in crate::network_role) struct DocumentRequestFields {
    pub kind: DocumentKind,
    pub target: String,
    pub headers: Vec<(Vec<u8>, Vec<u8>)>,
    pub activation: crate::UserActivation,
    pub referrer: Option<String>,
    pub cache_load: http1::request::CacheLoad,
}

pub(super) fn download_request_info(url: RequestUrl, user_agent: &[u8], language: &[u8], mut headers: Vec<(Vec<u8>, Vec<u8>)>) -> RequestInfo {
    if url.is_cryptographic() || url.is_localhost() {
        for (name, value) in [(b"Sec-Fetch-Site".as_slice(), b"none".as_slice()), (b"Sec-Fetch-Mode", b"navigate"), (b"Sec-Fetch-Dest", b"empty")] {
            headers.push((name.to_vec(), value.to_vec()));
        }
    }
    RequestInfo { url, method: b"GET".to_vec(), cache_load: http1::request::CacheLoad::Normal,
        upload: http1::request::UploadBody::None, caller_headers: headers, referrer: None,
        user_agent: user_agent.to_vec(), accept_language: language.to_vec(), cookie_line: Vec::new() }
}

impl DocumentRequestFields {
    /// Reports whether the worker's factory admission would accept this payload byte for byte once
    /// it is rebuilt from these fields. Mojo assigns a trace nonce and creation timestamp
    /// independently for every message.
    ///
    /// # Errors
    /// Returns the context's encoding error for fields it cannot represent.
    pub(in crate::network_role) fn is_canonical(&self, payload: &[u8], context: &NetworkContextHeaders) -> io::Result<bool> {
        let request_id = word(payload, 68) as i32;
        let expected = match self.kind {
            DocumentKind::Navigation => context.document_get_with_options(request_id, &self.target, &self.headers, self.activation, self.referrer.as_deref(), self.cache_load)?,
            DocumentKind::DownloadResume => context.download_resume(&self.target, &self.headers, self.referrer.as_deref())?,
        };
        Ok(payload[..20] == expected[..20] && payload[24..48] == expected[24..48] && payload[56..] == expected[56..])
    }

    pub fn into_request_info(self, context: &NetworkContextHeaders) -> io::Result<RequestInfo> {
        let url = RequestUrl::parse(&self.target).map_err(|_| invalid())?;
        let mut info = match self.kind {
            DocumentKind::Navigation => crate::navigation_info_from_headers(url, context.user_agent.as_bytes(), context.accept_language.as_bytes(), self.activation, self.headers),
            DocumentKind::DownloadResume => download_request_info(url, context.user_agent.as_bytes(), context.accept_language.as_bytes(), self.headers),
        };
        info.referrer = self.referrer;
        info.cache_load = self.cache_load;
        Ok(info)
    }

    pub fn decode(payload: &[u8]) -> io::Result<Self> {
        if !(408..=services::MAX_FRAME_SIZE).contains(&payload.len()) || !message(payload, CREATE_LOADER_AND_START, 0, payload.len())
            || wide(payload, 56) != 48 || wide(payload, 80) != 24 || wide(payload, 104) != 304 {
            return Err(invalid());
        }
        let request = 104;
        let kind = if word(payload, request + 88) == 0x10 { DocumentKind::DownloadResume } else { DocumentKind::Navigation };
        if wide(payload, request + 40) != 0 || wide(payload, request + 56) != 0 || wide(payload, request + 136) != 0
            || word(payload, request + 92) != 0 || word(payload, request + 104) != 4
            || (kind == DocumentKind::Navigation && (word(payload, request + 88) & !0x8103 != 0 || word(payload, request + 116) != 3 || payload[request + 33] & 2 == 0)) {
            return Err(protocol("unsupported document GET fields"));
        }
        let mut method = Objects { bytes: payload, next: request + 304 };
        let cache_load = match word(payload, request + 88) & 3 {
            0 => http1::request::CacheLoad::Normal,
            1 => http1::request::CacheLoad::ValidateCache,
            2 => http1::request::CacheLoad::BypassCache,
            _ => return Err(protocol("conflicting document cache flags")),
        };
        if method.string(request + 8)? != "GET" { return Err(protocol("expected a document GET")); }
        let mut objects = RequestObjects { payload, end: method.next };
        let url = objects.url(request + 16)?;
        if !crate::canonical_http_target(&url) && !crate::https::canonical_https_target(&url) { return Err(invalid()); }
        let referrer = objects.url(request + 64)?;
        if !referrer.is_empty() {
            let parsed = url::Url::parse(&referrer).map_err(|_| invalid())?;
            if !matches!(parsed.scheme(), "http" | "https") || parsed.as_str() != referrer || parsed.fragment().is_some() {
                return Err(invalid());
            }
        }
        let referrer = (!referrer.is_empty()).then_some(referrer);
        let headers = objects.headers(request + 72)?;
        if kind == DocumentKind::DownloadResume && (headers.iter().any(|(name, _)| name.get(..10).is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"sec-fetch-")))
            || !headers.iter().any(|(name, _)| name.eq_ignore_ascii_case(b"Range"))
            || !headers.iter().any(|(name, _)| name.eq_ignore_ascii_case(b"If-Range"))) {
            return Err(protocol("unsupported download resume headers"));
        }
        if !objects.headers(request + 80)?.is_empty() { return Err(protocol("unsupported CORS-exempt request headers")); }
        let trusted = request + 208;
        let mut activation = crate::UserActivation::Inactive;
        if wide(payload, trusted) != 0 {
            let mut objects = objects.at(trusted)?;
            let params = objects.structure(trusted, 104)?;
            if payload[params + 16] & 2 != 0 { activation = crate::UserActivation::Active; }
        }
        Ok(Self { kind, target: url, headers, activation, referrer, cache_load })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use services::parcel::{HEADER_BYTES, RouterTable};

    #[test]
    fn native_document_user_header_depends_on_trusted_activation() {
        let frame = include_bytes!("../../../../services/tests/data/hydrogen-document-start.bin");
        let (parcel, _) = RouterTable::from_header(frame[..HEADER_BYTES].try_into().unwrap()).unwrap();
        let mut bytes = frame[HEADER_BYTES..HEADER_BYTES + parcel.payload_len].to_vec();
        let trusted_field = 104 + 208;
        let trusted = trusted_field + wide(&bytes, trusted_field) as usize;
        let name = bytes.windows(16).position(|s| s == b"sec-ch-ua-mobile").unwrap();
        bytes[name - 8..name - 4].copy_from_slice(&22u32.to_le_bytes());
        bytes[name - 4..name].copy_from_slice(&14u32.to_le_bytes());
        bytes[name..name + 16].copy_from_slice(b"sEc-FeTcH-uSeR\0\0");
        for active in [true, false] {
            bytes[trusted + 16] = u8::from(active) << 1;
            let info = document_get_http_fields(&bytes, &NetworkContextHeaders::default()).unwrap();
            let wire = http1::request::build(&info).unwrap().head;
            let fields: Vec<_> = wire.split(|&c| c == b'\n').filter(|line|
                line.get(..15).is_some_and(|name| name.eq_ignore_ascii_case(b"Sec-Fetch-User:"))).collect();
            if active {
                assert_eq!(fields.len(), 1);
                assert!(fields[0].ends_with(b": ?1\r"));
            } else {
                assert!(fields.is_empty());
            }
        }
        bytes[trusted_field..trusted_field + 8].fill(0);
        let info = document_get_http_fields(&bytes, &NetworkContextHeaders::default()).unwrap();
        assert!(!info.caller_headers.iter().any(|(name, _)| name.eq_ignore_ascii_case(b"Sec-Fetch-User")));
    }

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
