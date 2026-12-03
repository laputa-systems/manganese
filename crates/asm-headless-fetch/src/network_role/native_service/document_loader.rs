use std::io;
use std::net::SocketAddr;
use std::sync::Arc;

use http1::request::RequestInfo;
use services::parcel::RouterTransfer;

use crate::{Cdp, ConnectionCounter, FetchError, NetLog, NetworkResponse};
use super::context::NetworkContextHeaders;
use super::document_request::CREATE_LOADER_AND_START;
use super::{message, protocol, wide, word};

/// A browser-initiated GET accepted on a trusted document factory, with its two fresh endpoints.
/// The factory owner checks the incoming parcel sequence and adopts the returned router transfers
/// on the same node link that received the message.
#[derive(Debug)]
pub struct DocumentLoaderStart {
    pub request_id: i32,
    pub request: DocumentGet,
    pub loader: RouterTransfer,
    pub client: RouterTransfer,
}

/// A canonical document target and its HTTP fields, kept together through transport dispatch.
#[derive(Debug)]
pub struct DocumentGet {
    target: String,
    fields: RequestInfo,
    activation: crate::UserActivation,
    kind: super::document_start::DocumentKind,
}

impl DocumentGet {
    pub(in crate::network_role) fn target(&self) -> &str { &self.target }

    pub(in crate::network_role) fn into_fields(self) -> RequestInfo { self.fields }

    pub(in crate::network_role) fn set_cookie_line(&mut self, value: String) {
        if !value.is_empty() { self.fields.caller_headers.retain(|(name, _)| !name.eq_ignore_ascii_case(b"Cookie")); }
        self.fields.cookie_line = value.into_bytes();
    }

    pub(in crate::network_role) fn is_https(&self) -> bool { self.fields.url.is_cryptographic() }

    pub(in crate::network_role) fn new(target: &str, context: Option<&NetworkContextHeaders>) -> Result<Self, FetchError> {
        if !crate::canonical_http_target(target) && !crate::https::canonical_https_target(target) {
            return Err(FetchError::InvalidTarget);
        }
        let (agent, language) = NetworkContextHeaders::values(context);
        Ok(Self { target: target.to_owned(), activation: crate::UserActivation::Active, kind: super::document_start::DocumentKind::Navigation,
            fields: crate::navigation_info_with_defaults(target, agent.as_bytes(), language.as_bytes()) })
    }

    pub(in crate::network_role) fn follow(&self, target: String, updates: super::document_redirect::HeaderUpdates) -> io::Result<Self> {
        let url = http1::request_url::RequestUrl::parse(&target).map_err(|_| protocol("invalid redirected document"))?;
        let mut fields = http1::request_headers::HttpRequestHeaders::default();
        for (name, value) in &self.fields.caller_headers {
            if name.get(..10).is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"sec-fetch-")) { continue; }
            fields.set(name, value).map_err(|_| protocol("invalid initial document header"))?;
        }
        fields.remove(b"Cookie");
        fields.remove(b"Cookie2");
        if !crate::download_resume::same_origin(&self.target, &target) {
            fields.remove(b"Authorization");
            fields.remove(b"Proxy-Authorization");
        }
        updates.apply(&mut fields);
        let info = match self.kind {
            super::document_start::DocumentKind::Navigation => crate::navigation_info_from_headers(url, &self.fields.user_agent, &self.fields.accept_language,
                self.activation, fields.into_fields()),
            super::document_start::DocumentKind::DownloadResume => super::document_request::download_request_info(url,
                &self.fields.user_agent, &self.fields.accept_language, fields.into_fields()),
        };
        Ok(Self { target, fields: info, activation: self.activation, kind: self.kind })
    }

    /// Issues this GET through the configured SOCKS relay and verifies HTTPS using the supplied trust policy.
    ///
    /// # Errors
    /// Returns the HTTP, relay, TLS or cancellation failure reported by the document transport.
    pub async fn fetch(&self, relay: SocketAddr, counter: Arc<ConnectionCounter>, tls: &tls_client::BrowserTls,
        deadline: runtime::Deadline, log: &NetLog, cdp: &Cdp) -> Result<NetworkResponse, FetchError> {
        if self.fields.url.is_cryptographic() {
            crate::https::https_context_navigation(relay, counter, &self.target, tls, deadline, &self.fields, log, cdp).await.outcome
        } else {
            crate::http_request_through(relay, counter, &self.target, self.fields.clone(), None, Some(deadline), log, cdp,
                crate::content_decoding::BodyMode::Raw, None).await
        }
    }
}

