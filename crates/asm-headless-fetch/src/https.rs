use std::cell::Cell;
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;

use http1::client::{self, Connected, SendError};
use http1::request_url::RequestUrl;
use http1::response_reader::{ConnectionVerdict, Misdirection};
use runtime::Deadline;
use socks_egress::{ConnectError, Destination, SocksConnector, Tunnel};
use crate::netlog::{H2RequestEnd, NetLog, Param, SourceType};
use crate::cdp::Cdp;
use crate::mime_sniffing::{SniffedBody, TypePlan, declared_type};
use tls_client::{BrowserTls, NextProto, TlsFailure, TlsStream};

use crate::{ConnectionCounter, RetainedConnections, TestLiveness, TrackedRelay, TrackedStream, egress};

#[cfg(any(test, feature = "test-support"))]
pub(crate) mod test_support;

const CHROMIUM_PROTOCOLS: [NextProto; 2] = [NextProto::Http2, NextProto::Http11];
const HTTP1_ONLY: [NextProto; 1] = [NextProto::Http11];
const H2_REFUSED_STREAM: u32 = 7;
const H2_HTTP_1_1_REQUIRED: u32 = 13;
const H2_NO_ERROR: u32 = 0;
const MAX_H2_UNPROCESSED_RETRIES: u8 = 2;

#[derive(Debug)]
pub enum HttpsDialError {
    Connect(ConnectError),
    Tls(TlsFailure),
    Http2(h2_client::Error),
    ProtocolChanged,
}

impl std::fmt::Display for HttpsDialError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HttpsDialError::Connect(error) => write!(f, "the SOCKS5 egress failed: {error}"),
            HttpsDialError::Tls(error) => write!(f, "the TLS handshake failed: {error}"),
            HttpsDialError::Http2(error) => write!(f, "the HTTP/2 session failed: {error}"),
            HttpsDialError::ProtocolChanged => f.write_str("the connection negotiated HTTP/2 while the HTTP/1 path was retrying"),
        }
    }
}

impl std::error::Error for HttpsDialError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            HttpsDialError::Connect(error) => Some(error),
            HttpsDialError::Tls(error) => Some(error),
            HttpsDialError::Http2(error) => Some(error),
            HttpsDialError::ProtocolChanged => None,
        }
    }
}

impl HttpsDialError {
    pub fn net_error(&self) -> Option<i32> {
        match self {
            HttpsDialError::Connect(error) => Some(error.net_error().code()),
            HttpsDialError::Tls(TlsFailure::Transport(error)) => Some(socks_egress::NetError::from_io(error).code()),
            HttpsDialError::Tls(failure) => failure.net_error(),
            HttpsDialError::Http2(error) => h2_net_error(error),
            HttpsDialError::ProtocolChanged => None,
        }
    }
}

/// Why a fetch through the assembly failed.
#[derive(Debug)]
pub enum FetchError {
    /// Nothing supplied or cancelled a server authentication challenge.
    InvalidAuthCredentials,
    /// The shared origin transfer failed with this Chromium network error.
    SharedDocument(i32),
    /// The separate network role's document request failed.
    NetworkRole(crate::network_role::RequestError),
    Http1(SendError<HttpsDialError>),
    Http2(h2_client::Error),
    /// The caller's cancellation deadline fired.
    Cancelled,
    /// The controlled cancellation producer was dropped before firing.
    CancellationSourceClosed,
    /// The request target is not a canonical URL for the requested protocol.
    InvalidTarget,
    /// The profile's request filters blocked the connection before egress.
    BlockedByClient,
    /// The debugger failed the document at its request-stage pause.
    Interception(i32),
    /// A document redirect could not be followed.
    Redirect(RedirectFailure),
    /// The form could not be prepared for either protocol.
    InvalidForm(InvalidForm),
    /// A failure while starting or sending a streaming request.
    StreamedUpload(StreamingUploadFailure),
}

/// Why a document redirect could not be followed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectFailure {
    /// The Location is invalid.
    Invalid,
    /// The destination scheme cannot be navigated through the network.
    Unsafe,
    /// The redirect chain exceeds the document request limit.
    TooMany,
}

impl RedirectFailure {
    pub(crate) fn net_error(self) -> i32 {
        match self { Self::Invalid => -303, Self::Unsafe => -311, Self::TooMany => -310 }
    }
}

/// A form request rejected before opening a tunnel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvalidForm {
    /// The destination needs a canonical HTTPS URL.
    Target,
    /// The source needs a valid URL with the same origin as the destination.
    Source,
    /// The supplied Content-Type is not a valid field value.
    ContentType,
}

impl std::fmt::Display for InvalidForm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Target => f.write_str("a form destination requires a canonical HTTPS URL"),
            Self::Source => f.write_str("the form source must have the same HTTPS origin as the destination"),
            Self::ContentType => f.write_str("the form Content-Type is not a valid header value"),
        }
    }
}

impl std::error::Error for InvalidForm {}

/// A streamed request could not negotiate H2 or deliver its body.
#[derive(Debug)]
pub enum StreamingUploadFailure {
    /// The request target is not a canonical absolute HTTPS URL.
    InvalidTarget,
    /// The caller declared a fixed length for a body delimited by EOF.
    ContentLength,
    /// The tunnel did not negotiate H2.
    Alpn,
    /// A redirect would require replaying the one-shot body.
    Redirect,
    /// Reading the caller's upload source failed.
    Read(io::Error),
    /// The H2 engine could not send the request body.
    Send(h2_client::UploadError),
}

impl std::fmt::Display for StreamingUploadFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidTarget => f.write_str("a streamed request requires a canonical HTTPS URL"),
            Self::ContentLength => f.write_str("the streamed request body length is determined by EOF"),
            Self::Alpn => f.write_str("a streamed request requires H2 ALPN"),
            Self::Redirect => f.write_str("a redirected streaming request cannot replay its body"),
            Self::Read(error) => write!(f, "reading the streamed request body failed: {error}"),
            Self::Send(error) => write!(f, "sending the streamed request body failed: {error}"),
        }
    }
}

impl std::error::Error for StreamingUploadFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidTarget | Self::ContentLength | Self::Alpn | Self::Redirect => None,
            Self::Read(error) => Some(error),
            Self::Send(error) => Some(error),
        }
    }
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FetchError::SharedDocument(code) => write!(f, "shared document failed with {code}"),
            FetchError::NetworkRole(error) => error.fmt(f),
            FetchError::Http1(SendError::Connect(error)) => write!(f, "the HTTP/1 connection failed: {error}"),
            FetchError::Http1(SendError::Net(error)) => write!(f, "the HTTP/1 fetch failed with {error}"),
            FetchError::Http1(SendError::Transport(error)) => write!(f, "the HTTP/1 transport failed: {error}"),
            FetchError::Http2(error) => write!(f, "the HTTP/2 fetch failed: {error}"),
            FetchError::Cancelled => f.write_str("the HTTPS request was cancelled"),
            FetchError::CancellationSourceClosed => f.write_str("the cancellation source closed before firing"),
            FetchError::InvalidTarget => f.write_str("the request requires a canonical URL for its protocol"),
            FetchError::BlockedByClient => f.write_str("the profile blocked the request"),
            FetchError::InvalidAuthCredentials => f.write_str("the server's authentication challenge went unanswered"),
            FetchError::Interception(code) => write!(f, "the debugger failed the request with {}", crate::cdp::error_text(*code)),
            FetchError::Redirect(reason) => write!(f, "document redirect failed with {}", crate::cdp::error_text(reason.net_error())),
            FetchError::InvalidForm(error) => error.fmt(f),
            FetchError::StreamedUpload(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for FetchError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            FetchError::Http1(_) | FetchError::SharedDocument(_) | FetchError::Interception(_) => None,
            FetchError::NetworkRole(error) => Some(error),
            FetchError::Http2(error) => Some(error),
            FetchError::Cancelled | FetchError::CancellationSourceClosed | FetchError::InvalidTarget | FetchError::BlockedByClient | FetchError::Redirect(_) | FetchError::InvalidAuthCredentials => None,
            FetchError::InvalidForm(error) => Some(error),
            FetchError::StreamedUpload(error) => Some(error),
        }
    }
}

