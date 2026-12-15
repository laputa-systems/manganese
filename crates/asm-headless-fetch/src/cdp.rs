use std::cell::{Cell, RefCell};
use std::fmt::Write as _;
use std::rc::Rc;
use devtools_endpoint::endpoint::monotonic_timestamp as timestamp;
use devtools_endpoint::endpoint::{AuthenticationResponse, DocumentCapture, DocumentDecision, DocumentInterception, DocumentRequest, EventPublisher, FulfilledDocument};
use std::time::{SystemTime, UNIX_EPOCH};

use http1::response_headers::HttpResponseHeaders;
use net_policy::http_auth::BasicCredentials;

use crate::content_decoding::{self, BodyMode};
use crate::document_cache::{MAX_ENTRY_BYTES, Validated};
use crate::http_auth::{Challenge, ChallengeAnswer, CredentialCache, RequestAuthentication};
use crate::mime_sniffing::{TypePlan, declared_type};
use crate::network_role::{BodyDelivery, DocumentTransfer, MAX_DOCUMENT_BYTES, NetworkHead, OutgoingChunk, ReportedCt, TransportHead};
use crate::resource_fetch::HeadAction;

pub(crate) struct NativeDocumentHead {
    pub headers: HttpResponseHeaders,
    pub mime_type: String,
    pub header_bytes: u64,
    pub session: Option<Rc<tls_client::SessionInfo>>,
}

pub const ERR_FAILED: i32 = -2;
pub const ERR_ABORTED: i32 = -3;
pub(crate) const ERR_BLOCKED_BY_CLIENT: i32 = -20;
pub(crate) const ERR_ALPN_NEGOTIATION_FAILED: i32 = -122;
const ERR_BLOCKED_BY_RESPONSE: i32 = -27;
pub(crate) const ERR_INVALID_AUTH_CREDENTIALS: i32 = -338;
pub(crate) const ERR_INVALID_RESPONSE: i32 = -320;
pub(crate) const ERR_HTTP_RESPONSE_CODE_FAILURE: i32 = -379;
pub(crate) const ERR_HTTP2_PROTOCOL_ERROR: i32 = -337;
pub(crate) const ERR_HTTP2_SERVER_REFUSED_STREAM: i32 = -351;
pub(crate) const ERR_HTTP_1_1_REQUIRED: i32 = -365;

pub(crate) enum DocumentAction {
    Send { authorized: bool },
    Fulfill(FulfilledDocument),
}

struct LoadingFailure {
    error_text: String,
    canceled: bool,
    blocked_reason: Option<&'static str>,
}

#[derive(Debug)]
struct Request {
    method: String,
    url: String,
    resource_type: &'static str,
}

#[derive(Debug, Default)]
struct State {
    request: Option<Request>,
    terminal: bool,
    events: Vec<String>,
}

#[derive(Default)]
enum Validation {
    #[default]
    None,
    Waiting(std::rc::Rc<crate::document_cache::Document>),
    Received(Validated),
}

struct NavigationEvents {
    frame_id: String,
    loader_id: String,
    publish: Box<dyn Fn(&str)>,
    terminal: Cell<bool>,
    detached: Cell<bool>,
    flight: std::rc::Rc<crate::document_cache::Flight>,
    validation: RefCell<Validation>,
    cache_completion: Cell<CacheCompletion>,
    failure_deferred: Cell<bool>,
    deferred_failure: RefCell<Option<LoadingFailure>>,
}

#[derive(Clone, Copy, Default)]
enum CacheCompletion {
    #[default]
    Immediate,
    Waiting,
    Finished(usize),
}

pub(crate) struct CachePublication<'a>(&'a Cdp);

impl CachePublication<'_> {
    pub(crate) fn finish(self) {
        if let Some(nav) = &self.0.navigation && let CacheCompletion::Finished(length) = nav.cache_completion.take() {
            self.0.publish_terminal("Network.loadingFinished", &format!(",\"encodedDataLength\":{length}"));
        }
    }
}

impl Drop for CachePublication<'_> {
    fn drop(&mut self) {
        if let Some(nav) = &self.0.navigation { nav.cache_completion.take(); }
    }
}

#[derive(Debug)]
pub(crate) struct ResponseIdentity {
    pub(crate) protocol: String,
    pub(crate) status_text: String,
    pub(crate) chain: Option<Vec<Vec<u8>>>,
    pub(crate) ct: Option<tls_client::CtCompliance>,
    pub(crate) tls: Option<(u16, u16)>,
}

impl std::fmt::Debug for NavigationEvents {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("NavigationEvents").field("frame_id", &self.frame_id).field("loader_id", &self.loader_id).finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub(crate) struct ResponseHead {
    pub status: i32,
    pub refused_authentication: bool,
    pub is_download: bool,
    pub failed_download: bool,
    pub empty_error: bool,
    pub set_cookies: Vec<Vec<u8>>,
    pub redirect: Option<(Vec<u8>, String)>,
    pub referrer_policy: Option<u8>,
    pub verified_chain: Option<Vec<Vec<u8>>>,
}

impl ResponseHead {
    /// The net error that ends the navigation at this head, if it produces no document.
    pub(crate) fn navigation_error(&self) -> Option<i32> {
        if self.refused_authentication { Some(ERR_INVALID_AUTH_CREDENTIALS) }
        else if self.failed_download { Some(ERR_INVALID_RESPONSE) }
        else if self.is_download || matches!(self.status, 204 | 205 | 304) { Some(ERR_ABORTED) }
        else if self.empty_error { Some(ERR_HTTP_RESPONSE_CODE_FAILURE) }
        else { None }
    }
}

pub(crate) fn tls_security_names(version: u16, suite: u16) -> Option<(&'static str, &'static str, &'static str)> {
    let (protocol, cipher, exchange) = match (version, suite) {
        (0x0304, 0x1301) => ("TLS 1.3", "AES_128_GCM", ""),
        (0x0304, 0x1302) => ("TLS 1.3", "AES_256_GCM", ""),
        (0x0304, 0x1303) => ("TLS 1.3", "CHACHA20_POLY1305", ""),
        (0x0303, 0xc02b) => ("TLS 1.2", "AES_128_GCM", "ECDHE_ECDSA"),
        (0x0303, 0xc02f) => ("TLS 1.2", "AES_128_GCM", "ECDHE_RSA"),
        (0x0303, 0xc02c) => ("TLS 1.2", "AES_256_GCM", "ECDHE_ECDSA"),
        (0x0303, 0xc030) => ("TLS 1.2", "AES_256_GCM", "ECDHE_RSA"),
        (0x0303, 0xcca9) => ("TLS 1.2", "CHACHA20_POLY1305", "ECDHE_ECDSA"),
        (0x0303, 0xcca8) => ("TLS 1.2", "CHACHA20_POLY1305", "ECDHE_RSA"),
        (0x0303, 0xc013) => ("TLS 1.2", "AES_128_CBC", "ECDHE_RSA"),
        (0x0303, 0xc014) => ("TLS 1.2", "AES_256_CBC", "ECDHE_RSA"),
        (0x0303, 0x009c) => ("TLS 1.2", "AES_128_GCM", "RSA"),
        (0x0303, 0x009d) => ("TLS 1.2", "AES_256_GCM", "RSA"),
        (0x0303, 0x002f) => ("TLS 1.2", "AES_128_CBC", "RSA"),
        (0x0303, 0x0035) => ("TLS 1.2", "AES_256_CBC", "RSA"),
        _ => return None,
    };
    Some((protocol, cipher, exchange))
}

/// Records the CDP `Network` events one request produces.
#[derive(Debug)]
pub struct Cdp {
    enabled: bool,
    state: RefCell<State>,
    response_head: Option<smol::channel::Sender<ResponseHead>>,
    pub(crate) native_session: RefCell<Option<Rc<tls_client::SessionInfo>>>,
    native_head: Option<smol::channel::Sender<NativeDocumentHead>>,
    native_target: Option<String>,
    transport_head: Option<smol::channel::Sender<TransportHead>>,
    transport_head_decision: Option<smol::channel::Receiver<HeadAction>>,
    transport_body: Option<TransportBody>,
    resource_stream: Option<smol::channel::Sender<Vec<u8>>>,
    transport_length: Cell<Option<usize>>,
    transport_payload: Cell<u64>,
    record_response_identity: bool,
    response_identity: RefCell<Option<ResponseIdentity>>,
    cache_body_capture: RefCell<CacheBodyCapture>,
    cache_tail_limit: Cell<Option<usize>>,
    cached_download: RefCell<Option<Vec<u8>>>,
    download: Option<std::rc::Rc<crate::download::DownloadStream>>,
    document_capture: Option<DocumentCapture>,
    live_document: Cell<bool>,
    fetch_publisher: Option<EventPublisher>,
    authentication: RefCell<Authentication>,
    challenger: Challenger,
    credentials: RefCell<Option<CredentialBinding>>,
    navigation: Option<NavigationEvents>,
    redirect_response: RefCell<Option<String>>,
    redirect_followed: std::cell::Cell<bool>,
    verified_chain: RefCell<Option<Vec<Vec<u8>>>>,
    certificate_transparency: Cell<Option<tls_client::CtCompliance>>,
    tls_parameters: Cell<Option<(u16, u16)>>,
    /// Whether the reader of this response's body found no decoded byte in it.
    empty_body: Cell<bool>,
}

#[derive(Debug, Default)]
enum Authentication {
    #[default]
    Unchallenged,
    Retry(Authorization),
    Retried,
    /// Nothing answered the challenge, so the navigation fails as headless Chromium's does.
    Refused,
}

/// The debugger session that answers this request's challenges.
#[derive(Default)]
struct Challenger(RefCell<Option<DocumentInterception>>);

impl std::fmt::Debug for Challenger {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { formatter.debug_struct("Challenger").finish_non_exhaustive() }
}

struct Authorization(String);

impl std::fmt::Debug for Authorization {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { formatter.write_str("redacted") }
}

#[derive(Default)]
enum CacheBodyCapture {
    #[default]
    Disabled,
    Capture,
    Received(Vec<u8>),
    Truncated(Vec<u8>),
}

impl std::fmt::Debug for CacheBodyCapture {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Disabled => "Disabled",
            Self::Capture => "Capture",
            Self::Received(_) => "Received",
            Self::Truncated(_) => "Truncated",
        })
    }
}

