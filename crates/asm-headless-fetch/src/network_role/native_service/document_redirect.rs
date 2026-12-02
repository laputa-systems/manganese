use std::io;
use std::net::SocketAddr;

use http1::response_headers::HttpResponseHeaders;
use net_policy::site::{SchemefulSite, default_port};

use super::document_response::{DocumentResponseMetadata, ResponseTime, with_head};
use super::{Objects, message, protocol, wide};
use crate::cdp::NativeDocumentHead;
use crate::network_role::mojo::{array, field, notification, object, string};

pub(in crate::network_role) const ON_RECEIVE_REDIRECT: u32 = 0x050a_518a;
pub(in crate::network_role) const FOLLOW_REDIRECT: u32 = 0x4d73_578c;

/// The destination and response head delivered to the browser before a document redirect is followed.
#[derive(Debug)]
pub struct DocumentRedirect {
    /// Absolute URL resolved from this response’s Location header.
    pub destination: String,
    /// Metadata for the redirecting response.
    pub response: DocumentResponseMetadata,
    pub(in crate::network_role) policy: u8,
}

pub(in crate::network_role) fn destination(base: &str, headers: &HttpResponseHeaders) -> Result<String, crate::RedirectFailure> {
    let location = headers.enumerate_header(b"location").find(|value| !value.is_empty()).ok_or(crate::RedirectFailure::Invalid)?;
    let target = http1::redirect::resolve(base, location).map_err(|_| crate::RedirectFailure::Invalid)?;
    if !crate::canonical_http_target(&target) && !crate::https::canonical_https_target(&target) {
        return Err(crate::RedirectFailure::Unsafe);
    }
    Ok(target)
}

pub(in crate::network_role) fn policy(headers: &HttpResponseHeaders, previous: u8) -> u8 {
    headers.normalized_header(b"referrer-policy").and_then(|field| fetch::referrer::from_header(&field)).unwrap_or(previous)
}

fn redirect_info(destination: &str, status: i32, policy: u8) -> io::Result<Vec<u8>> {
    let url = url::Url::parse(destination).map_err(|_| protocol("invalid document redirect URL"))?;
    let site = SchemefulSite::of_url(&url).ok_or_else(|| protocol("invalid redirect site"))?;
    let mut info = Vec::new();
    info.extend_from_slice(&0u32.to_le_bytes());
    info.extend_from_slice(&status.to_le_bytes());
    for value in ["GET", destination, site.scheme(), site.host()] {
        info.extend_from_slice(&(value.len() as u32).to_le_bytes());
        info.extend_from_slice(value.as_bytes());
        info.resize(info.len().next_multiple_of(4), 0);
    }
    // The frozen IPC traits serialize the origin port, opaque nonce presence, same-site bit,
    // referrer length, upgrade and signed-exchange flags, referrer policy and 64-bit restart time.
    for value in [u32::from(default_port(site.scheme())), 0, 1, 0, 0, 0, u32::from(policy), 0, 0] {
        info.extend_from_slice(&value.to_le_bytes());
    }
    Ok(info)
}

pub(in crate::network_role) fn callback(destination: &str, policy: u8, response: &NativeDocumentHead,
    relay: SocketAddr, start: ResponseTime) -> io::Result<Vec<u8>> {
    let mut bytes = notification(ON_RECEIVE_REDIRECT, 80);
    field(&mut bytes, 56, 24);
    let wrapper = object(&mut bytes, 64, 24);
    string(&mut bytes, wrapper + 8, &redirect_info(destination, response.headers.response_code(), policy)?);
    with_head(bytes, 72, response, relay, start, ResponseTime::now())
}

impl DocumentRedirect {
    pub(in crate::network_role) fn decode(bytes: &[u8], base: &str, previous_policy: u8) -> io::Result<Self> {
        if !(112..=services::MAX_FRAME_SIZE).contains(&bytes.len()) || !message(bytes, ON_RECEIVE_REDIRECT, 0, bytes.len())
            || wide(bytes, 56) != 24 {
            return Err(protocol("invalid document redirect callback"));
        }
        let mut objects = Objects { bytes, next: 80 };
        let wrapper = objects.structure(64, 24)?;
        if wide(bytes, wrapper + 16) != 0 { return Err(protocol("unexpected redirect handles")); }
        let (at, len) = objects.array(wrapper + 8, 1)?;
        let response = DocumentResponseMetadata::from_head(objects, 72)?;
        if !response.headers.is_redirect() { return Err(protocol("expected a redirect response head")); }
        let destination = destination(base, &response.headers).map_err(|_| protocol("invalid redirect location"))?;
        let policy = policy(&response.headers, previous_policy);
        if bytes[at..at + len] != redirect_info(&destination, response.headers.response_code(), policy)? {
            return Err(protocol("redirect information differs from its response head"));
        }
        Ok(Self { destination, response, policy })
    }
}

fn navigation_update(name: &[u8]) -> bool {
    [b"user-agent".as_slice(), b"sec-ch-ua", b"sec-ch-ua-mobile", b"sec-ch-ua-platform"].iter()
        .any(|allowed| name.eq_ignore_ascii_case(allowed))
}