impl FetchError {
    /// Returns the Chromium net error for failures with a known mapping.
    pub fn net_error(&self) -> Option<i32> {
        match self {
            FetchError::SharedDocument(code) | FetchError::Interception(code) => Some(*code),
            FetchError::NetworkRole(crate::network_role::RequestError::Network(code)) => Some(*code),
            FetchError::NetworkRole(crate::network_role::RequestError::Cancelled) => Some(crate::cdp::ERR_ABORTED),
            FetchError::NetworkRole(crate::network_role::RequestError::Control(_)) => None,
            FetchError::Http1(SendError::Connect(error)) => error.net_error(),
            FetchError::Http1(SendError::Net(error)) => Some(error.code() as i32),
            FetchError::Http1(SendError::Transport(_)) => None,
            FetchError::Http2(error) => h2_net_error(error),
            FetchError::Cancelled => Some(crate::cdp::ERR_ABORTED),
            FetchError::BlockedByClient => Some(crate::cdp::ERR_BLOCKED_BY_CLIENT),
            FetchError::InvalidAuthCredentials => Some(crate::cdp::ERR_INVALID_AUTH_CREDENTIALS),
            FetchError::Redirect(reason) => Some(reason.net_error()),
            FetchError::CancellationSourceClosed | FetchError::InvalidTarget => None,
            FetchError::InvalidForm(_) => None,
            FetchError::StreamedUpload(StreamingUploadFailure::Alpn) => Some(crate::cdp::ERR_ALPN_NEGOTIATION_FAILED),
            FetchError::StreamedUpload(StreamingUploadFailure::InvalidTarget | StreamingUploadFailure::ContentLength | StreamingUploadFailure::Redirect | StreamingUploadFailure::Read(_)) => None,
            FetchError::StreamedUpload(StreamingUploadFailure::Send(h2_client::UploadError::Stream(error))) => h2_net_error(error),
            FetchError::StreamedUpload(StreamingUploadFailure::Send(h2_client::UploadError::Closed)) => {
                Some(http1::net_error::NetError::ConnectionClosed.code() as i32)
            }
        }
    }
}

fn h2_unprocessed_goaway(error: &h2_client::Error) -> bool {
    error.is_peer_goaway() && error.reason() == Some(H2_NO_ERROR)
}

fn h2_http1_required(error: &h2_client::Error) -> bool {
    error.reason() == Some(H2_HTTP_1_1_REQUIRED)
        && (error.kind() == h2_client::ErrorKind::StreamReset || error.is_peer_goaway())
}

fn h2_net_error(error: &h2_client::Error) -> Option<i32> {
    if h2_http1_required(error) {
        return Some(crate::cdp::ERR_HTTP_1_1_REQUIRED);
    }
    if error.is_peer_goaway() {
        return Some(if h2_unprocessed_goaway(error) {
            crate::cdp::ERR_HTTP2_SERVER_REFUSED_STREAM
        } else {
            crate::cdp::ERR_HTTP2_PROTOCOL_ERROR
        });
    }

    if let Some(transport) = error.transport() {
        return Some(match transport.kind() {
            io::ErrorKind::UnexpectedEof => http1::net_error::NetError::ConnectionClosed.code() as i32,
            _ => socks_egress::NetError::from_io(transport).code(),
        });
    }

    match (error.kind(), error.reason()) {
        (h2_client::ErrorKind::StreamReset, Some(H2_REFUSED_STREAM)) => Some(crate::cdp::ERR_HTTP2_SERVER_REFUSED_STREAM),
        (h2_client::ErrorKind::StreamReset | h2_client::ErrorKind::Protocol | h2_client::ErrorKind::GoAway, Some(_)) => {
            Some(crate::cdp::ERR_HTTP2_PROTOCOL_ERROR)
        }
        _ => None,
    }
}

fn is_peer_reset(kind: io::ErrorKind) -> bool {
    matches!(kind, io::ErrorKind::ConnectionReset | io::ErrorKind::BrokenPipe)
}

fn closed_upload_error(early_ok: bool, peer_reset: bool) -> FetchError {
    if early_ok && peer_reset {
        FetchError::Http1(SendError::Net(http1::net_error::NetError::ConnectionReset))
    } else {
        FetchError::StreamedUpload(StreamingUploadFailure::Send(h2_client::UploadError::Closed))
    }
}

#[cfg(test)]
mod reset_tests {
    #[test]
    fn disconnected_transport_is_not_assumed_to_be_a_peer_reset() {
        assert!(super::is_peer_reset(std::io::ErrorKind::ConnectionReset));
        assert!(super::is_peer_reset(std::io::ErrorKind::BrokenPipe));
        assert!(!super::is_peer_reset(std::io::ErrorKind::NotConnected));
        assert!(!super::is_peer_reset(std::io::ErrorKind::UnexpectedEof));
        assert_eq!(super::closed_upload_error(true, true).net_error(), Some(-101));
        assert_eq!(super::closed_upload_error(true, false).net_error(), Some(-100));
        assert_eq!(super::closed_upload_error(false, true).net_error(), Some(-100));
    }
}

impl From<SendError<HttpsDialError>> for FetchError {
    fn from(error: SendError<HttpsDialError>) -> Self {
        FetchError::Http1(error)
    }
}

impl From<HttpsDialError> for FetchError {
    fn from(error: HttpsDialError) -> Self {
        FetchError::Http1(SendError::Connect(error))
    }
}

type HttpsStream = TlsStream<Tunnel<TrackedStream>>;

enum Dialed<H2 = HttpsStream> {
    Http1(Connected<HttpsStream>),
    Http2(H2),
}

struct SessionSecurity {
    native: Option<Rc<tls_client::SessionInfo>>,
    chain: Option<Vec<Vec<u8>>>,
    ct: Option<tls_client::CtCompliance>,
    version: Option<u16>,
    suite: Option<u16>,
}

impl SessionSecurity {
    fn from_stream(stream: &HttpsStream, cdp: &Cdp) -> Self {
        Self { native: if cdp.observes_native_document() { stream.session_info().map(Rc::new) } else { None },
            chain: stream.verified_chain().map(<[Vec<u8>]>::to_vec), ct: stream.certificate_transparency(),
            version: stream.tls_version(), suite: stream.cipher_suite() }
    }

    fn report(&self, cdp: &Cdp) {
        cdp.native_session.replace(self.native.clone());
        cdp.set_verified_chain(self.chain.as_deref());
        cdp.set_certificate_transparency(self.ct);
        cdp.set_tls_parameters(self.version, self.suite);
    }
}

struct DocumentSession {
    client: h2_client::Client,
    driver: smol::Task<()>,
    closed: smol::channel::Receiver<()>,
    reset: Rc<Cell<bool>>,
    security: SessionSecurity,
}

#[derive(Clone, PartialEq, Eq)]
enum SessionPartition {
    Navigation,
    Resource(crate::resource_fetch::ResourcePoolKey),
}

#[derive(PartialEq, Eq)]
struct SessionKey {
    relay: SocketAddr,
    destination: Destination,
    partition: SessionPartition,
}

struct PooledOrigin {
    tls: BrowserTls,
    http2: std::cell::RefCell<Option<Rc<DocumentSession>>>,
}

impl PooledOrigin {
    fn http2(&self) -> Option<Rc<DocumentSession>> {
        let mut http2 = self.http2.borrow_mut();
        if http2.as_ref().is_some_and(|current| current.driver.is_finished()) { http2.take(); }
        http2.clone()
    }

    fn discard_http2(&self, session: &Rc<DocumentSession>) {
        let mut http2 = self.http2.borrow_mut();
        if http2.as_ref().is_some_and(|current| Rc::ptr_eq(current, session)) { http2.take(); }
    }
}

pub(crate) struct DocumentSessions {
    executor: std::rc::Weak<smol::LocalExecutor<'static>>,
    sessions: std::cell::RefCell<std::collections::VecDeque<(SessionKey, Rc<PooledOrigin>)>>,
}

impl DocumentSessions {
    pub(crate) fn new(executor: &Rc<smol::LocalExecutor<'static>>) -> Self {
        Self { executor: Rc::downgrade(executor), sessions: Default::default() }
    }

    fn origin(&self, key: SessionKey, tls: &BrowserTls) -> Rc<PooledOrigin> {
        let mut sessions = self.sessions.borrow_mut();
        let origin = match sessions.iter().position(|(cached, _)| cached == &key) {
            Some(index) => sessions.remove(index).expect("the origin was found").1,
            None => {
                if sessions.len() == crate::MAX_RETAINED_CONNECTIONS { sessions.pop_front(); }
                Rc::new(PooledOrigin { tls: tls.with_isolated_sessions(), http2: std::cell::RefCell::new(None) })
            }
        };
        sessions.push_back((key, Rc::clone(&origin)));
        origin
    }
}

enum ConnectLogPhase {
    Transport,
    Tls,
    Complete,
}

struct ConnectLogGuard<'a> {
    log: &'a NetLog,
    retained: &'a RetainedConnections,
    phase: ConnectLogPhase,
}