struct CredentialBinding {
    request: RequestAuthentication,
    displayed_url: String,
}

impl std::fmt::Debug for CredentialBinding {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("CredentialBinding").finish_non_exhaustive()
    }
}

#[derive(Debug)]
struct TransportBody {
    transfer: Option<DocumentTransfer>,
    outgoing: smol::channel::Sender<OutgoingChunk>,
    delivery: Cell<BodyDelivery>,
    transferred: Cell<usize>,
}

impl Default for Cdp {
    fn default() -> Self {
        Self::disabled()
    }
}

impl Cdp {
    pub fn enabled() -> Self {
        Self { enabled: true, ..Self::disabled() }
    }

    pub fn disabled() -> Self {
        Cdp { enabled: false, state: RefCell::new(State::default()), document_capture: None, live_document: Cell::default(), fetch_publisher: None, authentication: RefCell::default(), challenger: Challenger::default(), credentials: RefCell::default(), download: None, response_head: None, native_head: None, native_target: None, native_session: RefCell::default(), transport_head: None, transport_head_decision: None, transport_body: None, resource_stream: None, transport_length: Cell::default(), transport_payload: Cell::default(), record_response_identity: false, response_identity: RefCell::default(), cache_body_capture: RefCell::default(), cache_tail_limit: Cell::default(), cached_download: RefCell::default(), navigation: None, redirect_response: RefCell::new(None), redirect_followed: std::cell::Cell::new(false), verified_chain: RefCell::new(None), certificate_transparency: Cell::new(None), tls_parameters: Cell::new(None), empty_body: Cell::default() }
    }

    #[cfg(test)]
    pub(crate) fn with_response_head(response_head: smol::channel::Sender<ResponseHead>) -> Self {
        Self { response_head: Some(response_head), ..Self::enabled() }
    }

    pub(crate) fn with_navigation(response_head: smol::channel::Sender<ResponseHead>, frame_id: String, loader_id: String, publish: impl Fn(&str) + 'static) -> Self {
        Self { response_head: Some(response_head), navigation: Some(NavigationEvents { frame_id, loader_id, publish: Box::new(publish), terminal: Cell::new(false), detached: Cell::default(), flight: Default::default(), validation: RefCell::default(), cache_completion: Cell::default(), failure_deferred: Cell::default(), deferred_failure: RefCell::default() }), ..Self::enabled() }
    }

    pub(crate) fn with_transport_head(transport_head: smol::channel::Sender<TransportHead>) -> Self {
        Self { transport_head: Some(transport_head), ..Self::disabled() }
    }

    pub(crate) fn with_transport_body(transport_head: smol::channel::Sender<TransportHead>, transfer: DocumentTransfer,
        outgoing: smol::channel::Sender<OutgoingChunk>, transport_head_decision: Option<smol::channel::Receiver<HeadAction>>) -> Self {
        let tail_limit = match transfer {
            DocumentTransfer::CacheRepair { tail_limit } => tail_limit,
            _ => None,
        };
        Self { transport_body: Some(TransportBody { transfer: Some(transfer), outgoing, delivery: Cell::default(), transferred: Cell::default() }),
            transport_head_decision, cache_tail_limit: Cell::new(tail_limit),
            ..Self::with_transport_head(transport_head) }
    }

    pub(crate) fn with_native_transport(transport_head: smol::channel::Sender<TransportHead>, native_head: smol::channel::Sender<NativeDocumentHead>,
        transfer: DocumentTransfer, outgoing: smol::channel::Sender<OutgoingChunk>, decision: Option<smol::channel::Receiver<HeadAction>>, target: &str) -> Self {
        Self { native_head: Some(native_head), native_target: Some(target.to_owned()), ..Self::with_transport_body(transport_head, transfer, outgoing, decision) }
    }

    pub(crate) fn stream_resource(sender: smol::channel::Sender<Vec<u8>>) -> Self {
        Self { resource_stream: Some(sender), ..Self::disabled() }
    }

    pub(crate) fn native_document(head: smol::channel::Sender<NativeDocumentHead>, body: smol::channel::Sender<OutgoingChunk>) -> Self {
        Self { native_head: Some(head), transport_body: Some(TransportBody { transfer: None, outgoing: body,
            delivery: Cell::new(BodyDelivery::Document), transferred: Cell::default() }), ..Self::disabled() }
    }

    pub(crate) fn with_resource_transport(outgoing: smol::channel::Sender<OutgoingChunk>) -> Self {
        Self { transport_body: Some(TransportBody { transfer: None, outgoing, delivery: Cell::new(BodyDelivery::Resource), transferred: Cell::default() }), ..Self::disabled() }
    }

    fn decoding_mode(&self, mode: BodyMode) -> BodyMode {
        if self.resource_stream.is_some() || self.transport_body.as_ref().is_some_and(|body| matches!(body.delivery.get(), BodyDelivery::Download | BodyDelivery::Resource)) { BodyMode::Raw } else { mode }
    }

    pub(crate) fn capture_cache_body(&self) { self.cache_body_capture.replace(CacheBodyCapture::Capture); }

    pub(crate) fn take_encoded_body(&self) -> Option<Vec<u8>> {
        match self.cache_body_capture.take() {
            CacheBodyCapture::Received(body) => Some(body),
            _ => None,
        }
    }

    pub(crate) fn preserve_truncated_body(&self, status: i32, body: Vec<u8>) {
        if status == 200 && !body.is_empty() && body.len() <= MAX_ENTRY_BYTES
            && matches!(*self.cache_body_capture.borrow(), CacheBodyCapture::Capture) {
            self.cache_body_capture.replace(CacheBodyCapture::Truncated(body));
        }
    }

    pub(crate) fn take_truncated_body(&self) -> Option<Vec<u8>> {
        match self.cache_body_capture.take() {
            CacheBodyCapture::Truncated(body) => Some(body),
            _ => None,
        }
    }

    pub(crate) async fn decode_body(&self, mode: BodyMode, status: i32, fields: &[(&[u8], &[u8])], body: Vec<u8>) -> Result<Vec<u8>, ()> {
        let mode = self.decoding_mode(mode);
        let encoded = (matches!(*self.cache_body_capture.borrow(), CacheBodyCapture::Capture) && mode == BodyMode::Document && status == 200
            && !body.is_empty() && body.len() <= MAX_ENTRY_BYTES && !content_decoding::codings(fields).is_empty()).then(|| body.clone());
        let body = content_decoding::decode(mode, status, fields, body).await?;
        if let Some(encoded) = encoded && encoded.len().saturating_add(body.len()) <= MAX_ENTRY_BYTES {
            self.cache_body_capture.replace(CacheBodyCapture::Received(encoded));
        }
        Ok(body)
    }

    pub(crate) fn transport_length(&self) -> Option<usize> { self.transport_length.get() }

    pub(crate) fn transport_payload(&self) -> u64 { self.transport_payload.get() }

    pub(crate) fn set_verified_chain(&self, chain: Option<&[Vec<u8>]>) { *self.verified_chain.borrow_mut() = chain.map(<[Vec<u8>]>::to_vec); }
    pub(crate) fn set_certificate_transparency(&self, ct: Option<tls_client::CtCompliance>) { self.certificate_transparency.set(ct); }
    pub(crate) fn set_tls_parameters(&self, version: Option<u16>, suite: Option<u16>) { self.tls_parameters.set(version.zip(suite)); }
    pub(crate) fn set_empty_body(&self, empty: bool) { self.empty_body.set(empty); }

    pub(crate) fn validate_document(&self, document: std::rc::Rc<crate::document_cache::Document>) {
        self.navigation.as_ref().expect("a document cache belongs to a navigation")
            .validation.replace(Validation::Waiting(document));
    }