#[derive(Debug)]
pub(in crate::network_role) struct HeaderUpdates {
    removed: Vec<String>,
    modified: Vec<(Vec<u8>, Vec<u8>)>,
}

impl HeaderUpdates {
    pub(in crate::network_role) fn decode(bytes: &[u8]) -> io::Result<Self> {
        if !(112..=services::MAX_FRAME_SIZE).contains(&bytes.len()) || !message(bytes, FOLLOW_REDIRECT, 0, bytes.len())
            || wide(bytes, 56) != 24 || wide(bytes, 72) != 0 { return Err(protocol("unsupported FollowRedirect parameters")); }
        let mut objects = Objects { bytes, next: 80 };
        let updates = objects.structure(64, 32)?;
        let (entries, count) = objects.array(updates + 8, 8)?;
        let mut removed = Vec::new();
        for i in 0..count {
            let name = objects.string(entries + i * 8)?;
            if !http1::http_util::is_valid_header_name(name.as_bytes()) { return Err(protocol("invalid removed redirect header")); }
            removed.push(name);
        }
        let modified = super::document_request::header_table(&mut objects, updates + 16)?.into_fields();
        if modified.iter().any(|(name, _)| !navigation_update(name)) {
            return Err(protocol("unsupported modified document redirect header"));
        }
        let exempt = super::document_request::header_table(&mut objects, updates + 24)?;
        if !exempt.into_fields().is_empty() || objects.next != bytes.len() {
            return Err(protocol("unsupported CORS-exempt redirect fields or trailing data"));
        }
        Ok(Self { removed, modified })
    }

    pub(super) fn apply(self, fields: &mut http1::request_headers::HttpRequestHeaders) {
        for name in self.removed { fields.remove(name.as_bytes()); }
        for (name, value) in self.modified { fields.set(&name, &value).expect("the modified headers were validated"); }
    }
}

pub(in crate::network_role) fn follow_message(target: &str, user_agent: &[u8]) -> io::Result<Vec<u8>> {
    let url = http1::request_url::RequestUrl::parse(target).map_err(|_| protocol("invalid redirect target"))?;
    let fields = crate::navigation_caller_headers(&url, user_agent).into_iter().filter(|(name, _)| navigation_update(name)).collect::<Vec<_>>();
    let removed = ["X-Browser-Dm-Token", "X-Client-Device-Id", "device-memory", "dpr", "width", "viewport-width",
        "rtt", "downlink", "ect", "sec-ch-ua", "sec-ch-ua-arch", "sec-ch-ua-platform", "sec-ch-ua-model",
        "sec-ch-ua-mobile", "sec-ch-ua-full-version", "sec-ch-ua-platform-version", "sec-ch-prefers-color-scheme",
        "sec-ch-ua-bitness", "sec-ch-viewport-height", "sec-ch-device-memory", "sec-ch-dpr", "sec-ch-width",
        "sec-ch-viewport-width", "sec-ch-ua-full-version-list", "sec-ch-ua-wow64", "save-data",
        "sec-ch-prefers-reduced-motion", "sec-ch-ua-form-factors", "sec-ch-prefers-reduced-transparency"];
    let mut bytes = notification(FOLLOW_REDIRECT, 80);
    field(&mut bytes, 56, 24);
    let updates = object(&mut bytes, 64, 32);
    let entries = array(&mut bytes, updates + 8, removed.len(), 8);
    for (i, name) in removed.iter().enumerate() { string(&mut bytes, entries + i * 8, name.as_bytes()); }
    super::document_start::headers(&mut bytes, updates + 16, &fields);
    super::document_start::headers(&mut bytes, updates + 24, &[]);
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_redirect_messages_match_the_frozen_browser_decision() {
        let target = format!("https://verified.https.test/after?x={}", "y".repeat(8192));
        let agent = format!("document-redirect-{}", "a".repeat(8192));
        assert_eq!(redirect_info(&target, 302, fetch::referrer::REDUCE_ON_CROSS_ORIGIN).unwrap(),
            include_bytes!("../../../data/hydrogen-document-redirect-info.bin").as_slice());
        let frozen = include_bytes!("../../../data/hydrogen-document-follow-redirect.bin");
        let message = follow_message(&target, agent.as_bytes()).unwrap();
        assert_eq!(message[..20], frozen[..20]);
        assert_eq!(message[24..48], frozen[24..48]);
        assert_eq!(message[56..], frozen[56..]);
        let mut headers = http1::request_headers::HttpRequestHeaders::default();
        headers.set(b"X-Client-Device-Id", b"old").unwrap();
        headers.set(b"User-Agent", b"old agent").unwrap();
        HeaderUpdates::decode(frozen).unwrap().apply(&mut headers);
        assert!(!headers.has(b"X-Client-Device-Id"));
        assert_eq!(headers.get(b"User-Agent"), Some(agent.as_bytes()));
    }
}