impl Drop for ConnectLogGuard<'_> {
    fn drop(&mut self) {
        match self.phase {
            ConnectLogPhase::Transport => {
                crate::netlog::connect_transport_cancelled(self.log, SourceType::SslConnectJob, self.retained.len() != 0);
                crate::netlog::tls_connect_failed(self.log, Some(crate::cdp::ERR_ABORTED));
            }
            ConnectLogPhase::Tls => crate::netlog::tls_connect_failed(self.log, Some(crate::cdp::ERR_ABORTED)),
            ConnectLogPhase::Complete => {}
        }
    }
}

async fn dial_https(
    egress: &SocksConnector<TrackedRelay>,
    retained: &RetainedConnections,
    relay: SocketAddr,
    tls: &BrowserTls,
    destination: &Destination,
    protocols: &[NextProto],
    negotiated: &Cell<Option<Option<NextProto>>>,
    log: &NetLog,
) -> Result<Dialed, HttpsDialError> {
    crate::netlog::connect_begin(log, relay, SourceType::SslConnectJob);
    let mut connect_log = ConnectLogGuard { log, retained, phase: ConnectLogPhase::Transport };
    let mut attempt = 1;
    let stream = loop {
        let tunnel = match egress.connect(destination).await {
            Ok(tunnel) => {
                crate::netlog::connect_transport_complete(log, SourceType::SslConnectJob);
                connect_log.phase = ConnectLogPhase::Tls;
                tunnel
            }
            Err(error) => {
                crate::netlog::connect_failed(log, SourceType::SslConnectJob, &error);
                connect_log.phase = ConnectLogPhase::Complete;
                return Err(HttpsDialError::Connect(error));
            }
        };
        crate::netlog::tls_handshake_begin(log, attempt);
        match tls.connect(tunnel, destination.host(), protocols).await {
            Ok(stream) => {
                crate::netlog::tls_handshake_complete(log, attempt);
                connect_log.phase = ConnectLogPhase::Complete;
                break stream;
            }
            Err(failure) => {
                let retry = attempt == 1 && retry_tls_handshake(&failure);
                let error = HttpsDialError::Tls(failure);
                let code = error.net_error();
                crate::netlog::tls_handshake_failed(log, attempt, code);
                // The witness retains a duplicate socket handle until the attempt ends.
                retained.release();
                if !retry {
                    crate::netlog::tls_connect_failed(log, code);
                    connect_log.phase = ConnectLogPhase::Complete;
                    return Err(error);
                }
                attempt += 1;
                crate::netlog::connect_attempt(log, relay, SourceType::SslConnectJob);
                connect_log.phase = ConnectLogPhase::Transport;
            }
        }
    };
    let protocol = stream.negotiated_protocol();
    negotiated.set(Some(protocol));
    match protocol {
        Some(NextProto::Http2) => Ok(Dialed::Http2(stream)),
        _ => Ok(Dialed::Http1(Connected { stream, liveness: Arc::new(TestLiveness), verdict: Arc::new(ConnectionVerdict::default()) })),
    }
}

fn retry_tls_handshake(failure: &TlsFailure) -> bool {
    // Chromium's SSLConnectJob still retries these errors once after removing its SHA-1 fallback.
    match failure {
        TlsFailure::Closed => true,
        TlsFailure::Transport(error) => socks_egress::NetError::from_io(error) == socks_egress::NetError::ConnectionReset,
        TlsFailure::Handshake { net_error, .. } => matches!(
            net_error,
            tls_client::NetError::SslProtocolError | tls_client::NetError::SslVersionOrCipherMismatch
        ),
        TlsFailure::Certificate(_) => false,
    }
}

fn h2_request_builder(spec: &str) -> http::request::Builder {
    let url = RequestUrl::parse(spec).expect("a canonical request URL");
    let scheme = if url.is_cryptographic() { "https" } else { "http" };
    let target = format!("{scheme}://{}{}", url.host_and_optional_port(), url.path_for_request());
    http::Request::builder()
        .method("GET")
        .version(http::Version::HTTP_2)
        .uri(target)
}

fn h2_request(spec: &str) -> http::Request<()> {
    h2_request_builder(spec)
        .header("user-agent", "manganese-assembly-witness/1")
        .header("accept", "*/*")
        .body(())
        .expect("a valid HTTP/2 request")
}

fn h2_navigation_builder(info: &http1::request::RequestInfo, prepared: &http1::client::PreparedRequest, url: &str) -> http::request::Builder {
    let mut request = h2_request_builder(url).method(info.method.as_slice());
    if let http1::request::UploadBody::Bytes(body) = &info.upload {
        request = request.header("content-length", body.len());
    }
    if let Some(value) = prepared.header(b"Pragma") { request = request.header("pragma", value); }
    if let Some(value) = prepared.header(b"Cache-Control") { request = request.header("cache-control", value); }
    for (name, value) in &info.caller_headers {
        request = request.header(name.as_slice(), value.as_slice());
    }
    if let Some(referrer) = &info.referrer {
        request = request.header("referer", referrer);
    }
    request = request.header("accept-encoding", prepared.header(b"Accept-Encoding").expect("the request advertises encodings"))
        .header("accept-language", &info.accept_language[..]);
    if let Some(value) = prepared.header(b"Cookie") { request = request.header("cookie", value); }
    request.header("priority", "u=0, i")
}

#[derive(Debug)]
pub struct HttpsFetch {
    pub outcome: Result<Vec<u8>, FetchError>,
    pub negotiated: Option<Option<NextProto>>,
}

/// A received HTTP response, with field values retained as bytes.
#[derive(PartialEq, Eq)]
pub struct NetworkResponse {
    /// The status code received from the peer.
    pub status: i32,
    /// The received field names and values, including repeated fields.
    pub headers: Vec<(Vec<u8>, Vec<u8>)>,
    /// The complete response body.
    pub body: Vec<u8>,
}

impl std::fmt::Debug for NetworkResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetworkResponse").field("status", &self.status)
            .field("header_count", &self.headers.len()).field("body_len", &self.body.len()).finish()
    }
}

impl NetworkResponse {
    pub(crate) fn head_only(status: i32, headers: &[(&[u8], &[u8])]) -> Self {
        Self::with_body(status, headers, Vec::new())
    }

    pub(crate) fn with_body(status: i32, headers: &[(&[u8], &[u8])], body: Vec<u8>) -> Self {
        let headers = headers.iter().map(|(name, value)| (name.to_vec(), value.to_vec())).collect();
        Self { status, headers, body }
    }
}

/// The result and ALPN observation of a cancellable HTTPS request.
#[derive(Debug)]
pub struct HttpsResponseFetch {
    /// The complete response or the reason the request ended.
    pub outcome: Result<NetworkResponse, FetchError>,
    /// ALPN selection if a TLS connection completed.
    pub negotiated: Option<Option<NextProto>>,
}

impl HttpsResponseFetch {
    fn body_only(self) -> HttpsFetch {
        HttpsFetch { outcome: self.outcome.map(|response| response.body), negotiated: self.negotiated }
    }
}

fn body_error(error: SendError) -> FetchError {
    FetchError::Http1(error.map_connect(HttpsDialError::Connect))
}

pub fn https_fetch_through(relay: SocketAddr, counter: Arc<ConnectionCounter>, url: &str, tls: &BrowserTls) -> HttpsFetch {
    https_fetch_through_traced(relay, counter, url, tls, &NetLog::disabled(), &Cdp::disabled())
}

pub fn https_fetch_through_logged(relay: SocketAddr, counter: Arc<ConnectionCounter>, url: &str, tls: &BrowserTls, log: &NetLog) -> HttpsFetch {
    https_fetch_through_traced(relay, counter, url, tls, log, &Cdp::disabled())
}

fn fetch_error_text(error: &FetchError) -> String {
    crate::cdp::error_text(error.net_error().unwrap_or(crate::cdp::ERR_FAILED))
}

pub fn https_fetch_through_traced(
    relay: SocketAddr,
    counter: Arc<ConnectionCounter>,
    url: &str,
    tls: &BrowserTls,
    log: &NetLog,
    cdp: &Cdp,
) -> HttpsFetch {
    smol::block_on(https_request_through(relay, counter, url, tls, log, cdp, HttpsRequest::Transaction, None)).body_only()
}

/// Runs a top-level navigation through SOCKS and verified TLS, tracing the negotiated HTTP protocol.
pub fn https_navigate_through_traced(
    relay: SocketAddr,
    counter: Arc<ConnectionCounter>,
    url: &str,
    tls: &BrowserTls,
    log: &NetLog,
    cdp: &Cdp,
) -> HttpsFetch {
    smol::block_on(https_request_through(relay, counter, url, tls, log, cdp, HttpsRequest::Navigation(None), None)).body_only()
}

/// The source of a fixed-length form navigation.
#[derive(Clone, Copy)]
pub enum FormSource<'a> {
    /// A form submitted from an opaque document without user activation.
    Opaque,
    /// A user-activated form submitted from a same-origin HTTPS document.
    SameOriginActivated {
        /// The canonical URL of the source document.
        document_url: &'a str,
    },
}