    pub(crate) fn take_validated(&self) -> Option<Validated> {
        match self.navigation.as_ref()?.validation.take() {
            Validation::Received(response) => Some(response),
            _ => None,
        }
    }

    pub(crate) fn recording_identity() -> Self { Self { record_response_identity: true, ..Self::disabled() } }

    pub(crate) fn recording_cache_repair(tail_limit: Option<usize>) -> Self {
        Self { cache_tail_limit: Cell::new(tail_limit), ..Self::recording_identity() }
    }

    pub(crate) fn take_response_identity(&self) -> Option<ResponseIdentity> { self.response_identity.take() }

    pub(crate) fn resource_transport_head(&self, status: i32, headers: &[(&[u8], &[u8])], protocol: &str, reason: &str,
        delivery: BodyDelivery) -> TransportHead {
        let head = NetworkHead {
            status, headers: headers.iter().map(|(name, value)| (name.to_vec(), value.to_vec())).collect(),
            mime_type: String::new(), status_text: reason.into(), protocol: protocol.into(),
            verified_chain: self.verified_chain.borrow().clone(),
            tls: self.tls_parameters.get().map(|(version, suite)| crate::network_role::TlsParameters { version, suite }),
        };
        TransportHead { head, delivery, empty_body: false, auth_preferences: None, certificate_transparency: None }
    }

    pub(crate) fn cache_flight(&self) -> &std::rc::Rc<crate::document_cache::Flight> {
        &self.navigation.as_ref().expect("the shared cache belongs to a navigation").flight
    }

    /// Ends a stopped load after its response committed, which Chromium reports without a terminal event.
    pub(crate) fn stop_document(&self) {
        self.state.borrow_mut().terminal = true;
        let navigation = self.navigation.as_ref().expect("a navigation has an observer");
        navigation.terminal.set(true);
        navigation.detached.set(true);
    }

    pub(crate) fn detach_document(&self) {
        self.cancel_if_pending();
        self.navigation.as_ref().expect("a navigation has an observer").detached.set(true);
    }

    pub(crate) fn set_redirect_response(&self, response: Option<String>) { *self.redirect_response.borrow_mut() = response; }
    pub(crate) fn follow_redirect(&self) { self.redirect_followed.set(true); }

    pub(crate) fn defer_navigation_failure(&self) {
        self.navigation.as_ref().expect("a provisional request has a navigation").failure_deferred.set(true);
    }

    pub(crate) fn ensure_navigation_request(&self, url: &str) {
        if self.state.borrow().request.is_none() {
            self.navigation_request_will_be_sent("GET", url, &[], None);
        }
    }

    pub(crate) fn publish_deferred_failure(&self) {
        let Some(navigation) = &self.navigation else { return; };
        navigation.failure_deferred.set(false);
        if let Some(failure) = navigation.deferred_failure.take() {
            self.publish_loading_failed(&failure);
        }
    }

    pub fn render(&self) -> Vec<String> {
        self.state.borrow().events.clone()
    }

    pub fn request_will_be_sent(&self, method: &str, url: &str) {
        self.request_started(method, url, "Document");
    }

    pub(crate) fn fetch_request_will_be_sent(&self, method: &str, url: &str) {
        self.request_started(method, url, "Fetch");
    }

    pub(crate) fn connect_fetch(&mut self, publisher: EventPublisher) { self.fetch_publisher = Some(publisher); }

    pub(crate) async fn document_request(&self, url: &str, info: &mut http1::request::RequestInfo, request: &mut http1::client::PreparedRequest)
        -> Result<DocumentAction, crate::FetchError> {
        if matches!(*self.authentication.borrow(), Authentication::Retried) { return Ok(DocumentAction::Send { authorized: false }); }
        let displayed = self.credentials.borrow().as_ref().map(|binding| binding.displayed_url.clone());
        let url = displayed.as_deref().unwrap_or(url);
        let method = std::str::from_utf8(&info.method).expect("a navigation method is ASCII");
        let Some(navigation) = &self.navigation else {
            self.request_will_be_sent(method, url);
            return Ok(DocumentAction::Send { authorized: self.authorize_document_request(info, request)? });
        };
        let mut names: Vec<&[u8]> = info.caller_headers.iter().filter(|(name, _)| !name.eq_ignore_ascii_case(b"authorization"))
            .map(|(name, _)| name.as_slice()).collect();
        for name in [b"Accept-Language".as_slice(), b"Referer".as_slice()] {
            if !names.iter().any(|existing| existing.eq_ignore_ascii_case(name)) {
                names.push(name);
            }
        }
        let headers: Vec<_> = names.into_iter().filter_map(|name| request.header(name).map(|value| (name, value))).collect();
        let body = match &info.upload { http1::request::UploadBody::Bytes(bytes) => Some(bytes.as_slice()), _ => None };
        self.navigation_request_will_be_sent(method, url, &headers, body);
        if let Some(publisher) = &self.fetch_publisher {
            match publisher.pause_document_request(DocumentRequest { frame: &navigation.frame_id,
                loader: &navigation.loader_id, url, headers: &headers }).await {
                DocumentDecision::Continue(Some(interception)) => { self.challenger.0.replace(Some(interception)); }
                DocumentDecision::Continue(None) => (),
                DocumentDecision::Fulfill(response) => return Ok(DocumentAction::Fulfill(response)),
                DocumentDecision::Fail(code) => {
                    let blocked_reason = match code {
                        ERR_BLOCKED_BY_CLIENT => Some("inspector"),
                        ERR_BLOCKED_BY_RESPONSE => Some("other"),
                        _ => None,
                    };
                    self.publish_failure(LoadingFailure { error_text: error_text(code), canceled: code == ERR_ABORTED, blocked_reason });
                    return Err(crate::FetchError::Interception(code));
                }
            }
        }
        Ok(DocumentAction::Send { authorized: self.authorize_document_request(info, request)? })
    }

    pub(crate) async fn fulfill_document(&self, response: FulfilledDocument) -> Result<crate::NetworkResponse, crate::FetchError> {
        let status = i32::from(response.status);
        let fields: Vec<_> = response.headers.iter().map(|(name, value)| (name.as_slice(), value.as_slice())).collect();
        let mime = self.stored_type(status, &fields, &response.body);
        self.set_empty_body(response.body.is_empty());
        let redirect = self.publish_response_head(status, &mime, "http/1.1", false, &response.phrase, &fields);
        self.yield_to_navigation().await;
        let mut body = Vec::new();
        if !redirect {
            self.receive_chunk(&response.body, &mut body).await
                .map_err(|error| crate::FetchError::Http1(error.map_connect(crate::https::HttpsDialError::Connect)))?;
            self.finish_download().await;
            self.body_finished(response.body.len(), &fields, &body);
        }
        Ok(crate::NetworkResponse { status, headers: response.headers, body })
    }

    pub(crate) fn intercepts_authentication(&self) -> bool { self.challenger.0.borrow().is_some() }

    pub(crate) fn needs_authentication_head(&self) -> bool {
        self.intercepts_authentication() || self.credentials.borrow().as_ref().is_some_and(|binding| binding.request.may_renew())
    }

    pub(crate) fn has_auth_retry(&self) -> bool { matches!(*self.authentication.borrow(), Authentication::Retry(_)) }

    pub(crate) fn authentication_refused(&self) -> bool { matches!(*self.authentication.borrow(), Authentication::Refused) }

    pub(crate) fn take_auth_retry(&self) -> Option<String> {
        if !self.has_auth_retry() { return None; }
        let Authentication::Retry(Authorization(retry)) = self.authentication.replace(Authentication::Retried) else { unreachable!() };
        Some(retry)
    }

    /// Binds the browser's credentials to a request and returns the address to fetch,
    /// which never carries the URL's own credentials.
    pub(crate) fn bind_credentials(&self, address: &str, url: url::Url, cache: &Rc<RefCell<CredentialCache>>) -> String {
        let carries_credentials = !url.username().is_empty() || url.password().is_some();
        let request = RequestAuthentication::new(Rc::clone(cache), url);
        let fetched = if carries_credentials { request.url().to_string() } else { address.to_owned() };
        self.credentials.replace(Some(CredentialBinding { request, displayed_url: address.to_owned() }));
        fetched
    }

    fn authorize_document_request(&self, info: &mut http1::request::RequestInfo, request: &mut http1::client::PreparedRequest)
        -> Result<bool, crate::FetchError> {
        let Some(authorization) = self.credentials.borrow_mut().as_mut().and_then(|binding| binding.request.preemptive()) else { return Ok(false); };
        info.caller_headers.push((b"Authorization".to_vec(), authorization.into_bytes()));
        *request = http1::client::PreparedRequest::new(info).map_err(|_| crate::FetchError::InvalidTarget)?;
        Ok(true)
    }