impl DocumentLoaderStart {
    /// Validates the initial navigation, including its frame origins, cookie sites, redirect chain,
    /// endpoint indices and browser context. Accepts the two-endpoint form used by the launcher.
    ///
    /// # Errors
    /// Rejects unsupported options, noncanonical URLs, mismatched isolation, or endpoints with
    /// outstanding traffic. The supplied descriptors must come from the decoded parcel table.
    pub fn decode(payload: &[u8], routers: Vec<RouterTransfer>, context: &NetworkContextHeaders) -> io::Result<Self> {
        if !(408..=services::MAX_FRAME_SIZE).contains(&payload.len()) || !message(payload, CREATE_LOADER_AND_START, 0, payload.len())
            || wide(payload, 56) != 48 || wide(payload, 80) != 24 || wide(payload, 104) != 304 {
            return Err(protocol("invalid document factory start"));
        }
        let [loader, client]: [_; 2] = routers.try_into().map_err(|_| protocol("expected loader and client handles"))?;
        for endpoint in [&loader, &client] {
            if !matches!(endpoint, RouterTransfer::Bypassed { outgoing: 0, decaying_length: 0, .. }) {
                return Err(protocol("expected fresh document loader endpoints"));
            }
        }
        let fields = super::document_request::DocumentRequestFields::decode(payload)?;
        let request_id = word(payload, 68) as i32;
        let expected = match fields.kind {
            super::document_start::DocumentKind::Navigation => context.document_get_with_options(request_id, &fields.target, &fields.headers, fields.activation, fields.referrer.as_deref(), fields.cache_load)?,
            super::document_start::DocumentKind::DownloadResume => context.download_resume(&fields.target, &fields.headers, fields.referrer.as_deref())?,
        };
        // Mojo assigns a trace nonce and creation timestamp independently for every message.
        if payload[..20] != expected[..20] || payload[24..48] != expected[24..48] || payload[56..] != expected[56..] {
            return Err(protocol("unsupported document factory request or isolation context"));
        }
        let request = DocumentGet { target: fields.target.clone(), activation: fields.activation, kind: fields.kind, fields: fields.into_request_info(context)? };
        Ok(Self { request_id, request, loader, client })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use services::parcel::{HEADER_BYTES, RouterTable};

    fn endpoints() -> Vec<RouterTransfer> {
        let frame = include_bytes!("../../../../services/tests/data/hydrogen-document-start.bin");
        let (parcel, table) = RouterTable::from_header(frame[..HEADER_BYTES].try_into().unwrap()).unwrap();
        let mut routers = table.decode(&frame[HEADER_BYTES + parcel.payload_len + parcel.padding()..], parcel.sublink).unwrap();
        let client = routers.pop().unwrap();
        vec![routers.remove(0), client]
    }

    #[test]
    fn admitted_factory_requests_reach_the_http_and_h2_origins_through_socks() {
        use crate::test_support::{Closing, HttpsOrigin, OriginScript, RelayMode, fixture_tls, spawn_relay};
        use std::time::Duration;

        let mut h2 = HttpsOrigin::new(OriginScript::H2Respond { body: b"secure document".to_vec(), closing: Closing::CloseNotify });
        h2.alpn = vec![b"h2".to_vec()];
        let context = NetworkContextHeaders { user_agent: "factory-client/1".into(), accept_language: "fr".into() };
        for (target, mode, expected_body, destination) in [
            ("http://forms.test/page", RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nContent-Length: 13\r\n\r\nhttp document".to_vec() }, b"http document".as_slice(), "forms.test:80"),
            ("https://verified.https.test/page", RelayMode::Https(h2), b"secure document".as_slice(), "verified.https.test:443"),
        ] {
            let mut relay = spawn_relay(mode);
            let message = context.document_get_message(-19, target).unwrap();
            let load = DocumentLoaderStart::decode(&message, endpoints(), &context).unwrap();
            let deadline = runtime::Deadline::after(Duration::from_secs(5)).unwrap();
            let response = smol::block_on(load.request.fetch(relay.address(), relay.counter().clone(), &fixture_tls(),
                deadline, &NetLog::disabled(), &Cdp::disabled())).unwrap();
            assert_eq!(response.status, 200);
            assert_eq!(response.body, expected_body);
            assert_eq!(*relay.observations().connect_target.lock().unwrap(), destination);
            if target.starts_with("https:") {
                let observed = relay.observations().h2.headers.lock().unwrap();
                let frame = observed.as_ref().unwrap();
                let fields = h2::decode_headers(&frame.payload, frame.flags).unwrap();
                assert!(fields.iter().any(|(key, value)| key == "user-agent" && value == "factory-client/1"));
                assert!(fields.iter().any(|(key, value)| key == "accept-language" && value == "fr"));
            } else {
                let observed = relay.observations().request_bytes.lock().unwrap();
                let wire = std::str::from_utf8(&observed).unwrap();
                assert!(wire.lines().any(|line| line == "User-Agent: factory-client/1"));
                assert!(wire.lines().any(|line| line == "Accept-Language: fr"));
            }
            relay.stop_and_join();
        }
    }

    #[test]
    fn document_factory_admits_only_its_initial_first_party_navigation() {
        let target = "https://sub.example.com:9443/one";
        let context = NetworkContextHeaders::default();
        let message = context.document_get_message(-7, target).unwrap();
        let start = DocumentLoaderStart::decode(&message, endpoints(), &context).unwrap();
        assert_eq!(start.request_id, -7);
        assert_eq!(start.request.target, target);
        assert_eq!(start.request.fields.url.host_and_optional_port(), "sub.example.com:9443");
        let [loader, client]: [_; 2] = endpoints().try_into().unwrap();
        assert_eq!((start.loader, start.client), (loader, client));
        let trusted = 312 + wide(&message, 312) as usize;
        let isolation = trusted + 8 + wide(&message, trusted + 8) as usize;
        let top = isolation + 16 + wide(&message, isolation + 16) as usize;
        let frame = isolation + 24 + wide(&message, isolation + 24) as usize;
        let cookies = isolation + 40 + wide(&message, isolation + 40) as usize;
        for index in [64, 72, 88, 104 + 32, 104 + 48, 104 + 108, top + 24, frame + 24, cookies + 16, trusted + 32] {
            let mut changed = message.clone();
            changed[index] ^= 1;
            assert!(DocumentLoaderStart::decode(&changed, endpoints(), &context).is_err(), "field {index}");
        }
        let mut endpoints = endpoints();
        if let RouterTransfer::Bypassed { outgoing, .. } = &mut endpoints[1] { *outgoing = 1; }
        assert!(DocumentLoaderStart::decode(&message, endpoints, &context).is_err());
        assert!(DocumentLoaderStart::decode(&message, Vec::new(), &context).is_err());
    }

    #[test]
    fn factory_request_preserves_navigation_referrer_and_cache_load() {
        let context = NetworkContextHeaders::default();
        let target = "https://example.com/page";
        let referrer = "https://origin.test/source?q=1";
        for (cache, expected) in [(http1::request::CacheLoad::Normal, None),
            (http1::request::CacheLoad::ValidateCache, Some(b"max-age=0".as_slice())),
            (http1::request::CacheLoad::BypassCache, Some(b"no-cache".as_slice()))] {
            let message = context.document_get_with_options(-7, target, &[], crate::UserActivation::Active, Some(referrer), cache).unwrap();
            let start = DocumentLoaderStart::decode(&message, endpoints(), &context).unwrap();
            let request = http1::client::PreparedRequest::new(&start.request.fields).unwrap();
            assert_eq!(request.header(b"Referer"), Some(referrer.as_bytes()));
            assert_eq!(request.header(b"Cache-Control"), expected);
        }
        assert!(context.document_get_with_options(-7, target, &[], crate::UserActivation::Active,
            Some("https://origin.test/source#fragment"), http1::request::CacheLoad::Normal).is_err());
        let mut invalid = context.document_get_message(-7, target).unwrap();
        invalid[104 + 88] |= 3;
        assert!(DocumentLoaderStart::decode(&invalid, endpoints(), &context).is_err());
    }

    #[test]
    fn followed_download_request_preserves_range_and_empty_fetch_destination() {
        let context = NetworkContextHeaders::default();
        let fields = [
            (b"Range".to_vec(), b"bytes=131072-".to_vec()),
            (b"If-Range".to_vec(), b"\"download-restart\"".to_vec()),
            (b"Accept-Encoding".to_vec(), b"identity".to_vec()),
            (b"Authorization".to_vec(), b"test-credential".to_vec()),
            (b"Proxy-Authorization".to_vec(), b"test-proxy-credential".to_vec()),
            (b"Cookie".to_vec(), b"test=cookie".to_vec()),
        ];
        let message = context.download_resume("https://one.test/attachment", &fields, None).unwrap();
        for (target, same_origin) in [("https://one.test/next", true), ("https://two.test/next", false)] {
            let start = DocumentLoaderStart::decode(&message, endpoints(), &context).unwrap();
            let follow = super::super::document_redirect::follow_message(target, context.user_agent.as_bytes()).unwrap();
            let updates = super::super::document_redirect::HeaderUpdates::decode(&follow).unwrap();
            let request = start.request.follow(target.to_owned(), updates).unwrap();
            let prepared = http1::client::PreparedRequest::new(&request.fields).unwrap();
            assert_eq!(prepared.header(b"Range"), Some(b"bytes=131072-".as_slice()));
            assert_eq!(prepared.header(b"If-Range"), Some(b"\"download-restart\"".as_slice()));
            assert_eq!(prepared.header(b"Accept-Encoding"), Some(b"identity".as_slice()));
            assert_eq!(prepared.header(b"Sec-Fetch-Dest"), Some(b"empty".as_slice()));
            assert_eq!(prepared.header(b"Sec-Fetch-User"), None);
            assert_eq!(prepared.header(b"Cookie"), None);
            assert_eq!(prepared.header(b"Authorization").is_some(), same_origin);
            assert_eq!(prepared.header(b"Proxy-Authorization").is_some(), same_origin);
        }
    }
}