impl std::fmt::Debug for FormSource<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Opaque => "Opaque",
            Self::SameOriginActivated { .. } => "SameOriginActivated",
        })
    }
}

/// The URL, source, media type, and buffered body for a fixed-length HTTPS POST.
pub struct HttpsPost<'a> {
    /// A canonical HTTPS URL.
    pub url: &'a str,
    /// The document and activation that initiated the form submission.
    pub source: FormSource<'a>,
    /// The value to send in Content-Type.
    pub content_type: &'a str,
    /// The request body bytes.
    pub body: &'a [u8],
}

impl std::fmt::Debug for HttpsPost<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpsPost").field("source", &self.source).field("body_len", &self.body.len()).finish_non_exhaustive()
    }
}

/// Sends a fixed-length form POST through SOCKS and verified TLS,
/// using the protocol selected by ALPN.
///
/// The client can replay the buffered upload when the peer explicitly rejects
/// the H2 attempt before response headers.
///
/// Invalid destinations, sources and media type field values fail before any tunnel is opened.
pub fn https_post_through_traced(
    relay: SocketAddr,
    counter: Arc<ConnectionCounter>,
    post: HttpsPost<'_>,
    tls: &BrowserTls,
    log: &NetLog,
    cdp: &Cdp,
) -> HttpsFetch {
    if let Err(error) = validate_post(&post) {
        return invalid_form(error).body_only();
    }
    smol::block_on(https_request_through(relay, counter, post.url, tls, log, cdp, HttpsRequest::Post(post), None)).body_only()
}

fn validate_post(post: &HttpsPost<'_>) -> Result<(), InvalidForm> {
    if !canonical_https_target(post.url) {
        return Err(InvalidForm::Target);
    }
    if http::HeaderValue::from_str(post.content_type).is_err() {
        return Err(InvalidForm::ContentType);
    }
    Ok(())
}

pub(crate) fn canonical_https_target(url: &str) -> bool {
    url.parse::<http::Uri>().is_ok_and(|uri| {
        uri.scheme_str() == Some("https")
            && uri.authority().is_some_and(|authority| !authority.as_str().contains('@'))
    }) && RequestUrl::parse(url).is_ok()
}

fn invalid_form(error: InvalidForm) -> HttpsResponseFetch {
    HttpsResponseFetch { outcome: Err(FetchError::InvalidForm(error)), negotiated: None }
}

/// An HTTPS Fetch request head and a reader for a body with no fixed length.
pub struct HttpsStreamedRequest<'a> {
    /// The absolute, canonical HTTPS request head. Caller headers are used as supplied.
    pub head: http::Request<()>,
    /// Reads the body incrementally. EOF ends the request.
    pub body: &'a mut (dyn futures_io::AsyncRead + Unpin),
}

impl std::fmt::Debug for HttpsStreamedRequest<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpsStreamedRequest").field("method", self.head.method()).finish_non_exhaustive()
    }
}

/// Sends a streamed request through SOCKS and verified TLS with H2 ALPN.
///
/// The reader is consumed once. A streaming request creates one CDP Fetch lifecycle.
///
/// Invalid targets and heads with Content-Length fail before any tunnel is opened.
pub fn https_streamed_request_through_traced(
    relay: SocketAddr,
    counter: Arc<ConnectionCounter>,
    streamed: HttpsStreamedRequest<'_>,
    tls: &BrowserTls,
    log: &NetLog,
    cdp: &Cdp,
) -> HttpsFetch {
    let url = streamed.head.uri().to_string();
    if let Err(error) = validate_streamed(&streamed) {
        return HttpsFetch { outcome: Err(FetchError::StreamedUpload(error)), negotiated: None };
    }
    smol::block_on(https_request_through(relay, counter, &url, tls, log, cdp, HttpsRequest::Streamed(streamed), None)).body_only()
}

fn validate_streamed(streamed: &HttpsStreamedRequest<'_>) -> Result<(), StreamingUploadFailure> {
    let uri = streamed.head.uri();
    let url = uri.to_string();
    if uri.scheme_str() != Some("https")
        || uri.authority().is_some_and(|authority| authority.as_str().contains('@'))
        || RequestUrl::parse(&url).is_err()
    {
        Err(StreamingUploadFailure::InvalidTarget)
    } else if streamed.head.headers().contains_key(http::header::CONTENT_LENGTH) {
        Err(StreamingUploadFailure::ContentLength)
    } else {
        Ok(())
    }
}

/// A request using the normal verified HTTPS connection and response path.
pub enum CancellableHttpsRequest<'a> {
    /// A witness transaction using its existing request headers.
    Transaction(&'a str),
    /// A top-level navigation.
    Navigation(&'a str),
    /// A buffered form navigation.
    Form(HttpsPost<'a>),
    /// An H2 request with a caller-provided streaming body.
    Streamed(HttpsStreamedRequest<'a>),
}

impl std::fmt::Debug for CancellableHttpsRequest<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transaction(_) => f.write_str("Transaction"),
            Self::Navigation(_) => f.write_str("Navigation"),
            Self::Form(post) => f.debug_tuple("Form").field(post).finish(),
            Self::Streamed(post) => f.debug_tuple("Streamed").field(post).finish(),
        }
    }
}

/// Executes a request until it completes, the deadline fires, or its producer closes.
///
/// A fired deadline wins if it and the request are ready in the same poll. The
/// request future, connection tasks and retained sockets are dropped before return.
/// Invalid requests fail before a CDP lifecycle begins.
/// Dropping a polled request also closes its resources and cancels its CDP lifecycle.
/// The future runs on a local executor and is not `Send`.
///
/// An enabled CDP recorder belongs to one request. Use a fresh recorder for each call.
pub async fn https_request_cancellable(
    relay: SocketAddr, counter: Arc<ConnectionCounter>, request: CancellableHttpsRequest<'_>,
    tls: &BrowserTls, deadline: Deadline, log: &NetLog, cdp: &Cdp,
) -> HttpsResponseFetch {
    match request {
        CancellableHttpsRequest::Transaction(url) | CancellableHttpsRequest::Navigation(url)
            if !canonical_https_target(url) => {
            HttpsResponseFetch { outcome: Err(FetchError::InvalidTarget), negotiated: None }
        }
        CancellableHttpsRequest::Transaction(url) => Box::pin(https_request_through(relay, counter, url, tls, log, cdp, HttpsRequest::Transaction, Some(deadline))).await,
        CancellableHttpsRequest::Navigation(url) => Box::pin(https_request_through(relay, counter, url, tls, log, cdp, HttpsRequest::Navigation(None), Some(deadline))).await,
        CancellableHttpsRequest::Form(post) => {
            if let Err(error) = validate_post(&post) {
                return invalid_form(error);
            }
            Box::pin(https_request_through(relay, counter, post.url, tls, log, cdp, HttpsRequest::Post(post), Some(deadline))).await
        }
        CancellableHttpsRequest::Streamed(streamed) => {
            if let Err(error) = validate_streamed(&streamed) {
                return HttpsResponseFetch { outcome: Err(FetchError::StreamedUpload(error)), negotiated: None };
            }
            let url = streamed.head.uri().to_string();
            Box::pin(https_request_through(relay, counter, &url, tls, log, cdp, HttpsRequest::Streamed(streamed), Some(deadline))).await
        }
    }
}

pub(crate) async fn https_navigation(
    relay: SocketAddr, counter: Arc<ConnectionCounter>, url: &str,
    tls: &BrowserTls, sessions: &DocumentSessions, headers: crate::DocumentHeaders, log: &NetLog, cdp: &Cdp,
    head_gate: &crate::resource_fetch::ResponseHeadGate<'_>,
) -> HttpsResponseFetch {
    if !canonical_https_target(url) {
        return HttpsResponseFetch { outcome: Err(FetchError::InvalidTarget), negotiated: None };
    }
    https_request_through(relay, counter, url, tls, log, cdp, HttpsRequest::Document(headers, sessions, head_gate), None).await
}

pub(crate) async fn https_resource(
    relay: SocketAddr, counter: Arc<ConnectionCounter>, url: &str, info: &http1::request::RequestInfo,
    tls: &BrowserTls, pool: Option<(&DocumentSessions, &crate::resource_fetch::ResourcePoolKey)>,
    head_gate: &crate::resource_fetch::ResponseHeadGate<'_>, cdp: &Cdp,
) -> Result<NetworkResponse, FetchError> {
    if !canonical_https_target(url) { return Err(FetchError::InvalidTarget); }
    let request = HttpsRequest::Resource { info, head_gate, pool };
    Box::pin(https_request_through(relay, counter, url, tls, &NetLog::disabled(), cdp, request, None)).await.outcome
}