    pub(crate) async fn authenticate_response(&self, prefs: crate::http_auth::AuthPreferences, status: i32, fields: &[(&[u8], &[u8])]) -> HeadAction {
        if status != 401 { return HeadAction::Read; }
        let answer = match self.credentials.borrow_mut().as_mut() {
            Some(binding) => binding.request.challenged(prefs, fields),
            None => return HeadAction::Read,
        };
        match answer {
            ChallengeAnswer::Deliver => HeadAction::Read,
            ChallengeAnswer::Retry(authorization) => self.retry_with(authorization),
            ChallengeAnswer::Ask(challenge) => self.ask_debugger(challenge).await,
        }
    }

    async fn ask_debugger(&self, challenge: Challenge) -> HeadAction {
        let interception = self.challenger.0.take();
        let response = match &interception {
            Some(interception) => {
                let origin = self.credentials.borrow().as_ref().expect("a challenge has a credential binding").request.url().origin().ascii_serialization();
                let (realm, scheme) = challenge.scope();
                interception.authenticate(&origin, realm, scheme).await
            }
            None => AuthenticationResponse::Default,
        };
        self.challenger.0.replace(interception);
        match response {
            AuthenticationResponse::Cancel => return HeadAction::Read,
            AuthenticationResponse::Credentials { username, password } => {
                let authorization = BasicCredentials::new(&username, &password).and_then(|credentials|
                    self.credentials.borrow_mut().as_mut().expect("a challenge has a credential binding").request.answer(challenge, credentials));
                if let Some(authorization) = authorization { return self.retry_with(authorization); }
            }
            AuthenticationResponse::Default => (),
        }
        if self.navigation.is_some() { self.authentication.replace(Authentication::Refused); }
        HeadAction::Read
    }

    fn retry_with(&self, authorization: String) -> HeadAction {
        self.authentication.replace(Authentication::Retry(Authorization(authorization)));
        HeadAction::Finish
    }

    pub(crate) async fn await_transport_head_decision(&self) -> HeadAction {
        match &self.transport_head_decision {
            Some(answer) => answer.recv().await.unwrap_or(HeadAction::Reject),
            None => HeadAction::Read,
        }
    }

    /// Lets the navigation answer its command before a body that has already arrived finishes loading,
    /// as Chromium replies at commit.
    pub(crate) async fn yield_to_navigation(&self) {
        if self.navigation.is_some() { smol::future::yield_now().await; }
    }

    pub(crate) fn observes_native_document(&self) -> bool { self.native_head.is_some() }

    pub(crate) async fn h2_native_head(&self, status: i32, fields: &[(&[u8], &[u8])], mime_type: &str, header_bytes: u64) -> bool {
        let Some(native) = &self.native_head else { return true; };
        let mut raw = format!("HTTP/1.1 {status}\0").into_bytes();
        for &(name, value) in fields {
            raw.extend_from_slice(name);
            raw.push(b':');
            raw.extend_from_slice(value);
            raw.push(0);
        }
        raw.push(0);
        let Some(headers) = HttpResponseHeaders::from_mojo(&raw) else { return false; };
        let head = NativeDocumentHead { headers, mime_type: mime_type.to_owned(), header_bytes, session: self.native_session.borrow().clone() };
        native.send(head).await.is_ok()
    }

    fn loads_navigations(&self) -> bool {
        self.navigation.is_some() || self.transport_body.as_ref().is_some_and(|body|
            matches!(body.transfer, Some(DocumentTransfer::Navigation | DocumentTransfer::AuthenticatingNavigation)))
    }

    pub(crate) fn stored_type(&self, status: i32, fields: &[(&[u8], &[u8])], body: &[u8]) -> String {
        let url = self.state.borrow().request.as_ref().map_or_else(String::new, |request| request.url.clone());
        self.type_plan(&url, status, fields).of_body(body)
    }

    pub(crate) fn type_plan(&self, target: &str, status: i32, fields: &[(&[u8], &[u8])]) -> TypePlan {
        if !self.loads_navigations() { return TypePlan::Declared(declared_type(fields)); }
        let restarts = self.needs_authentication_head() || self.transport_body.as_ref()
            .is_some_and(|body| matches!(body.transfer, Some(DocumentTransfer::AuthenticatingNavigation)));
        if restarts && status == 401 && fields.iter().any(|(name, _)| name.eq_ignore_ascii_case(b"www-authenticate")) {
            return TypePlan::without_body(fields);
        }
        TypePlan::navigation(target, status, fields)
    }

    pub(crate) async fn http1_head_decision(&self, headers: &HttpResponseHeaders, mime_type: &str,
        alpn: Option<tls_client::NextProto>) -> HeadAction {
        if let Some(native) = &self.native_head {
            let head = NativeDocumentHead { headers: headers.clone(), mime_type: mime_type.to_owned(), header_bytes: encoded_data_length(headers, 0) as u64,
                session: self.native_session.borrow().clone() };
            if native.send(head).await.is_err() { return HeadAction::Reject; }
        }
        let (protocol, status_text) = crate::resource_fetch::http1_response_identity(headers, alpn);
        self.response_head_decision(headers.response_code(), mime_type, &protocol,
            &status_text, &headers.header_lines()).await
    }

    pub(crate) async fn response_head_decision(&self, status: i32, mime: &str, protocol: &str, reason: &str,
        fields: &[(&[u8], &[u8])]) -> HeadAction {
        let auth = self.authenticate_response(Default::default(), status, fields).await;
        if matches!(auth, HeadAction::Finish) { return auth; }
        if self.response_received_head(status, mime, protocol, false, reason, fields) { std::future::pending::<()>().await; }
        self.yield_to_navigation().await;
        if self.authentication_refused() { return HeadAction::Finish; }
        if self.finish_at_download_recovery_head() { return HeadAction::Finish; }
        let download_action = self.download_head_action(status, mime, fields);
        if !matches!(download_action, HeadAction::Read) { return download_action; }
        let action = self.await_transport_head_decision().await;
        let native_redirect = self.native_target.as_ref().filter(|_| http1::redirect::is_redirect_status(status)).and_then(|target| {
            let location = fields.iter().find(|(name, value)| name.eq_ignore_ascii_case(b"location") && !value.is_empty())?.1;
            http1::redirect::resolve(target, location).ok()
        }).is_some_and(|target| crate::canonical_http_target(&target) || crate::https::canonical_https_target(&target));
        if native_redirect && matches!(action, HeadAction::Read) { HeadAction::Finish } else { action }
    }

    pub(crate) fn navigation_request_will_be_sent(&self, method: &str, url: &str, headers: &[(&[u8], &[u8])], body: Option<&[u8]>) {
        let (url, fragment) = url.split_at(url.find('#').unwrap_or(url.len()));
        self.request_started(method, url, "Document");
        if let Some(navigation) = &self.navigation {
            let fragment = if fragment.is_empty() { String::new() } else { format!(",\"urlFragment\":{}", string(fragment)) };
            let post_data = body.map_or_else(String::new, |body| {
                let text = std::str::from_utf8(body).ok().map(|text| format!(",\"postData\":{}", string(text))).unwrap_or_default();
                format!(",\"hasPostData\":true{text}")
            });
            let timestamp = timestamp();
            let wall_time = SystemTime::now().duration_since(UNIX_EPOCH).expect("the system clock follows the Unix epoch").as_secs_f64();
            let redirect = self.redirect_response.borrow().as_ref().map(|response| format!(",\"redirectHasExtraInfo\":false,\"redirectResponse\":{response}")).unwrap_or_default();
            (navigation.publish)(&format!(
                "{{\"method\":\"Network.requestWillBeSent\",\"params\":{{\"requestId\":{},\"loaderId\":{},\"frameId\":{},\"documentURL\":{},\"request\":{{\"url\":{}{fragment},\"method\":{},\"headers\":{}{post_data}}},\"timestamp\":{timestamp},\"wallTime\":{wall_time},\"initiator\":{{\"type\":\"other\"}},\"type\":\"Document\"{redirect}}}}}",
                string(&navigation.loader_id), string(&navigation.loader_id), string(&navigation.frame_id), string(url), string(url), string(method), header_object(headers, |name| name.eq_ignore_ascii_case(b"cookie"))
            ));
        }
    }

    fn request_started(&self, method: &str, url: &str, resource_type: &'static str) {
        if !self.enabled {
            return;
        }
        let mut state = self.state.borrow_mut();
        assert!(state.request.is_none() && !state.terminal, "one CDP request per recorder");
        let line = format!(
            "{{\"kind\":\"Network.requestWillBeSent\",\"method\":{},\"url\":{},\"type\":\"{resource_type}\"}}",
            string(method),
            string(url)
        );
        state.events.push(line);
        state.request = Some(Request { method: method.to_owned(), url: url.to_owned(), resource_type });
    }

    pub fn response_received(&self, status: i32, mime_type: &str, protocol: &str, from_disk_cache: bool) {
        if !self.enabled {
            return;
        }
        let extra = format!(
            ",\"status\":{status},\"mimeType\":{},\"protocol\":{},\"fromDiskCache\":{from_disk_cache}",
            string(mime_type),
            string(protocol)
        );
        let mut state = self.state.borrow_mut();
        let line = render(&state, "Network.responseReceived", &extra);
        state.events.push(line);
    }

    pub(crate) fn response_received_head(&self, status: i32, mime_type: &str, protocol: &str, from_disk_cache: bool, status_text: &str, headers: &[(&[u8], &[u8])]) -> bool {
        if self.navigation.is_none() && let Some(download) = &self.download {
            download.recovery_head(status, protocol, headers);
            return false;
        }
        if let Some(navigation) = &self.navigation && status == 304
            && let Validation::Waiting(document) = navigation.validation.take() {
            let response = document.revalidate(headers, self);
            navigation.validation.replace(Validation::Received(response));
            return false;
        }
        self.publish_response_head(status, mime_type, protocol, from_disk_cache, status_text, headers)
    }

    pub(crate) fn publish_response_head(&self, status: i32, mime_type: &str, protocol: &str, from_disk_cache: bool, status_text: &str, headers: &[(&[u8], &[u8])]) -> bool {
        if status != 206 { self.cache_tail_limit.set(None); }
        if self.record_response_identity || (status == 206 && !from_disk_cache && self.navigation.is_some()) {
            self.response_identity.replace(Some(ResponseIdentity { protocol: protocol.to_owned(), status_text: status_text.to_owned(),
                chain: self.verified_chain.borrow().clone(), ct: self.certificate_transparency.get(), tls: self.tls_parameters.get() }));
        }
        let is_download = crate::download::is_download(status, headers, mime_type);
        let starts_download = is_download && (200..300).contains(&status) && !matches!(status, 204 | 205);
        let live_document = matches!(status, 200 | 206) && !starts_download && !from_disk_cache
            && !headers.iter().any(|(name, _)| name.eq_ignore_ascii_case(b"content-encoding"));
        self.live_document.set(live_document);
        if let Some(sender) = &self.transport_head {
            let delivery = self.transport_body.as_ref().map_or(BodyDelivery::Buffered, |body| {
                let delivery = match body.transfer {
                    Some(DocumentTransfer::Navigation | DocumentTransfer::AuthenticatingNavigation) if starts_download => BodyDelivery::Download,
                    Some(DocumentTransfer::Navigation | DocumentTransfer::AuthenticatingNavigation) if live_document => BodyDelivery::Document,
                    Some(DocumentTransfer::DownloadRecovery) if matches!(status, 200 | 206) => BodyDelivery::Download,
                    None => BodyDelivery::Resource,
                    _ => BodyDelivery::Buffered,
                };
                body.delivery.set(delivery);
                delivery
            });
            let head = NetworkHead { status, status_text: status_text.into(), protocol: protocol.into(),
                mime_type: mime_type.into(), headers: headers.iter().map(|(name, value)| (name.to_vec(), value.to_vec())).collect(),
                verified_chain: self.verified_chain.borrow().clone(),
                tls: self.tls_parameters.get().map(|(version, suite)| crate::network_role::TlsParameters { version, suite }) };
            let _ = sender.try_send(TransportHead { head, delivery, empty_body: self.empty_body.get(), auth_preferences: None,
                certificate_transparency: self.certificate_transparency.get().map(ReportedCt) });
        }
        let location = if self.navigation.is_some() && http1::redirect::is_redirect_status(status) {
            headers.iter().find(|(name, value)| name.eq_ignore_ascii_case(b"location") && !value.is_empty()).map(|(_, value)| value.to_vec())
        } else { None };
        let mut redirect = None;
        if let Some(navigation) = &self.navigation {
            let state = self.state.borrow();
            let request = state.request.as_ref().expect("a response follows its request");
            let timestamp = timestamp();
            let mut security_fields = Vec::new();
            if let Some((version, suite)) = self.tls_parameters.get() {
                if let Some((protocol, cipher, exchange)) = tls_security_names(version, suite) {
                    security_fields.push(format!("\"protocol\":{},\"cipher\":{},\"keyExchange\":{}", string(protocol), string(cipher), string(exchange)));
                }
            }
            if let Some(ct) = self.certificate_transparency.get() {
                let value = match ct {
                    tls_client::CtCompliance::Complies => "compliant",
                    tls_client::CtCompliance::NotEnoughScts | tls_client::CtCompliance::NotDiverseScts => "not-compliant",
                    tls_client::CtCompliance::BuildNotTimely | tls_client::CtCompliance::DetailsNotAvailable => "unknown",
                };
                security_fields.push(format!("\"certificateTransparencyCompliance\":{}", string(value)));
            }
            let security = if security_fields.is_empty() { String::new() } else { format!(",\"securityDetails\":{{{}}}", security_fields.join(",")) };
            let security_state = if self.tls_parameters.get().is_some() && self.verified_chain.borrow().as_ref().is_some_and(|chain| !chain.is_empty()) {
                ",\"securityState\":\"secure\""
            } else { "" };
            let transfer = if from_disk_cache { ",\"encodedDataLength\":0" } else { "" };
            if status == 200 && !from_disk_cache {
                let info = crate::document_cache::ResponseInfo {
                    protocol: protocol.to_owned(), status_text: status_text.to_owned(), mime_type: mime_type.to_owned(),
                    chain: self.verified_chain.borrow().clone(),
                    ct: self.certificate_transparency.get(), tls: self.tls_parameters.get(),
                };
                navigation.flight.response(info, headers);
            } else {
                navigation.flight.unavailable();
            }
            let response = format!("{{\"url\":{},\"status\":{status},\"statusText\":{},\"headers\":{},\"mimeType\":{},\"protocol\":{},\"fromDiskCache\":{from_disk_cache}{transfer}{security_state}{security}}}", string(&request.url), string(status_text), header_object(headers, http1::response_headers::is_cookie_response_header), string(mime_type), string(protocol));
            if let Some(location) = location { redirect = Some((location, response)); }
            else if status != 304 { (navigation.publish)(&format!("{{\"method\":\"Network.responseReceived\",\"params\":{{\"requestId\":{},\"loaderId\":{},\"frameId\":{},\"timestamp\":{timestamp},\"type\":\"Document\",\"response\":{response},\"hasExtraInfo\":false}}}}", string(&navigation.loader_id), string(&navigation.loader_id), string(&navigation.frame_id))); }
        }
        if redirect.is_none() { self.response_received(status, mime_type, protocol, from_disk_cache); }
        let following = redirect.is_some();
        if let Some(head) = &self.response_head {
            let set_cookies = headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case(b"set-cookie")).map(|(_, value)| value.to_vec()).collect();
            let referrer_policy = if following {
                headers.iter().rev().filter(|(name, _)| name.eq_ignore_ascii_case(b"referrer-policy"))
                    .find_map(|(_, value)| fetch::referrer::from_header(value))
            } else { None };
            // Chromium decides that a response is a download whatever its status, then fails the
            // navigation when the status is not a success.
            let failed_download = self.navigation.is_some() && !following && status != 304
                && !(200..300).contains(&status) && crate::download::is_download(200, headers, mime_type);
            // A declared length of zero is known even where the body is deliberately left unread.
            let declared_empty = headers.iter().any(|(name, value)| name.eq_ignore_ascii_case(b"content-length") && value.trim_ascii() == b"0")
                && !headers.iter().any(|(name, _)| name.eq_ignore_ascii_case(b"transfer-encoding"));
            let empty_error = self.navigation.is_some() && !following && (400..600).contains(&status)
                && (self.empty_body.get() || declared_empty);
            let response = ResponseHead { status, is_download: is_download || failed_download, failed_download, empty_error, set_cookies, redirect, referrer_policy,
                verified_chain: self.verified_chain.borrow().clone(), refused_authentication: self.authentication_refused() };
            if !following && self.navigation.is_some() && let Some(error) = response.navigation_error() {
                self.publish_loading_failed(&LoadingFailure { error_text: error_text(error), canceled: error == ERR_ABORTED, blocked_reason: None });
            }
            if starts_download && let Some(download) = &self.download {
                let state = self.state.borrow();
                download.begin(&state.request.as_ref().expect("a download has a request").url, protocol, mime_type, headers);
                if download.consumes_response() && let Some(navigation) = &self.navigation { navigation.flight.divert(); }
            }
            head.try_send(response).expect("the response head has a waiting receiver");
        }
        following
    }

    pub(crate) fn receive_downloads(&mut self, download: std::rc::Rc<crate::download::DownloadStream>) {
        self.download = Some(download);
    }

    pub(crate) fn download_head_action(&self, status: i32, mime: &str, fields: &[(&[u8], &[u8])]) -> HeadAction {
        if self.navigation.is_some() && !(200..300).contains(&status) && status != 304
            && !http1::redirect::is_redirect_status(status) && crate::download::is_download(200, fields, mime) {
            HeadAction::Finish
        } else if self.download.as_ref().is_some_and(|download| download.refused()) {
            HeadAction::ReadAvailable
        } else {
            HeadAction::Read
        }
    }

    pub(crate) fn take_refused_prefix(&self) -> Option<Vec<u8>> {
        if !self.download.as_ref().is_some_and(|download| download.refused()) { return None; }
        self.navigation.as_ref()?.flight.take_prefix()
    }

    pub(crate) fn refuses_download(&self, mime: &str, fields: &[(&[u8], &[u8])]) -> bool {
        self.download.as_ref().is_some_and(|download| download.policy_refuses())
            && crate::download::is_download(200, fields, mime)
    }

    pub(crate) fn transports_cache_repair(&self) -> bool {
        self.transport_body.as_ref().is_some_and(|body| matches!(body.transfer, Some(DocumentTransfer::CacheRepair { .. })))
    }

    pub(crate) fn finish_at_download_recovery_head(&self) -> bool {
        self.download.as_ref().is_some_and(|download| download.finish_at_recovery_head())
    }

    pub(crate) async fn receive_chunk(&self, chunk: &[u8], body: &mut Vec<u8>) -> Result<(), http1::client::SendError> {
        self.transport_payload.set(self.transport_payload.get().checked_add(chunk.len() as u64).expect("the transport payload length fits u64"));
        if let Some(stream) = &self.resource_stream {
            for bytes in chunk.chunks(crate::network_role::BODY_FRAME) {
                stream.send(bytes.to_vec()).await.map_err(|_| http1::client::SendError::Net(http1::net_error::NetError::ConnectionAborted))?;
            }
        } else if let Some(transport) = &self.transport_body && transport.delivery.get() != BodyDelivery::Buffered {
            if chunk.is_empty() { return Ok(()); }
            let delivery = transport.delivery.get();
            if delivery == BodyDelivery::Document {
                let transferred = transport.transferred.get();
                if chunk.len() > MAX_DOCUMENT_BYTES - transferred {
                    self.loading_failed(&error_text(ERR_FAILED), false);
                    return Err(http1::client::SendError::Net(http1::net_error::NetError::Failed));
                }
                transport.transferred.set(transferred + chunk.len());
            }
            let (sent, ack) = smol::channel::bounded(1);
            transport.outgoing.send(OutgoingChunk { bytes: chunk.to_vec(), delivery, sent }).await
                .map_err(|_| http1::client::SendError::Net(http1::net_error::NetError::ConnectionAborted))?;
            ack.recv().await.map_err(|_| http1::client::SendError::Net(http1::net_error::NetError::ConnectionAborted))?;
        } else if let Some(download) = &self.download && download.consumes_response() {
            self.collect_download(download, chunk).map_err(http1::client::SendError::Net)?;
            download.append(chunk).await;
        } else {
            if let Some(limit) = self.cache_tail_limit.get() && chunk.len() > limit.saturating_sub(body.len()) {
                return Err(http1::client::SendError::Net(http1::net_error::NetError::ContentLengthMismatch));
            }
            body.extend_from_slice(chunk);
            if self.live_document.get() && let Some(capture) = &self.document_capture {
                capture.receive_chunk(chunk, timestamp());
            }
        }
        Ok(())
    }

    pub(crate) async fn receive_download_chunk(&self, chunk: &[u8]) -> std::io::Result<()> {
        let download = self.download.as_ref().filter(|download| download.consumes_response())
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "download body followed a document response"))?;
        self.collect_download(download, chunk).map_err(|error| std::io::Error::new(std::io::ErrorKind::ConnectionAborted, error))?;
        download.append(chunk).await;
        Ok(())
    }

    fn collect_download(&self, download: &crate::download::DownloadStream, chunk: &[u8]) -> Result<(), http1::net_error::NetError> {
        if let Some(navigation) = &self.navigation && !navigation.flight.collect(chunk) && download.refused() {
            return Err(http1::net_error::NetError::ConnectionAborted);
        }
        Ok(())
    }

    pub(crate) fn consumes_download(&self) -> bool {
        self.download.as_ref().is_some_and(|download| download.consumes_response())
    }

    pub(crate) fn replay_download(&self, wire: Vec<u8>) { self.cached_download.replace(Some(wire)); }

    pub(crate) async fn finish_download(&self) {
        let Some(download) = &self.download else { return; };
        if let Some(wire) = self.cached_download.take() { download.append(&wire).await; }
        if let Some(navigation) = &self.navigation { navigation.flight.decode_diverted().await; }
        download.finish().await;
    }

    pub(crate) fn capture_document(&mut self, capture: DocumentCapture) {
        self.document_capture = Some(capture);
    }

    pub(crate) fn document_capture(&self) -> Option<DocumentCapture> { self.document_capture.clone() }

    pub(crate) fn body_finished(&self, encoded_length: usize, fields: &[(&[u8], &[u8])], body: &[u8]) {
        self.transport_length.set(Some(encoded_length));
        if let Some(capture) = &self.document_capture && self.navigation.as_ref().is_some_and(|navigation| !navigation.terminal.get()) {
            let navigation = self.navigation.as_ref().expect("an observed document has navigation state");
            match &*navigation.validation.borrow() {
                Validation::Received(Validated { response, .. }) => {
                    let content_type = response.headers.iter().find(|(name, _)| name.eq_ignore_ascii_case(b"content-type"))
                        .map_or(&[][..], |(_, value)| value.as_slice());
                    capture.finish(content_type, &response.body);
                }
                _ => {
                    let content_type = fields.iter().find(|(name, _)| name.eq_ignore_ascii_case(b"content-type"))
                        .map_or(&[][..], |(_, value)| *value);
                    capture.finish(content_type, body);
                }
            }
        }
        self.loading_finished(encoded_length);
    }

    pub(crate) fn defer_cache_publication(&self) -> CachePublication<'_> {
        if let Some(nav) = &self.navigation { nav.cache_completion.set(CacheCompletion::Waiting); }
        CachePublication(self)
    }

    pub fn loading_finished(&self, encoded_data_length: usize) {
        if self.navigation.as_ref().is_some_and(|nav| nav.detached.get()) { return; }
        self.terminal("Network.loadingFinished", &format!(",\"encodedDataLength\":{encoded_data_length}"));
        if let Some(nav) = &self.navigation && matches!(nav.cache_completion.get(), CacheCompletion::Waiting | CacheCompletion::Finished(_)) {
            nav.cache_completion.set(CacheCompletion::Finished(encoded_data_length));
            return;
        }
        self.publish_terminal("Network.loadingFinished", &format!(",\"encodedDataLength\":{encoded_data_length}"));
    }

    pub fn loading_failed(&self, error_text: &str, canceled: bool) {
        self.publish_failure(LoadingFailure { error_text: error_text.into(), canceled, blocked_reason: None });
    }

    fn publish_failure(&self, failure: LoadingFailure) {
        if self.navigation.as_ref().is_some_and(|nav| nav.detached.get()) { return; }
        self.terminal("Network.loadingFailed", &format!(",\"errorText\":{},\"canceled\":{}", string(&failure.error_text), failure.canceled));
        if let Some(navigation) = &self.navigation && navigation.failure_deferred.get() {
            navigation.deferred_failure.replace(Some(failure));
            return;
        }
        self.publish_loading_failed(&failure);
    }

    fn publish_loading_failed(&self, failure: &LoadingFailure) {
        let LoadingFailure { error_text, canceled, blocked_reason } = failure;
        let blocked_reason = blocked_reason.map_or_else(String::new, |reason| format!(",\"blockedReason\":{}", string(reason)));
        self.publish_terminal("Network.loadingFailed", &format!(",\"type\":\"Document\",\"errorText\":{},\"canceled\":{canceled}{blocked_reason}", string(error_text)));
    }

    pub(crate) fn cancel_if_pending(&self) {
        if !self.enabled || self.redirect_followed.get() {
            return;
        }
        let mut state = self.state.borrow_mut();
        if state.request.is_some() && !state.terminal {
            let extra = format!(",\"errorText\":{},\"canceled\":true", string(&error_text(ERR_ABORTED)));
            let line = render(&state, "Network.loadingFailed", &extra);
            state.terminal = true;
            state.events.push(line);
            drop(state);
            self.publish_loading_failed(&LoadingFailure { error_text: error_text(ERR_ABORTED), canceled: true, blocked_reason: None });
        }
    }

    fn publish_terminal(&self, method: &str, extra: &str) {
        if let Some(navigation) = &self.navigation {
            if navigation.terminal.replace(true) { return; }
            if method == "Network.loadingFailed" && let Some(capture) = &self.document_capture { capture.fail(); }
            let timestamp = timestamp();
            (navigation.publish)(&format!("{{\"method\":{},\"params\":{{\"requestId\":{},\"timestamp\":{timestamp}{extra}}}}}", string(method), string(&navigation.loader_id)));
        }
    }

    fn terminal(&self, kind: &str, extra: &str) {
        if !self.enabled {
            return;
        }
        let mut state = self.state.borrow_mut();
        let line = render(&state, kind, extra);
        state.terminal = true;
        state.events.push(line);
    }
}