pub(crate) async fn https_streamed_resource(
    relay: SocketAddr, counter: Arc<ConnectionCounter>, url: &str, info: &http1::request::RequestInfo,
    upload: &mut (dyn futures_io::AsyncRead + Send + Unpin), tls: &BrowserTls,
    pool: Option<(&DocumentSessions, &crate::resource_fetch::ResourcePoolKey)>,
    head_gate: &crate::resource_fetch::ResponseHeadGate<'_>, cdp: &Cdp,
) -> Result<NetworkResponse, FetchError> {
    if !canonical_https_target(url) { return Err(FetchError::InvalidTarget); }
    let request = HttpsRequest::StreamingResource { info, upload, head_gate, pool };
    Box::pin(https_request_through(relay, counter, url, tls, &NetLog::disabled(), cdp, request, None)).await.outcome
}

pub(crate) async fn https_context_navigation(relay: SocketAddr, counter: Arc<ConnectionCounter>, url: &str,
    tls: &BrowserTls, deadline: Deadline, info: &http1::request::RequestInfo, log: &NetLog, cdp: &Cdp) -> HttpsResponseFetch {
    https_request_through(relay, counter, url, tls, log, cdp, HttpsRequest::Navigation(Some(info)), Some(deadline)).await
}

pub(crate) async fn https_isolated_document(relay: SocketAddr, counter: Arc<ConnectionCounter>, url: &str,
    tls: &BrowserTls, sessions: &DocumentSessions, info: &http1::request::RequestInfo, log: &NetLog, cdp: &Cdp) -> HttpsResponseFetch {
    if !canonical_https_target(url) {
        return HttpsResponseFetch { outcome: Err(FetchError::InvalidTarget), negotiated: None };
    }
    https_request_through(relay, counter, url, tls, log, cdp, HttpsRequest::IsolatedDocument(info, sessions), None).await
}