fn header_object(headers: &[(&[u8], &[u8])], excluded: impl Fn(&[u8]) -> bool) -> String {
    let mut fields: Vec<(String, String)> = Vec::new();
    for (name, value) in headers {
        if excluded(name) { continue; }
        let name = String::from_utf8_lossy(name).into_owned();
        let value = String::from_utf8_lossy(value);
        if let Some((_, existing)) = fields.iter_mut().find(|(existing, _)| existing.eq_ignore_ascii_case(&name)) {
            existing.push('\n');
            existing.push_str(&value);
        } else {
            fields.push((name, value.into_owned()));
        }
    }
    let fields: Vec<String> = fields.iter().map(|(name, value)| format!("{}:{}", string(name), string(value))).collect();
    format!("{{{}}}", fields.join(","))
}

fn render(state: &State, kind: &str, extra: &str) -> String {
    let request = state.request.as_ref().expect("a CDP event follows requestWillBeSent");
    assert!(!state.terminal, "a CDP request has one terminal event");
    format!("{{\"kind\":\"{kind}\",\"method\":{},\"url\":{},\"type\":\"{}\"{extra}}}", string(&request.method), string(&request.url), request.resource_type)
}

pub(crate) fn string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for character in value.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other if (other as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", other as u32);
            }
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// Chromium loads its error page under the refused request's identifier and reports that load too, so
/// a client may wait for this event after the failure.
pub(crate) fn error_page_finished(publisher: &devtools_endpoint::endpoint::EventPublisher, frame: &str, loader: &str) {
    let target = devtools_endpoint::handler::Session::Page(frame.to_owned());
    publisher.publish(&target, &format!("{{\"method\":\"Network.loadingFinished\",\"params\":{{\"requestId\":{},\"timestamp\":{},\"encodedDataLength\":0}}}}", string(loader), timestamp()));
}

pub(crate) fn navigation_stopped(publisher: &devtools_endpoint::endpoint::EventPublisher, frame: &str) {
    let target = devtools_endpoint::handler::Session::Page(frame.to_owned());
    publisher.publish_page(&target, &format!("{{\"method\":\"Page.frameStoppedLoading\",\"params\":{{\"frameId\":{}}}}}", string(frame)));
}

pub(crate) fn navigation_started(publisher: &devtools_endpoint::endpoint::EventPublisher, frame: &str, url: &str, loader: &str) {
    let target = devtools_endpoint::handler::Session::Page(frame.to_owned());
    let frame = string(frame);
    publisher.publish_page(&target, &format!("{{\"method\":\"Page.frameStartedNavigating\",\"params\":{{\"frameId\":{frame},\"url\":{},\"loaderId\":{},\"navigationType\":\"differentDocument\"}}}}", string(url), string(loader)));
    publisher.publish_page(&target, &format!("{{\"method\":\"Page.frameStartedLoading\",\"params\":{{\"frameId\":{frame}}}}}"));
}

/// The bytes Chromium counts for an HTTP/1 response: its header block on the wire plus the body it read.
pub fn encoded_data_length(headers: &HttpResponseHeaders, body: usize) -> usize {
    let head = headers.status_line().len()
        + headers.header_lines().iter().map(|(name, value)| name.len() + 2 + value.len() + 2).sum::<usize>()
        + 4;
    head + body
}

/// Chromium's CDP `errorText` spelling for a net error code; unknown codes use `net::ERR_FAILED`, as `net::ErrorToShortString` does.
pub fn error_text(code: i32) -> String {
    format!("net::{}", error_name(code))
}

fn error_name(code: i32) -> &'static str {
    if let Some(error) = http1::net_error::NetError::from_code(i64::from(code)) {
        return error.name();
    }
    match code {
        ERR_ABORTED => "ERR_ABORTED",
        ERR_BLOCKED_BY_CLIENT => "ERR_BLOCKED_BY_CLIENT",
        -7 => "ERR_TIMED_OUT",
        -10 => "ERR_ACCESS_DENIED",
        -15 => "ERR_SOCKET_NOT_CONNECTED",
        -102 => "ERR_CONNECTION_REFUSED",
        -104 => "ERR_CONNECTION_FAILED",
        -105 => "ERR_NAME_NOT_RESOLVED",
        -106 => "ERR_INTERNET_DISCONNECTED",
        -107 => "ERR_SSL_PROTOCOL_ERROR",
        -109 => "ERR_ADDRESS_UNREACHABLE",
        -113 => "ERR_SSL_VERSION_OR_CIPHER_MISMATCH",
        -117 => "ERR_BAD_SSL_CLIENT_AUTH_CERT",
        -120 => "ERR_SOCKS_CONNECTION_FAILED",
        ERR_ALPN_NEGOTIATION_FAILED => "ERR_ALPN_NEGOTIATION_FAILED",
        -125 => "ERR_SSL_DECOMPRESSION_FAILURE_ALERT",
        -126 => "ERR_SSL_BAD_RECORD_MAC_ALERT",
        -130 => "ERR_PROXY_CONNECTION_FAILED",
        -27 => "ERR_BLOCKED_BY_RESPONSE",
        -338 => "ERR_INVALID_AUTH_CREDENTIALS",
        ERR_INVALID_RESPONSE => "ERR_INVALID_RESPONSE",
        ERR_HTTP_RESPONSE_CODE_FAILURE => "ERR_HTTP_RESPONSE_CODE_FAILURE",
        -153 => "ERR_SSL_DECRYPT_ERROR_ALERT",
        -159 => "ERR_SSL_UNRECOGNIZED_NAME_ALERT",
        -167 => "ERR_SSL_SERVER_CERT_BAD_FORMAT",
        -180 => "ERR_TLS13_DOWNGRADE_DETECTED",
        -200 => "ERR_CERT_COMMON_NAME_INVALID",
        -201 => "ERR_CERT_DATE_INVALID",
        -202 => "ERR_CERT_AUTHORITY_INVALID",
        -204 => "ERR_CERT_NO_REVOCATION_MECHANISM",
        -205 => "ERR_CERT_UNABLE_TO_CHECK_REVOCATION",
        -206 => "ERR_CERT_REVOKED",
        -207 => "ERR_CERT_INVALID",
        -208 => "ERR_CERT_WEAK_SIGNATURE_ALGORITHM",
        -210 => "ERR_CERT_NON_UNIQUE_NAME",
        -211 => "ERR_CERT_WEAK_KEY",
        -212 => "ERR_CERT_NAME_CONSTRAINT_VIOLATION",
        -213 => "ERR_CERT_VALIDITY_TOO_LONG",
        -217 => "ERR_CERT_KNOWN_INTERCEPTION_BLOCKED",
        -303 => "ERR_INVALID_REDIRECT",
        -310 => "ERR_TOO_MANY_REDIRECTS",
        -311 => "ERR_UNSAFE_REDIRECT",
        ERR_HTTP2_PROTOCOL_ERROR => "ERR_HTTP2_PROTOCOL_ERROR",
        ERR_HTTP2_SERVER_REFUSED_STREAM => "ERR_HTTP2_SERVER_REFUSED_STREAM",
        ERR_HTTP_1_1_REQUIRED => "ERR_HTTP_1_1_REQUIRED",
        _ => "ERR_FAILED",
    }
}

#[cfg(test)]
mod tests {
    use super::error_text;

    #[test]
    fn bounded_refused_body_rejects_the_first_chunk_past_the_cache_limit() {
        use super::{Cdp, MAX_ENTRY_BYTES};
        use crate::download::{Delivery, DownloadContext, DownloadStream, files::Destination};
        use http1::{client::SendError, net_error::NetError};
        use std::{cell::Cell, rc::Rc, sync::Arc};

        let endpoint = crate::test_support::endpoint();
        let (lifetime, _closed) = smol::channel::bounded(1);
        let context = DownloadContext::new(Destination::Local(Default::default()), endpoint.event_publisher(), None, None, lifetime);
        let available = [7; crate::network_role::BODY_FRAME];
        for process in [false, true] {
            let (head, _received) = smol::channel::bounded(1);
            let mut cdp = Cdp::with_navigation(head, "frame".into(), "loader".into(), |_| {});
            cdp.receive_downloads(Rc::new(DownloadStream::new(&context, "frame".into(),
                Rc::new(Cell::new(Delivery::RefusedByDefault)), Arc::default(), String::new())));
            cdp.cache_flight().divert();
            smol::block_on(async {
                let mut body = Vec::new();
                for chunk in vec![7; MAX_ENTRY_BYTES].chunks(available.len()) {
                    if process {
                        cdp.receive_download_chunk(chunk).await.unwrap();
                    } else {
                        cdp.receive_chunk(chunk, &mut body).await.unwrap();
                    }
                }
                if process {
                    let error = cdp.receive_download_chunk(&available).await.unwrap_err();
                    assert_eq!(error.get_ref().unwrap().downcast_ref::<NetError>(), Some(&NetError::ConnectionAborted));
                } else {
                    assert!(matches!(cdp.receive_chunk(&available, &mut body).await,
                        Err(SendError::Net(NetError::ConnectionAborted))));
                }
                assert!(body.is_empty());
                assert!(cdp.take_refused_prefix().is_none());
            });
        }
    }