enum HttpsRequest<'a> {
    Transaction,
    Navigation(Option<&'a http1::request::RequestInfo>),
    Document(crate::DocumentHeaders, &'a DocumentSessions, &'a crate::resource_fetch::ResponseHeadGate<'a>),
    IsolatedDocument(&'a http1::request::RequestInfo, &'a DocumentSessions),
    Resource { info: &'a http1::request::RequestInfo, head_gate: &'a crate::resource_fetch::ResponseHeadGate<'a>,
        pool: Option<(&'a DocumentSessions, &'a crate::resource_fetch::ResourcePoolKey)> },
    StreamingResource { info: &'a http1::request::RequestInfo, upload: &'a mut (dyn futures_io::AsyncRead + Send + Unpin),
        head_gate: &'a crate::resource_fetch::ResponseHeadGate<'a>,
        pool: Option<(&'a DocumentSessions, &'a crate::resource_fetch::ResourcePoolKey)> },
    Post(HttpsPost<'a>),
    Streamed(HttpsStreamedRequest<'a>),
}

pub(crate) struct CdpRequestGuard<'a>(Option<&'a Cdp>);

impl<'a> CdpRequestGuard<'a> {
    pub(crate) fn new(cdp: &'a Cdp) -> Self { Self(Some(cdp)) }
    pub(crate) fn disarm(&mut self) { self.0.take(); }
}

impl Drop for CdpRequestGuard<'_> {
    fn drop(&mut self) {
        if let Some(cdp) = self.0 { cdp.cancel_if_pending(); }
    }
}

async fn https_request_through(
    relay: SocketAddr,
    counter: Arc<ConnectionCounter>,
    url: &str,
    tls: &BrowserTls,
    log: &NetLog,
    cdp: &Cdp,
    mut kind: HttpsRequest<'_>,
    deadline: Option<Deadline>,
) -> HttpsResponseFetch {
    let executor = smol::LocalExecutor::new();
    let body_mode = if matches!(kind, HttpsRequest::Document(..) | HttpsRequest::IsolatedDocument(..) | HttpsRequest::Resource { .. } | HttpsRequest::StreamingResource { .. }) { crate::content_decoding::BodyMode::Document } else { crate::content_decoding::BodyMode::Raw };
    let (mut info, head_gate) = match &kind {
        HttpsRequest::Resource { info, head_gate, .. } | HttpsRequest::StreamingResource { info, head_gate, .. } => ((*info).clone(), Some(*head_gate)),
        HttpsRequest::IsolatedDocument(info, _) | HttpsRequest::Navigation(Some(info)) => ((*info).clone(), None),
        HttpsRequest::Document(_, _, head_gate) => (crate::navigation_request_info(url), Some(*head_gate)),
        _ => (crate::navigation_request_info(url), None),
    };
    let cache = match &kind {
        HttpsRequest::Document(headers, ..) => headers.cache.clone(),
        _ => None,
    };
    let sessions = match &mut kind {
        HttpsRequest::Document(headers, sessions, _) => { headers.apply(&mut info); Some((*sessions, SessionPartition::Navigation)) }
        HttpsRequest::IsolatedDocument(_, sessions) => Some((*sessions, SessionPartition::Navigation)),
        HttpsRequest::Resource { pool, .. } | HttpsRequest::StreamingResource { pool, .. } =>
            pool.map(|(sessions, key)| (sessions, SessionPartition::Resource(key.clone()))),
        _ => None,
    };
    if let HttpsRequest::Post(post) = &kind {
        info.method = b"POST".to_vec();
        info.upload = http1::request::UploadBody::Bytes(post.body.to_vec());
        info.cache_load = http1::request::CacheLoad::ValidateCache;
        let (origin, site, activated) = match post.source {
            FormSource::Opaque => ("null".to_owned(), b"cross-site".as_slice(), false),
            FormSource::SameOriginActivated { document_url } => {
                let Ok(source) = RequestUrl::parse(document_url) else {
                    return invalid_form(InvalidForm::Source);
                };
                if source.scheme() != info.url.scheme() || source.host_and_optional_port() != info.url.host_and_optional_port() {
                    return invalid_form(InvalidForm::Source);
                }
                let origin = format!("https://{}", source.host_and_optional_port());
                let referrer = format!("{origin}{}", source.path_for_request());
                if referrer.parse::<http::Uri>().is_err() {
                    return invalid_form(InvalidForm::Source);
                }
                info.referrer = Some(referrer);
                (origin, b"same-origin".as_slice(), true)
            }
        };
        let headers = &mut info.caller_headers;
        let user_agent = headers.iter().position(|(name, _)| name.eq_ignore_ascii_case(b"User-Agent")).expect("navigation has a user agent");
        headers.insert(user_agent, (b"Content-Type".to_vec(), post.content_type.as_bytes().to_vec()));
        let accept = headers.iter().position(|(name, _)| name.eq_ignore_ascii_case(b"Accept")).expect("navigation has an accept header");
        headers.insert(accept, (b"Origin".to_vec(), origin.into_bytes()));
        if !activated {
            headers.retain(|(name, _)| !name.eq_ignore_ascii_case(b"Sec-Fetch-User"));
        }
        let fetch_site = headers.iter_mut().find(|(name, _)| name.eq_ignore_ascii_case(b"Sec-Fetch-Site")).expect("HTTPS navigation has fetch metadata");
        fetch_site.1 = site.to_vec();
    }
    let Ok(mut request) = http1::client::PreparedRequest::new(&info) else {
        return HttpsResponseFetch { outcome: Err(FetchError::InvalidTarget), negotiated: None };
    };
    let negotiated = Cell::new(None);
    let exchange = HttpsExchange { relay, counter: &counter, url, tls, log, executor: &executor, negotiated: &negotiated };
    let outcome = executor.run(async {
        let mut cdp_guard = CdpRequestGuard::new(cdp);
        let authorized = match &kind {
            HttpsRequest::Streamed(streamed) => {
                cdp.fetch_request_will_be_sent(streamed.head.method().as_str(), url);
                false
            }
            _ => match cdp.document_request(url, &mut info, &mut request).await? {
                crate::cdp::DocumentAction::Send { authorized } => authorized,
                crate::cdp::DocumentAction::Fulfill(response) => {
                    let response = cdp.fulfill_document(response).await;
                    cdp_guard.disarm();
                    return response;
                }
            },
        };
        let cache = cache.as_ref().filter(|_| !authorized && !cdp.intercepts_authentication());
        let pending = match crate::document_cache::lookup(cache, url, &mut info, &mut request, cdp).await {
            crate::document_cache::Lookup::Hit(response) => {
                cdp.finish_download().await;
                return Ok(response);
            }
            crate::document_cache::Lookup::Reading(reader) => return reader.receive(cdp).await,
            crate::document_cache::Lookup::Fetch(pending) => pending,
            crate::document_cache::Lookup::Repair(repair) => {
                let HttpsRequest::Document(_, sessions, gate) = &kind else { unreachable!("a repair belongs to a cached document"); };
                let (sessions, gate) = (*sessions, *gate);
                let exchange = &exchange;
                let result = repair.deliver(&info, cdp, |info, read| async move {
                    let private = Cdp::recording_identity();
                    let request = http1::client::PreparedRequest::new(&info).map_err(|_| FetchError::InvalidTarget)?;
                    let mut kind = HttpsRequest::IsolatedDocument(&info, sessions);
                    let range_gate = |status, fields: &[(&[u8], &[u8])], protocol: &str, reason: &str| {
                        match gate(status, fields, protocol, reason) {
                            crate::resource_fetch::HeadDecision::Immediate(crate::resource_fetch::HeadAction::Read) => read.action(status).into(),
                            other => other,
                        }
                    };
                    let response = Box::pin(exchange.send(&mut kind, &info, &request, Some((sessions, SessionPartition::Navigation)),
                        crate::content_decoding::BodyMode::Document, Some(&range_gate), &private)).await?;
                    let identity = private.take_response_identity().ok_or(FetchError::InvalidTarget)?;
                    Ok(crate::document_cache::RangeReply { response, identity, transferred: private.transport_length().unwrap_or(0) })
                }).await?;
                if let Some(response) = result { return Ok(response); }
                None
            }
        };
        if pending.as_ref().is_some_and(crate::document_cache::Pending::writes_disk) { cdp.capture_cache_body(); }
        let fetch = Box::pin(exchange.send(&mut kind, &info, &request, sessions, body_mode, head_gate, cdp));
        let outcome = if let Some(deadline) = deadline {
            let cancel = async {
                match deadline.wait().await {
                    Ok(_) => Err(FetchError::Cancelled),
                    Err(_) => Err(FetchError::CancellationSourceClosed),
                }
            };
            let result = smol::future::or(cancel, fetch).await;
            match &result {
                Err(FetchError::Cancelled) => cdp.loading_failed(&crate::cdp::error_text(crate::cdp::ERR_ABORTED), true),
                Err(FetchError::CancellationSourceClosed) => cdp.loading_failed(&crate::cdp::error_text(crate::cdp::ERR_FAILED), false),
                _ => {}
            }
            result
        } else {
            fetch.await
        };
        let challenged = outcome.is_ok() && (cdp.has_auth_retry() || cdp.authentication_refused());
        if challenged { cdp_guard.disarm(); }
        match (outcome, pending.filter(|_| !challenged)) {
            (Ok(response), Some(write)) => Ok(write.finish(response, cdp.take_encoded_body(), cdp)),
            (Err(error), Some(write)) => {
                if let Some(body) = cdp.take_refused_prefix().or_else(|| cdp.take_truncated_body()) { write.store_truncated(body); }
                Err(error)
            }
            (outcome, None) => outcome,
        }
    }).await;
    HttpsResponseFetch { outcome, negotiated: negotiated.get() }
}

struct HttpsExchange<'a, 'tasks> {
    relay: SocketAddr,
    counter: &'a Arc<ConnectionCounter>,
    url: &'a str,
    tls: &'a BrowserTls,
    log: &'a NetLog,
    executor: &'a smol::LocalExecutor<'tasks>,
    negotiated: &'a Cell<Option<Option<NextProto>>>,
}

impl HttpsExchange<'_, '_> {
    async fn send(&self, kind: &mut HttpsRequest<'_>, info: &http1::request::RequestInfo, request: &http1::client::PreparedRequest,
        sessions: Option<(&DocumentSessions, SessionPartition)>, body_mode: crate::content_decoding::BodyMode,
        head_gate: Option<&crate::resource_fetch::ResponseHeadGate<'_>>, cdp: &Cdp) -> Result<NetworkResponse, FetchError> {
        let Self { relay, counter, url, tls, log, executor, negotiated } = *self;
        let streaming_upload = matches!(kind, HttpsRequest::StreamingResource { .. });
        let private_tls = (sessions.is_none() && matches!(kind, HttpsRequest::Resource { .. } | HttpsRequest::StreamingResource { .. }))
            .then(|| tls.with_isolated_sessions());
        let tls = private_tls.as_ref().unwrap_or(tls);
        let retained = RetainedConnections::default();
        let egress = egress(relay, Arc::clone(counter), &retained);
        let tasks = std::cell::RefCell::new(Vec::new());
        let spawn = |future: Pin<Box<dyn Future<Output = ()>>>| {
            tasks.borrow_mut().push(executor.spawn(future));
        };
        let close_attempt = || {
            tasks.borrow_mut().clear();
            retained.release();
        };
        let mut protocols: &[NextProto] = &CHROMIUM_PROTOCOLS;
        crate::netlog::proxy_resolution(log, relay);
        let mut misdirection = Misdirection::Retry;
        let mut h2_session_id = 0;
        let mut unprocessed_retries = 0;
        let mut retry_unprocessed = || {
            if unprocessed_retries >= MAX_H2_UNPROCESSED_RETRIES {
                return false;
            }
            unprocessed_retries += 1;
            log.event(SourceType::UrlRequest, 1, "HTTP_TRANSACTION_RESTART_AFTER_ERROR",
                &[("net_error", Param::Int(i64::from(crate::cdp::ERR_HTTP2_SERVER_REFUSED_STREAM)))]);
            true
        };
        loop {
            let destination = request.destination();
            let pool = sessions.as_ref().map(|(owner, partition)| {
                let key = SessionKey { relay, destination: destination.clone(), partition: partition.clone() };
                (*owner, owner.origin(key, tls))
            });
            let http2_pool = pool.as_ref().filter(|_| !streaming_upload && protocols.contains(&NextProto::Http2));
            let cached = http2_pool.and_then(|(_, origin)| origin.http2());
            let reused = cached.is_some();
            let dialed = if let Some(session) = cached {
                negotiated.set(Some(Some(NextProto::Http2)));
                Dialed::Http2(session)
            } else {
                let connection_tls = pool.as_ref().map_or(tls, |(_, origin)| &origin.tls);
                match dial_https(&egress, &retained, relay, connection_tls, &destination, protocols, negotiated, log).await {
                    Ok(Dialed::Http1(connected)) => {
                        SessionSecurity::from_stream(&connected.stream, cdp).report(cdp);
                        Dialed::Http1(connected)
                    }
                    Ok(Dialed::Http2(stream)) => {
                        let security = SessionSecurity::from_stream(&stream, cdp);
                        let (client, connection) = match h2_client::connect(stream).await {
                            Ok(connected) => connected,
                            Err(error) => {
                                let error = FetchError::Http1(SendError::Connect(HttpsDialError::Http2(error)));
                                cdp.loading_failed(&fetch_error_text(&error), false);
                                return Err(error);
                            }
                        };
                        let (closed_tx, closed) = smol::channel::bounded(1);
                        let reset = Rc::new(Cell::new(false));
                        let driver_reset = Rc::clone(&reset);
                        let drive = async move {
                            if let Err(error) = connection.await {
                                driver_reset.set(error.transport().is_some_and(|error| is_peer_reset(error.kind())));
                            }
                            drop(closed_tx);
                        };
                        let driver = match http2_pool {
                            Some((pool, _)) => pool.executor.upgrade().expect("document requests run on the service executor").spawn(drive),
                            None => executor.spawn(drive),
                        };
                        let session = Rc::new(DocumentSession { client, driver, closed, reset, security });
                        if let Some((_, origin)) = http2_pool { origin.http2.replace(Some(Rc::clone(&session))); }
                        Dialed::Http2(session)
                    }
                    Err(error) => {
                        let error = FetchError::from(error);
                        cdp.loading_failed(&fetch_error_text(&error), false);
                        return Err(error);
                    }
                }
            };
            match dialed {
                Dialed::Http1(_) if matches!(kind, HttpsRequest::Streamed(_) | HttpsRequest::StreamingResource { .. }) => {
                    let error = FetchError::StreamedUpload(StreamingUploadFailure::Alpn);
                    cdp.loading_failed(&fetch_error_text(&error), false);
                    return Err(error);
                }
                Dialed::Http1(connected) => {
                    let alpn = connected.stream.negotiated_protocol();
                    let wire = request.wire_bytes();
                    crate::netlog::request_body(log, &wire);
                    crate::netlog::request_sent(log, &wire);
                    log.begin(SourceType::UrlRequest, 1, "HTTP_TRANSACTION_READ_HEADERS");
                    let mut response = match client::send_attempt(request, connected, misdirection, &spawn).await {
                        Ok(client::Attempt::Response(response)) => response,
                        Ok(client::Attempt::Misdirected) => {
                            log.end(SourceType::UrlRequest, 1, "HTTP_TRANSACTION_READ_HEADERS");
                            log.event(SourceType::UrlRequest, 1, "HTTP_TRANSACTION_RESTART_MISDIRECTED_REQUEST", &[]);
                            misdirection = Misdirection::Accept;
                            close_attempt();
                            continue;
                        }
                        Err(error) => {
                            let error = FetchError::from(error.map_connect(|never| match never {}));
                            cdp.loading_failed(&fetch_error_text(&error), false);
                            return Err(error);
                        }
                    };
                    crate::netlog::response_headers(log, &response.headers);
                    log.end(SourceType::UrlRequest, 1, "HTTP_TRANSACTION_READ_HEADERS");
                    let mut repair_prefix = false;
                    if let Some(gate) = head_gate {
                        let status = response.headers.response_code();
                        let headers = response.headers.header_lines();
                        let (protocol, reason) = crate::resource_fetch::http1_response_identity(&response.headers, alpn);
                        match gate(status, &headers, &protocol, &reason).resolve().await {
                            crate::resource_fetch::HeadAction::Read => {}
                            crate::resource_fetch::HeadAction::ReadAvailable => {
                                response.read_available_body(crate::download::REFUSED_BODY_READ_WINDOW);
                                repair_prefix = true;
                            }
                            crate::resource_fetch::HeadAction::Finish => return Ok(NetworkResponse::head_only(status, &headers)),
                            crate::resource_fetch::HeadAction::Reject => return Err(FetchError::Http1(SendError::Net(http1::net_error::NetError::Failed))),
                        }
                    }
                    let plan = cdp.type_plan(url, response.headers.response_code(), &response.headers.header_lines());
                    let mut sniffed = SniffedBody::read(plan, async || response.next_chunk().await).await;
                    cdp.set_empty_body(sniffed.empty);
                    match cdp.http1_head_decision(&response.headers, &sniffed.mime, alpn).await {
                        crate::resource_fetch::HeadAction::Read => {}
                        crate::resource_fetch::HeadAction::ReadAvailable => {
                            response.read_available_body(crate::download::REFUSED_BODY_READ_WINDOW.saturating_sub(sniffed.held_bytes()));
                            repair_prefix = cdp.transports_cache_repair();
                        }
                        crate::resource_fetch::HeadAction::Finish => return Ok(NetworkResponse::head_only(response.headers.response_code(), &response.headers.header_lines())),
                        crate::resource_fetch::HeadAction::Reject => return Err(FetchError::Http1(SendError::Net(http1::net_error::NetError::Failed))),
                    }
                    let mut body = Vec::new();
                    let mut transferred = 0;
                    loop {
                        log.begin(SourceType::UrlRequest, 1, "HTTP_TRANSACTION_READ_BODY");
                        let next = sniffed.next(async || response.next_chunk().await).await;
                        log.end(SourceType::UrlRequest, 1, "HTTP_TRANSACTION_READ_BODY");
                        match next {
                            Some(Ok(chunk)) => {
                                transferred += chunk.len();
                                cdp.receive_chunk(&chunk, &mut body).await.map_err(body_error)?;
                            }
                            Some(Err(error)) => {
                                if matches!(error, SendError::Net(http1::net_error::NetError::ConnectionAborted)) && repair_prefix {
                                    return Ok(NetworkResponse::with_body(response.headers.response_code(), &response.headers.header_lines(), body));
                                }
                                if matches!(error, SendError::Net(http1::net_error::NetError::ContentLengthMismatch))
                                    && !response.headers.has_header(b"content-encoding") {
                                    cdp.preserve_truncated_body(response.headers.response_code(), body);
                                }
                                let error = body_error(error);
                                cdp.loading_failed(&fetch_error_text(&error), false);
                                return Err(error);
                            }
                            None => break,
                        }
                    }
                    let encoded_length = crate::cdp::encoded_data_length(&response.headers, transferred);
                    let body = match cdp.decode_body(body_mode, response.headers.response_code(), &response.headers.header_lines(), body).await {
                        Ok(body) => body,
                        Err(()) => {
                            let error = FetchError::Http1(SendError::Net(http1::net_error::NetError::ContentDecodingFailed));
                            cdp.loading_failed(&fetch_error_text(&error), false);
                            return Err(error);
                        }
                    };
                    cdp.finish_download().await;
                    cdp.body_finished(encoded_length, &response.headers.header_lines(), &body);
                    let headers = response.headers.header_lines().into_iter()
                        .map(|(name, value)| (name.to_vec(), value.to_vec())).collect();
                    return Ok(NetworkResponse { status: response.headers.response_code(), headers, body });
                }
                Dialed::Http2(session) => {
                    session.security.report(cdp);
                    let client = &session.client;
                    h2_session_id += 1;
                    crate::netlog::h2_session_begin(log, h2_session_id, destination.host());
                    if let HttpsRequest::StreamingResource { upload, .. } = kind {
                        let head = h2_navigation_builder(info, request, url).body(()).map_err(|_| FetchError::InvalidTarget)?;
                        let mut streamed = HttpsStreamedRequest { head, body: &mut **upload };
                        return match send_h2_streamed(client, &mut streamed, &session.closed, &session.reset, log, h2_session_id).await {
                            Ok((response, stream_id)) => {
                                let accepted = streamed.head.headers().get(http::header::ACCEPT_ENCODING).map_or(&[][..], http::HeaderValue::as_bytes);
                                complete_h2_response(url, response, accepted, stream_id, h2_session_id, log, cdp, body_mode, head_gate).await
                            }
                            Err(error) => { cdp.loading_failed(&fetch_error_text(&error), false); Err(error) }
                        };
                    }
                    if let HttpsRequest::Streamed(streamed) = kind {
                        return match send_h2_streamed(client, streamed, &session.closed, &session.reset, log, h2_session_id).await {
                            Ok((response, stream_id)) => {
                                let accepted = streamed.head.headers().get(http::header::ACCEPT_ENCODING).map_or(&[][..], http::HeaderValue::as_bytes);
                                complete_h2_response(url, response, accepted, stream_id, h2_session_id, log, cdp, body_mode, head_gate).await
                            }
                            Err(error) => {
                                cdp.loading_failed(&fetch_error_text(&error), false);
                                crate::netlog::h2_session_close(log, h2_session_id);
                                Err(error)
                            }
                        };
                    }
                    let (request, priority) = match &kind {
                        HttpsRequest::Transaction => (h2_request(url).map(|()| Default::default()), h2_client::RequestPriority::DEFAULT),
                        HttpsRequest::Navigation(_) | HttpsRequest::Document(..) | HttpsRequest::IsolatedDocument(..) => (
                            h2_navigation_builder(info, request, url).body(Default::default()).expect("a valid HTTP/2 navigation"),
                            h2_client::RequestPriority::Highest,
                        ),
                        HttpsRequest::Post(post) => (
                            h2_navigation_builder(info, request, url)
                                .body(post.body.to_vec().into()).expect("a valid HTTP/2 POST"),
                            h2_client::RequestPriority::Highest,
                        ),
                        HttpsRequest::Resource { .. } => {
                            let body = match &info.upload {
                                http1::request::UploadBody::Bytes(body) => body.clone().into(),
                                _ => Default::default(),
                            };
                            let request = h2_navigation_builder(info, request, url).body(body)
                                .map_err(|_| FetchError::InvalidTarget)?;
                            (request, h2_client::RequestPriority::DEFAULT)
                        }
                        HttpsRequest::Streamed(_) | HttpsRequest::StreamingResource { .. } => unreachable!("streaming requests use the send half"),
                    };
                    let open = async {
                        loop {
                            let pending = client.start_request_with_body(request.clone(), priority).await?;
                            let stream_id = pending.stream_id();
                            let end = if request.body().is_empty() { H2RequestEnd::Headers } else { H2RequestEnd::Data };
                            crate::netlog::h2_request_sent(log, h2_session_id, &request, priority.wire_weight(), stream_id, end);
                            match pending.response().await {
                                Ok(response) => break Ok((response, stream_id)),
                                Err(error) if error.kind() == h2_client::ErrorKind::StreamReset
                                    && error.reason() == Some(H2_REFUSED_STREAM)
                                    && retry_unprocessed() => {}
                                Err(error) => break Err(error),
                            }
                        }
                    };
                    let (response, stream_id) = match open.await {
                        Ok(opened) => opened,
                        Err(error) if (h2_unprocessed_goaway(&error) || (reused && error.kind() == h2_client::ErrorKind::Closed))
                            && retry_unprocessed() =>
                        {
                            crate::netlog::h2_session_close(log, h2_session_id);
                            if let Some((_, origin)) = &pool { origin.discard_http2(&session); }
                            close_attempt();
                            continue;
                        }
                        Err(error) if h2_http1_required(&error) => {
                            protocols = &HTTP1_ONLY;
                            crate::netlog::h2_session_close(log, h2_session_id);
                            if let Some((_, origin)) = &pool { origin.discard_http2(&session); }
                            close_attempt();
                            continue;
                        }
                        Err(error) => {
                            if error.is_peer_goaway() {
                                if let Some((_, origin)) = &pool { origin.discard_http2(&session); }
                                crate::netlog::h2_session_close(log, h2_session_id);
                            }
                            let error = FetchError::Http2(error);
                            cdp.loading_failed(&fetch_error_text(&error), false);
                            return Err(error);
                        }
                    };
                    let accepted = request.headers().get(http::header::ACCEPT_ENCODING).map_or(&[][..], http::HeaderValue::as_bytes);
                    return complete_h2_response(url, response, accepted, stream_id, h2_session_id, log, cdp, body_mode, head_gate).await;
                }
            }
        }
    }
}

async fn complete_h2_response(
    url: &str,
    mut response: h2_client::Response,
    accept_encoding: &[u8],
    stream_id: u32,
    h2_session_id: usize,
    log: &NetLog,
    cdp: &Cdp,
    mode: crate::content_decoding::BodyMode,
    head_gate: Option<&crate::resource_fetch::ResponseHeadGate<'_>>,
) -> Result<NetworkResponse, FetchError> {
    crate::netlog::h2_response(log, h2_session_id, response.status(), stream_id);
    let headers: Vec<(&[u8], &[u8])> = response.headers().iter().map(|(name, value)| (name.as_str().as_bytes(), value.as_bytes())).collect();
    let status = i32::from(response.status());
    let encoding = response.headers().get_all(http::header::CONTENT_ENCODING).iter().map(http::HeaderValue::as_bytes).collect::<Vec<_>>().join(&b',');
    let redirect = http1::redirect::is_redirect_status(status) && response.headers().get_all(http::header::LOCATION).iter()
        .any(|value| !http1::http_util::trim_lws(value.as_bytes()).is_empty());
    if !http1::http_util::content_encodings_valid(accept_encoding, &encoding, redirect) {
        let error = FetchError::Http1(SendError::Net(http1::net_error::NetError::ContentDecodingFailed));
        cdp.loading_failed(&fetch_error_text(&error), false);
        crate::netlog::h2_session_close(log, h2_session_id);
        return Err(error);
    }
    let action = match head_gate {
        Some(gate) => gate(status, &headers, "h2", "").resolve().await,
        None => crate::resource_fetch::HeadAction::Read,
    };
    let plan = if matches!(action, crate::resource_fetch::HeadAction::Read) {
        cdp.type_plan(url, status, &headers)
    } else { TypePlan::Declared(declared_type(&headers)) };
    let mut sniffed = SniffedBody::read(plan, async || response.next_chunk().await).await;
    cdp.set_empty_body(sniffed.empty);
    let headers: Vec<(&[u8], &[u8])> = response.headers().iter().map(|(name, value)| (name.as_str().as_bytes(), value.as_bytes())).collect();
    let gate_read_available = matches!(action, crate::resource_fetch::HeadAction::ReadAvailable);
    let action = match action {
        crate::resource_fetch::HeadAction::ReadAvailable => {
            cdp.response_head_decision(status, &sniffed.mime, "h2", "", &headers).await;
            action
        }
        crate::resource_fetch::HeadAction::Read if !cdp.h2_native_head(status, &headers, &sniffed.mime, response.encoded_header_length()).await =>
            crate::resource_fetch::HeadAction::Reject,
        crate::resource_fetch::HeadAction::Read => cdp.response_head_decision(status, &sniffed.mime, "h2", "", &headers).await,
        action => action,
    };
    match action {
        crate::resource_fetch::HeadAction::Read | crate::resource_fetch::HeadAction::ReadAvailable => {}
        crate::resource_fetch::HeadAction::Finish => {
            crate::netlog::h2_session_close(log, h2_session_id);
            return Ok(NetworkResponse::head_only(status, &headers));
        }
        crate::resource_fetch::HeadAction::Reject => {
            crate::netlog::h2_session_close(log, h2_session_id);
            return Err(FetchError::Http1(SendError::Net(http1::net_error::NetError::Failed)));
        }
    }
    let mut body = Vec::new();
    let mut available = crate::download::REFUSED_BODY_READ_WINDOW;
    let limited = matches!(action, crate::resource_fetch::HeadAction::ReadAvailable);
    loop {
        let result = if !limited {
            Some(sniffed.next(async || response.next_chunk().await).await)
        } else if available == 0 {
            None
        } else {
            smol::future::poll_once(sniffed.next(async || response.next_chunk().await)).await
        };
        let chunk = match result {
            Some(chunk) => chunk,
            None if gate_read_available || cdp.transports_cache_repair() => {
                let headers: Vec<_> = response.headers().iter().map(|(name, value)| (name.as_str().as_bytes(), value.as_bytes())).collect();
                return Ok(NetworkResponse::with_body(status, &headers, body));
            }
            None => return Err(FetchError::Cancelled),
        };
        let Some(chunk) = chunk else { break; };
        match chunk {
            Ok(chunk) if limited => {
                let count = chunk.len().min(available);
                cdp.receive_chunk(&chunk[..count], &mut body).await.map_err(body_error)?;
                available -= count;
            }
            Ok(chunk) => cdp.receive_chunk(&chunk, &mut body).await.map_err(body_error)?,
            Err(error) if error.kind() == h2_client::ErrorKind::StreamReset
                && error.reason() == Some(H2_NO_ERROR) => break,
            Err(error) => {
                let error = FetchError::Http2(error);
                cdp.loading_failed(&fetch_error_text(&error), false);
                return Err(error);
            }
        }
    }
    let encoded_bytes = usize::try_from(response.encoded_data_length())
        .expect("the transfer size fits the x86-64 target");
    let headers: Vec<(&[u8], &[u8])> = response.headers().iter().map(|(name, value)| (name.as_str().as_bytes(), value.as_bytes())).collect();
    let body = match cdp.decode_body(mode, i32::from(response.status()), &headers, body).await {
        Ok(body) => body,
        Err(()) => {
            let error = FetchError::Http1(SendError::Net(http1::net_error::NetError::ContentDecodingFailed));
            cdp.loading_failed(&fetch_error_text(&error), false);
            crate::netlog::h2_session_close(log, h2_session_id);
            return Err(error);
        }
    };
    cdp.finish_download().await;
    cdp.body_finished(encoded_bytes, &headers, &body);
    crate::netlog::h2_session_close(log, h2_session_id);
    let headers = response.headers().iter().map(|(name, value)| (name.as_str().as_bytes().to_vec(), value.as_bytes().to_vec())).collect();
    Ok(NetworkResponse { status: i32::from(response.status()), headers, body })
}

async fn send_h2_streamed(
    client: &h2_client::Client,
    streamed: &mut HttpsStreamedRequest<'_>,
    closed: &smol::channel::Receiver<()>,
    reset: &Cell<bool>,
    log: &NetLog,
    session_id: usize,
) -> Result<(h2_client::Response, u32), FetchError> {
    let priority = h2_client::RequestPriority::Medium;
    let (pending, mut upload) = client.start_streaming_request(streamed.head.clone(), priority).await.map_err(FetchError::Http2)?;
    let stream_id = pending.stream_id();
    crate::netlog::h2_request_sent(log, session_id, &streamed.head, priority.wire_weight(), stream_id, H2RequestEnd::Data);
    let early_ok = Cell::new(false);

    let send = async {
        let mut buffer = [0; 16_384];
        loop {
            let count = smol::future::or(async {
                smol::io::AsyncReadExt::read(&mut *streamed.body, &mut buffer).await
                    .map_err(|error| FetchError::StreamedUpload(StreamingUploadFailure::Read(error)))
            }, async {
                let _ = closed.recv().await;
                // The streaming oracle observes a reset when an early 200 is followed by an abrupt peer close.
                Err(closed_upload_error(early_ok.get(), reset.get()))
            }).await?;
            if count == 0 {
                break;
            }
            upload.send(buffer[..count].to_vec().into()).await
                .map_err(|error| FetchError::StreamedUpload(StreamingUploadFailure::Send(error)))?;
        }
        upload.finish().map_err(|error| FetchError::StreamedUpload(StreamingUploadFailure::Send(error)))
    };
    let head = async {
        let response = pending.response().await.map_err(FetchError::Http2)?;
        early_ok.set(response.status() == http::StatusCode::OK);
        Ok::<_, FetchError>(response)
    };
    let (response, ()) = smol::future::try_zip(head, send).await?;
    Ok((response, stream_id))
}