    #[test]
    fn aborted_document_keeps_the_transport_recorder_and_suppresses_later_live_terminals() {
        use std::cell::RefCell;
        use std::rc::Rc;
        for body_failed in [false, true] {
            let events = Rc::new(RefCell::new(Vec::<String>::new()));
            let sink = Rc::clone(&events);
            let (head, _received) = smol::channel::bounded(1);
            let cdp = super::Cdp::with_navigation(head, "frame".into(), "loader".into(), move |event| sink.borrow_mut().push(event.to_owned()));
            cdp.navigation_request_will_be_sent("GET", "https://example.test/", &[], None);
            cdp.response_received_head(200, "application/octet-stream", "h2", false, "", &[(b"content-disposition", b"attachment")]);
            if body_failed {
                cdp.loading_failed("net::ERR_CONNECTION_RESET", false);
            } else {
                cdp.loading_finished(42);
            }
            let live = events.borrow();
            assert_eq!(live.len(), 3);
            assert!(live[1].contains("Network.responseReceived"));
            assert!(live[2].contains("Network.loadingFailed") && live[2].contains("\"errorText\":\"net::ERR_ABORTED\"")
                && live[2].contains("\"canceled\":true"));
            let normalized = cdp.render();
            assert!(normalized.last().expect("the transport terminates").contains(if body_failed { "net::ERR_CONNECTION_RESET" } else { "Network.loadingFinished" }));
        }
    }

    #[test]
    fn cache_writer_releases_the_live_terminal_after_finishing() {
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = events.clone();
        let (head, _received) = smol::channel::bounded(1);
        let cdp = super::Cdp::with_navigation(head, "frame".into(), "loader".into(), move |event| sink.borrow_mut().push(event.to_owned()));
        cdp.navigation_request_will_be_sent("GET", "http://cache.test/", &[], None);
        let publication = cdp.defer_cache_publication();
        cdp.body_finished(42, &[], b"body");
        assert_eq!(events.borrow().len(), 1);
        publication.finish();
        let events = events.borrow();
        assert_eq!(events.len(), 2);
        assert!(events[1].contains("Network.loadingFinished") && events[1].contains(r#""encodedDataLength":42"#));
    }

    #[test]
    fn navigation_events_preserve_request_response_and_terminal_fields() {
        use std::cell::RefCell;
        use std::rc::Rc;
        let events = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = Rc::clone(&events);
        let (head, received) = smol::channel::bounded(1);
        let cdp = super::Cdp::with_navigation(head, "frame".into(), "loader".into(), move |event| sink.borrow_mut().push(event.to_owned()));
        cdp.navigation_request_will_be_sent("GET", "https://example.test/a", &[(b"User-Agent".as_slice(), b"test".as_slice())], None);
        cdp.response_received_head(201, "text/plain", "http/1.1", false, "Created", &[(b"Content-Type".as_slice(), b"text/plain".as_slice()), (b"X-Test".as_slice(), b"one".as_slice())]);
        assert_eq!(received.try_recv().unwrap().status, 201);
        cdp.loading_finished(46);
        let events = events.borrow();
        assert_eq!(events.len(), 3);
        assert!(events[0].contains(r#""method":"Network.requestWillBeSent""#));
        assert!(events[0].contains(r#""requestId":"loader","loaderId":"loader","frameId":"frame""#));
        assert!(events[0].contains(r#""url":"https://example.test/a","method":"GET","headers":{"User-Agent":"test"}"#));
        assert!(events[1].contains(r#""method":"Network.responseReceived""#));
        assert!(events[1].contains(r#""status":201,"statusText":"Created""#));
        assert!(events[1].contains(r#""headers":{"Content-Type":"text/plain","X-Test":"one"}"#));
        assert!(events[2].contains(r#""method":"Network.loadingFinished""#));
        assert!(events[2].contains(r#""encodedDataLength":46"#));
        for event in events.iter() {
            assert!(devtools_endpoint::json_parser::to_cbor(event.as_bytes()).is_ok());
            assert!(event.contains(r#""timestamp":"#));
        }
    }

    #[test]
    fn verified_navigation_publishes_the_received_headers_and_failure() {
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::sync::Arc;
        use crate::{NetLog, https_navigate_through_traced};
        use crate::test_support::{Closing, HttpsOrigin, OriginScript, Presented, RelayMode, fixture_tls, spawn_relay};
        for expired in [false, true] {
            let events = Rc::new(RefCell::new(Vec::<String>::new()));
            let sink = Rc::clone(&events);
            let (head, _received) = smol::channel::bounded(1);
            let cdp = super::Cdp::with_navigation(head, "frame".into(), "loader".into(), move |event| sink.borrow_mut().push(event.to_owned()));
            let mut origin = HttpsOrigin::new(OriginScript::Respond {
                response: b"HTTP/1.1 201 Created\r\nContent-Type: text/plain\r\nContent-Length: 5\r\nX-Test: actual\r\nConnection: close\r\n\r\nhello".to_vec(),
                closing: Closing::CloseNotify,
            });
            if expired { origin.presented = Presented::Expired; }
            let mut relay = spawn_relay(RelayMode::Https(origin));
            let fetched = https_navigate_through_traced(relay.address(), Arc::clone(relay.counter()), "https://verified.https.test/", &fixture_tls(), &NetLog::disabled(), &cdp);
            relay.stop_and_join();
            let events = events.borrow();
            assert!(events[0].contains(r#""requestId":"loader","loaderId":"loader","frameId":"frame""#));
            assert!(events[0].contains(r#""User-Agent":"#));
            if expired {
                assert!(fetched.outcome.is_err());
                assert_eq!(events.len(), 2);
                assert!(events[1].contains(r#""method":"Network.loadingFailed""#));
                assert!(events[1].contains(r#""errorText":"net::ERR_CERT_DATE_INVALID","canceled":false"#));
            } else {
                assert_eq!(fetched.outcome.unwrap(), b"hello");
                assert_eq!(events.len(), 3);
                assert!(events[1].contains(r#""status":201,"statusText":"Created""#));
                assert!(events[1].contains(r#""X-Test":"actual""#));
                assert!(events[2].contains(r#""method":"Network.loadingFinished""#));
            }
            for event in events.iter() { assert!(devtools_endpoint::json_parser::to_cbor(event.as_bytes()).is_ok()); }
        }
    }

    #[test]
    fn navigation_reports_form_body_and_verified_h2_headers() {
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::sync::Arc;
        use crate::{FormSource, HttpsPost, NetLog, https_navigate_through_traced, https_post_through_traced};
        use crate::test_support::{Closing, HttpsOrigin, OriginScript, RelayMode, fixture_tls, spawn_relay};
        let encoded = include_str!("../data/cdp/browser-h2-transfer.txt").lines().next().unwrap().split('|').nth(2).unwrap();
        let frames = (0..encoded.len()).step_by(2).map(|index| u8::from_str_radix(&encoded[index..index + 2], 16).unwrap()).collect();
        let mut h2 = HttpsOrigin::new(OriginScript::H2WireResponse(frames));
        h2.alpn = vec![b"h2".to_vec()];
        let form = HttpsOrigin::new(OriginScript::Respond {
            response: b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(), closing: Closing::CloseNotify,
        });
        for (origin, is_form) in [(h2, false), (form, true)] {
            let events = Rc::new(RefCell::new(Vec::<String>::new()));
            let sink = Rc::clone(&events);
            let (head, _received) = smol::channel::bounded(1);
            let cdp = super::Cdp::with_navigation(head, "frame".into(), "loader".into(), move |event| sink.borrow_mut().push(event.to_owned()));
            let mut relay = spawn_relay(RelayMode::Https(origin));
            let fetched = if is_form {
                https_post_through_traced(relay.address(), Arc::clone(relay.counter()), HttpsPost {
                    url: "https://verified.https.test/", body: b"a=1", content_type: "application/x-www-form-urlencoded", source: FormSource::Opaque,
                }, &fixture_tls(), &NetLog::disabled(), &cdp)
            } else {
                https_navigate_through_traced(relay.address(), Arc::clone(relay.counter()), "https://verified.https.test/", &fixture_tls(), &NetLog::disabled(), &cdp)
            };
            relay.stop_and_join();
            assert!(fetched.outcome.is_ok());
            let events = events.borrow();
            assert_eq!(events.len(), 3);
            if is_form {
                assert!(events[0].contains(r#""method":"POST""#));
                assert!(events[0].contains(r#""hasPostData":true,"postData":"a=1""#));
                assert!(events[0].contains(r#""Content-Type":"application/x-www-form-urlencoded""#));
            } else {
                assert!(events[1].contains(r#""status":200,"statusText":"""#));
                assert!(events[1].contains(r#""content-type":"text/html""#));
                assert!(events[1].contains(r#""protocol":"h2""#));
                assert!(events[2].contains(r#""encodedDataLength":111"#));
            }
        }
    }

    #[test]
    fn an_unmapped_net_error_renders_as_err_failed() {
        assert_eq!(error_text(-9999), "net::ERR_FAILED");
    }
}
