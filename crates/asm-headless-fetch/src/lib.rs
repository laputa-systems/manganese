use std::cell::RefCell;
use std::future::Future;
use std::io;
use std::net::{Shutdown, SocketAddr, TcpStream as StdTcpStream};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use futures_io::{AsyncRead, AsyncWrite};
use h12tiny_core::runtime::AsyncIoTimer;
use http1::client::{self, Connected, PreparedRequest, SendError};
use http1::request::{CacheLoad, RequestInfo, UploadBody};
use http1::request_url::RequestUrl;
use http1::response_reader::ConnectionVerdict;
use http1::stream_parser::SocketLiveness;
use runtime::Deadline;
use smol::channel::{self, Sender as AsyncSender};
use smol::{Async, Task};
use socks_egress::{ConnectError, Destination, RelayDialer, SocksConnector, Tunnel};

mod socket_io;
#[cfg(feature = "blink-renderer")]
mod renderer;
use socket_io::SocketReader;

mod https;
pub use https::{
    CancellableHttpsRequest, FetchError, FormSource, HttpsDialError, HttpsFetch, HttpsPost, HttpsResponseFetch, HttpsStreamedRequest,
    InvalidForm, NetworkResponse, RedirectFailure, StreamingUploadFailure, https_fetch_through, https_fetch_through_logged,
    https_fetch_through_traced, https_navigate_through_traced, https_post_through_traced, https_request_cancellable,
    https_streamed_request_through_traced,
};

#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

mod cdp;
pub use cdp::Cdp;

mod adblock_seed;
mod http_auth;
mod content_decoding;
mod document_cache;
mod debugger_cookies;
mod event_stream;
mod http_allowance;
mod download;
mod download_checkpoints;
mod download_resume;
mod download_type;
mod mime_sniffing;
#[doc(inline)]
pub use download_resume::DownloadResumeError;
mod local_storage;

mod netlog;
pub use netlog::{NetLog, Param, SourceType};

mod navigation;
pub mod network_role;
mod role_executable;
mod network_sandbox;
mod network_trace;
#[doc(inline)]
pub use network_trace::chrome_request_event;
mod browser_log;
mod startup_trace;
#[doc(inline)]
pub use startup_trace::{StartupTrace, StartupTraceConfig, StartupTraceWriter};
mod process_documents;
mod resource_fetch;
mod transport_security;
pub use resource_fetch::{CorsRequest, CorsResourceError, CorsResponse, ResourceCookieAccess, ResourceMode, ResourceRedirectMode, ResourceResponse, fetch_cors_resource};
#[doc(inline)]
pub use event_stream::{EventSourceClose, EventSourceCredentials, EventSourceEvent, EventSourceRequest, EventSourceStream};
#[doc(inline)]
pub use navigation::CookieProfileOpenTimeout;
pub use navigation::{DocumentResourceError, DocumentResourceRequest, DocumentStreamedResourceRequest, InitialPages, NavigationCompletion, NavigationProfile, NavigationService};
mod termination;
#[doc(inline)]
pub use termination::Termination;
#[doc(inline)]
pub use role_executable::{initialize_role_executable, role_executable};

const MAX_RETAINED_CONNECTIONS: usize = 8;
pub(crate) const TRIGGER_ELAPSED: Duration = Duration::from_millis(9);

#[derive(Debug, Default)]
pub struct ConnectionCounter {
    active: AtomicUsize,
}

impl ConnectionCounter {
    pub fn active(&self) -> usize {
        self.active.load(Ordering::SeqCst)
    }
}

struct ConnectionGuard(Arc<ConnectionCounter>);

impl ConnectionGuard {
    fn new(counter: Arc<ConnectionCounter>) -> Self {
        counter.active.fetch_add(1, Ordering::SeqCst);
        Self(counter)
    }
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

#[derive(Clone, Debug, Default)]
pub struct RetainedConnections(Rc<RefCell<Vec<StdTcpStream>>>);

impl RetainedConnections {
    fn retain(&self, stream: &StdTcpStream) {
        let mut held = self.0.borrow_mut();
        if held.len() >= MAX_RETAINED_CONNECTIONS {
            held.remove(0);
        }
        held.push(stream.try_clone().expect("a retained connection handle"));
    }

    fn release(&self) {
        self.0.borrow_mut().clear();
    }

    fn len(&self) -> usize {
        self.0.borrow().len()
    }
}

pub struct TrackedStream {
    inner: Async<StdTcpStream>,
    _guard: ConnectionGuard,
}

impl AsyncRead for TrackedStream {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut [u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut SocketReader(&self.inner)).poll_read(cx, buf)
    }
}

impl AsyncWrite for TrackedStream {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(self.inner.get_ref().shutdown(Shutdown::Write))
    }
}

pub(crate) struct TestLiveness;

impl SocketLiveness for TestLiveness {
    fn has_undelivered_data(&self) -> bool {
        false
    }

    fn is_peer_open(&self) -> bool {
        false
    }
}

pub(crate) struct TrackedRelay {
    counter: Arc<ConnectionCounter>,
    retained: RetainedConnections,
}

impl RelayDialer for TrackedRelay {
    type Stream = TrackedStream;
    type Connect = Pin<Box<dyn Future<Output = io::Result<TrackedStream>>>>;

    fn connect(&self, relay: SocketAddr) -> Self::Connect {
        let counter = self.counter.clone();
        let retained = self.retained.clone();
        Box::pin(async move {
            let stream = if let Some(sandbox) = network_sandbox::NetworkSandbox::current() {
                Async::connect_nonblocking_socket(sandbox.new_relay_socket(relay)?, relay).await?
            } else {
                Async::<StdTcpStream>::connect(relay).await?
            };
            retained.retain(stream.get_ref());
            Ok(TrackedStream { inner: stream, _guard: ConnectionGuard::new(counter) })
        })
    }
}

pub(crate) fn egress(relay: SocketAddr, counter: Arc<ConnectionCounter>, retained: &RetainedConnections) -> SocksConnector<TrackedRelay> {
    SocksConnector::new(relay, TrackedRelay { counter, retained: retained.clone() }, Arc::new(AsyncIoTimer))
}

struct DocumentHeaders {
    download: Option<download::DownloadRequest>,
    cache: Option<Rc<document_cache::DocumentCache>>,
    cache_load: CacheLoad,
    cookie_line: Vec<u8>,
    extra_headers: Vec<(Vec<u8>, Vec<u8>)>,
    referrer: Option<String>,
    authorization: Option<String>,
}

impl DocumentHeaders {
    fn apply(&mut self, request: &mut RequestInfo) {
        if let Some(download) = &self.download { download.apply(request); }
        request.cache_load = self.cache_load;
        request.cookie_line = std::mem::take(&mut self.cookie_line);
        request.referrer = self.referrer.take();
        request.caller_headers.append(&mut self.extra_headers);
        if let Some(authorization) = self.authorization.take() {
            request.caller_headers.push((b"Authorization".to_vec(), authorization.into_bytes()));
        }
    }
}

const ACCEPT_LANGUAGE: &str = "en-US,en;q=0.9";

fn navigation_request_info(url: &str) -> RequestInfo {
    navigation_info_with_defaults(url, devtools_endpoint::launch::HEADLESS_USER_AGENT.as_bytes(), ACCEPT_LANGUAGE.as_bytes())
}

fn navigation_info_with_defaults(url: &str, user_agent: &[u8], language: &[u8]) -> RequestInfo {
    let url = RequestUrl::parse(url).expect("a canonical request URL");
    let headers = navigation_caller_headers(&url, user_agent);
    navigation_info_from_headers(url, user_agent, language, UserActivation::Active, headers)
}

fn navigation_caller_headers(url: &RequestUrl, user_agent: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
    const NAVIGATION_ACCEPT: &[u8] = b"text/html,application/xhtml+xml,application/xml;q=0.9,image/jxl,image/avif,image/webp,image/apng,*/*;q=0.8,application/signed-exchange;v=b3;q=0.7";
    const CLIENT_HINTS: &[(&[u8], &[u8])] = &[
        (b"sec-ch-ua", br#""Not:A-Brand";v="8", "Chromium";v="156""#),
        (b"sec-ch-ua-mobile", b"?0"),
        (b"sec-ch-ua-platform", br#""Linux""#),
    ];
    let trustworthy = url.is_cryptographic() || url.is_localhost();
    let mut headers = Vec::<(&[u8], &[u8])>::new();
    if trustworthy {
        headers.extend_from_slice(CLIENT_HINTS);
    }
    headers.extend_from_slice(&[
        (b"Upgrade-Insecure-Requests", b"1"),
        (b"User-Agent", user_agent),
        (b"Accept", NAVIGATION_ACCEPT),
    ]);
    headers.into_iter().map(|(name, value)| (name.to_vec(), value.to_vec())).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// Trusted browser activation for a document navigation.
pub enum UserActivation { Active, Inactive }

fn navigation_info_from_headers(url: RequestUrl, user_agent: &[u8], language: &[u8], activation: UserActivation,
    mut headers: Vec<(Vec<u8>, Vec<u8>)>) -> RequestInfo {
    const FETCH_METADATA: &[(&[u8], &[u8])] = &[
        (b"Sec-Fetch-Site", b"none"),
        (b"Sec-Fetch-Mode", b"navigate"),
        (b"Sec-Fetch-User", b"?1"),
        (b"Sec-Fetch-Dest", b"document"),
    ];
    if url.is_cryptographic() || url.is_localhost() {
        for &(name, value) in FETCH_METADATA {
            if name == b"Sec-Fetch-User" && activation == UserActivation::Inactive {
                headers.retain(|(key, _)| !key.eq_ignore_ascii_case(name));
            } else if let Some((_, prior)) = headers.iter_mut().find(|(key, _)| key.eq_ignore_ascii_case(name)) {
                if name != b"Sec-Fetch-Mode" { *prior = value.to_vec(); }
            } else {
                headers.push((name.to_vec(), value.to_vec()));
            }
        }
    }
    RequestInfo {
        url,
        method: b"GET".to_vec(),
        cache_load: CacheLoad::Normal,
        upload: UploadBody::None,
        caller_headers: headers,
        referrer: None,
        user_agent: user_agent.to_vec(),
        accept_language: language.to_vec(),
        cookie_line: Vec::new(),
    }
}

pub(crate) fn make_request(url: &str) -> PreparedRequest {
    PreparedRequest::new(&navigation_request_info(url)).expect("the request builds")
}

#[derive(Debug)]
pub struct Fetched {
    pub status: i32,
    pub body: Vec<u8>,
}

pub fn fetch_through(relay: SocketAddr, counter: Arc<ConnectionCounter>, url: &str) -> Result<Vec<u8>, SendError> {
    fetch_through_traced(relay, counter, url, &NetLog::disabled(), &Cdp::disabled()).map(|fetched| fetched.body)
}

pub fn fetch_through_traced(
    relay: SocketAddr,
    counter: Arc<ConnectionCounter>,
    url: &str,
    log: &NetLog,
    cdp: &Cdp,
) -> Result<Fetched, SendError> {
    let request = make_request(url);
    cdp.request_will_be_sent(&request_method(&request.wire_bytes()), url);
    fetch_prepared_traced(relay, counter, &request, log, cdp)
}

/// Fetches a canonical HTTP document through the SOCKS relay until completion or cancellation.
/// A fired deadline wins ties; dropping a polled future closes its resources and CDP lifecycle.
///
/// # Errors
/// Returns a typed error for an invalid target, failed transport, or cancelled request.
pub async fn http_navigate_cancellable(
    relay: SocketAddr, counter: Arc<ConnectionCounter>, url: &str,
    deadline: Deadline, log: &NetLog, cdp: &Cdp,
) -> Result<NetworkResponse, FetchError> {
    http_navigate(relay, counter, url, DocumentHeaders { download: None, cache: None, cache_load: CacheLoad::Normal, cookie_line: Vec::new(), extra_headers: Vec::new(), referrer: None, authorization: None }, Some(deadline), log, cdp, content_decoding::BodyMode::Raw).await
}

async fn http_navigate(
    relay: SocketAddr, counter: Arc<ConnectionCounter>, url: &str,
    mut headers: DocumentHeaders, deadline: Option<Deadline>, log: &NetLog, cdp: &Cdp, mode: content_decoding::BodyMode,
) -> Result<NetworkResponse, FetchError> {
    if !canonical_http_target(url) {
        return Err(FetchError::InvalidTarget);
    }
    let mut info = navigation_request_info(url);
    headers.apply(&mut info);
    http_request_through(relay, counter, url, info, headers.cache.as_ref(), deadline, log, cdp, mode, None).await
}

fn canonical_http_target(url: &str) -> bool {
    url.parse::<http::Uri>().is_ok_and(|uri| {
        uri.scheme_str() == Some("http") && uri.authority().is_some_and(|authority| !authority.as_str().contains('@'))
    }) && RequestUrl::parse(url).is_ok()
}

async fn http_request_through(
    relay: SocketAddr, counter: Arc<ConnectionCounter>, url: &str, mut info: RequestInfo,
    cache: Option<&Rc<document_cache::DocumentCache>>, deadline: Option<Deadline>, log: &NetLog,
    cdp: &Cdp, mode: content_decoding::BodyMode, head_gate: Option<&resource_fetch::ResponseHeadGate<'_>>,
) -> Result<NetworkResponse, FetchError> {
    let mut request = PreparedRequest::new(&info).map_err(|_| FetchError::InvalidTarget)?;
    let executor = smol::LocalExecutor::new();
    let retained = RetainedConnections::default();
    let egress = egress(relay, counter, &retained);
    executor.run(async {
        let tasks: Rc<RefCell<Vec<Task<()>>>> = Rc::new(RefCell::new(Vec::new()));
        let handles = tasks.clone();
        let spawn = |future: Pin<Box<dyn Future<Output = ()>>>| handles.borrow_mut().push(executor.spawn(future));
        let mut guard = https::CdpRequestGuard::new(cdp);
        let authorized = match cdp.document_request(url, &mut info, &mut request).await? {
            crate::cdp::DocumentAction::Send { authorized } => authorized,
            crate::cdp::DocumentAction::Fulfill(response) => {
                let response = cdp.fulfill_document(response).await;
                guard.disarm();
                return response;
            }
        };
        let cache = cache.filter(|_| !authorized && !cdp.intercepts_authentication());
        let pending = match crate::document_cache::lookup(cache, url, &mut info, &mut request, cdp).await {
            crate::document_cache::Lookup::Hit(response) => {
                cdp.finish_download().await;
                return Ok(response);
            }
            crate::document_cache::Lookup::Reading(reader) => return reader.receive(cdp).await,
            crate::document_cache::Lookup::Fetch(pending) => pending,
            crate::document_cache::Lookup::Repair(repair) => {
                let result = repair.deliver(&info, cdp, |info, read| {
                    let (egress, retained, spawn) = (&egress, &retained, &spawn);
                    async move {
                        let request = PreparedRequest::new(&info).map_err(|_| FetchError::InvalidTarget)?;
                        let private = Cdp::recording_identity();
                        let gate = |status, _: &[(&[u8], &[u8])], _: &str, _: &str| read.action(status).into();
                        let response = fetch_prepared_events(egress, retained, relay, &request, log, &private, spawn, None, mode, Some(&gate)).await
                            .map_err(|error| FetchError::Http1(error.map_connect(HttpsDialError::Connect)))?;
                        let identity = private.take_response_identity().ok_or(FetchError::InvalidTarget)?;
                        Ok(crate::document_cache::RangeReply { response, identity, transferred: private.transport_length().unwrap_or(0) })
                    }
                }).await?;
                if let Some(response) = result {
                    tasks.borrow_mut().clear();
                    retained.release();
                    return Ok(response);
                }
                None
            }
        };
        if pending.as_ref().is_some_and(crate::document_cache::Pending::writes_disk) { cdp.capture_cache_body(); }
        let fetch = async {
            fetch_prepared_events(&egress, &retained, relay, &request, log, cdp, &spawn, None, mode, head_gate).await
                .map_err(|error| FetchError::Http1(error.map_connect(HttpsDialError::Connect)))
        };
        let result = if let Some(deadline) = deadline {
            let cancel = async {
                match deadline.wait().await {
                    Ok(_) => Err(FetchError::Cancelled),
                    Err(_) => Err(FetchError::CancellationSourceClosed),
                }
            };
            smol::future::or(cancel, fetch).await
        } else {
            fetch.await
        };
        match &result {
            Err(FetchError::Cancelled) => cdp.loading_failed(&cdp::error_text(cdp::ERR_ABORTED), true),
            Err(FetchError::CancellationSourceClosed) => cdp.loading_failed(&cdp::error_text(cdp::ERR_FAILED), false),
            _ => {}
        }
        tasks.borrow_mut().clear();
        retained.release();
        let challenged = result.is_ok() && (cdp.has_auth_retry() || cdp.authentication_refused());
        if challenged { guard.disarm(); }
        match (result, pending.filter(|_| !challenged)) {
            (Ok(response), Some(write)) => Ok(write.finish(response, cdp.take_encoded_body(), cdp)),
            (Err(error), Some(write)) => {
                if let Some(body) = cdp.take_refused_prefix().or_else(|| cdp.take_truncated_body()) { write.store_truncated(body); }
                Err(error)
            }
            (result, None) => result,
        }
    }).await
}

#[cfg(test)]
mod http_navigation_test {
    use super::*;
    use crate::test_support::{RelayMode, spawn_relay};
    use std::sync::mpsc as sync_channel;

    #[test]
    fn head_signal_precedes_a_stalled_body() {
        let (sent, seen) = channel::bounded(1);
        let (observed, closed) = channel::bounded(1);
        let (release, released) = sync_channel::sync_channel(1);
        let mut relay = spawn_relay(RelayMode::Stall { request_seen: sent, release: released, observed });
        let (_trigger, deadline) = Deadline::controlled();
        let (head_tx, head_rx) = channel::bounded(1);
        let cdp = Cdp::with_response_head(head_tx);
        let log = NetLog::disabled();
        let head = smol::block_on(smol::future::or(
            async { let _ = http_navigate_cancellable(relay.address(), relay.counter().clone(), "http://forms.test/workload", deadline, &log, &cdp).await; None },
            async { smol::future::or(async { head_rx.recv().await.ok() }, async { smol::Timer::after(Duration::from_secs(5)).await; None }).await },
        ));
        assert_eq!(head.map(|head| head.status), Some(200));
        assert!(smol::block_on(seen.recv()).is_ok());
        let _ = release.try_send(());
        assert!(smol::block_on(closed.recv()).is_ok());
        relay.stop_and_join();
        assert_eq!(relay.counter().active(), 0);
    }
}

pub fn fetch_prepared(relay: SocketAddr, counter: Arc<ConnectionCounter>, request: &PreparedRequest) -> Result<Fetched, SendError> {
    fetch_prepared_logged(relay, counter, request, &NetLog::disabled())
}

pub fn fetch_prepared_logged(relay: SocketAddr, counter: Arc<ConnectionCounter>, request: &PreparedRequest, log: &NetLog) -> Result<Fetched, SendError> {
    fetch_prepared_traced(relay, counter, request, log, &Cdp::disabled())
}

fn request_method(wire: &[u8]) -> String {
    String::from_utf8_lossy(wire.split(|byte| *byte == b' ').next().unwrap_or_default()).into_owned()
}

fn send_error_text(error: &SendError) -> String {
    let code = match error {
        SendError::Connect(error) => error.net_error().code(),
        SendError::Net(error) => error.code() as i32,
        SendError::Transport(_) => cdp::ERR_FAILED,
    };
    cdp::error_text(code)
}

async fn connect_once(
    egress: &SocksConnector<TrackedRelay>,
    retained: &RetainedConnections,
    relay: SocketAddr,
    destination: Destination,
    log: &NetLog,
) -> Result<Connected<Tunnel<TrackedStream>>, ConnectError> {
    netlog::connect_begin(log, relay, SourceType::SocksConnectJob);
    let mut guard = PlainConnectGuard { log, retained, prior_connections: retained.len(), complete: false };
    match egress.connect(&destination).await {
        Ok(stream) => {
            netlog::connect_transport_complete(log, SourceType::SocksConnectJob);
            netlog::connect_job_end(log, SourceType::SocksConnectJob);
            guard.complete = true;
            Ok(Connected { stream, liveness: Arc::new(TestLiveness), verdict: Arc::new(ConnectionVerdict::default()) })
        }
        Err(error) => {
            netlog::connect_failed(log, SourceType::SocksConnectJob, &error);
            guard.complete = true;
            Err(error)
        }
    }
}

struct PlainConnectGuard<'a> {
    log: &'a NetLog,
    retained: &'a RetainedConnections,
    prior_connections: usize,
    complete: bool,
}

impl Drop for PlainConnectGuard<'_> {
    fn drop(&mut self) {
        if !self.complete {
            netlog::connect_transport_cancelled(self.log, SourceType::SocksConnectJob, self.retained.len() > self.prior_connections);
            netlog::connect_job_end(self.log, SourceType::SocksConnectJob);
        }
    }
}

fn fetch_prepared_traced(
    relay: SocketAddr,
    counter: Arc<ConnectionCounter>,
    request: &PreparedRequest,
    log: &NetLog,
    cdp: &Cdp,
) -> Result<Fetched, SendError> {
    let executor = smol::LocalExecutor::new();
    let retained = RetainedConnections::default();
    let egress = egress(relay, counter, &retained);
    smol::block_on(executor.run(async {
        let tasks: Rc<RefCell<Vec<Task<()>>>> = Rc::new(RefCell::new(Vec::new()));
        let handles = tasks.clone();
        let exec = &executor;
        let spawn = move |future: Pin<Box<dyn Future<Output = ()>>>| {
            let task = exec.spawn(future);
            handles.borrow_mut().push(task);
        };
        let outcome = fetch_prepared_events(&egress, &retained, relay, request, log, cdp, &spawn, None, content_decoding::BodyMode::Raw, None).await;
        retained.release();
        tasks.borrow_mut().clear();
        outcome.map(|response| Fetched { status: response.status, body: response.body })
    }))
}

#[derive(Debug)]
pub struct FetchCancellation {
    pub outcome: &'static str,
    pub body_seen: usize,
}

#[derive(Clone, Copy)]
struct ChunkSignal<'a> {
    first: &'a AsyncSender<()>,
    progress: &'a AtomicUsize,
}

pub fn fetch_prepared_cancelled(
    relay: SocketAddr,
    counter: Arc<ConnectionCounter>,
    request: &PreparedRequest,
    log: &NetLog,
) -> FetchCancellation {
    let (first_chunk_tx, first_chunk_rx) = channel::bounded(1);
    let (cancel_trigger, deadline) = Deadline::controlled();
    let executor = smol::LocalExecutor::new();
    let retained = RetainedConnections::default();
    let egress = egress(relay, counter, &retained);
    let body_seen = Arc::new(AtomicUsize::new(0));
    let outcome = smol::block_on(executor.run(async {
        let tasks: Rc<RefCell<Vec<Task<()>>>> = Rc::new(RefCell::new(Vec::new()));
        let handles = tasks.clone();
        let exec = &executor;
        let spawn = move |future: Pin<Box<dyn Future<Output = ()>>>| {
            let task = exec.spawn(future);
            handles.borrow_mut().push(task);
        };
        let cdp = Cdp::disabled();
        let progress = body_seen.as_ref();
        let fetch = async {
            match fetch_prepared_events(&egress, &retained, relay, request, log, &cdp, &spawn, Some(ChunkSignal { first: &first_chunk_tx, progress }), content_decoding::BodyMode::Raw, None).await {
                Ok(_) => "complete",
                Err(_) => "failed",
            }
        };
        let cancel = async {
            let _ = deadline.wait().await;
            "canceled"
        };
        let arm = async {
            let _ = first_chunk_rx.recv().await;
            cancel_trigger.fire(TRIGGER_ELAPSED).expect("the controlled trigger is live");
        };
        let (outcome, ()) = smol::future::zip(smol::future::or(fetch, cancel), arm).await;
        retained.release();
        tasks.borrow_mut().clear();
        outcome
    }));
    FetchCancellation { outcome, body_seen: body_seen.load(Ordering::SeqCst) }
}

async fn fetch_prepared_events(
    egress: &SocksConnector<TrackedRelay>,
    retained: &RetainedConnections,
    relay: SocketAddr,
    request: &PreparedRequest,
    log: &NetLog,
    cdp: &Cdp,
    spawn: &dyn Fn(Pin<Box<dyn Future<Output = ()>>>),
    signal: Option<ChunkSignal<'_>>,
    mode: content_decoding::BodyMode,
    head_gate: Option<&resource_fetch::ResponseHeadGate<'_>>,
) -> Result<NetworkResponse, SendError> {
    netlog::proxy_resolution(log, relay);
    let mut first = match connect_once(egress, retained, relay, request.destination(), log).await {
        Ok(connected) => Some(connected),
        Err(error) => {
            cdp.loading_failed(&cdp::error_text(error.net_error().code()), false);
            return Err(SendError::Connect(error));
        }
    };
    let dial = move |destination| {
        let first = first.take();
        async move {
            match first {
                Some(connected) => Ok(connected),
                None => connect_once(egress, retained, relay, destination, log).await,
            }
        }
    };
    let wire = request.wire_bytes();
    netlog::request_body(log, &wire);
    netlog::request_sent(log, &wire);
    log.begin(SourceType::UrlRequest, 1, "HTTP_TRANSACTION_READ_HEADERS");
    let mut response = match client::send(request, dial, spawn).await {
        Ok(response) => response,
        Err(error) => {
            cdp.loading_failed(&send_error_text(&error), false);
            return Err(error);
        }
    };
    netlog::response_headers(log, &response.headers);
    log.end(SourceType::UrlRequest, 1, "HTTP_TRANSACTION_READ_HEADERS");
    let status = response.headers.response_code();
    let mut repair_prefix = false;
    if let Some(gate) = head_gate {
        let headers = response.headers.header_lines();
        let (protocol, reason) = resource_fetch::http1_response_identity(&response.headers, None);
        match gate(status, &headers, &protocol, &reason).resolve().await {
            resource_fetch::HeadAction::Read => {}
            resource_fetch::HeadAction::ReadAvailable => {
                response.read_available_body(crate::download::REFUSED_BODY_READ_WINDOW);
                repair_prefix = true;
            }
            resource_fetch::HeadAction::Finish => return Ok(NetworkResponse::head_only(status, &headers)),
            resource_fetch::HeadAction::Reject => return Err(SendError::Net(http1::net_error::NetError::Failed)),
        }
    }
    let plan = cdp.type_plan(request.path_for_request(), status, &response.headers.header_lines());
    let mut sniffed = mime_sniffing::SniffedBody::read(plan, async || response.next_chunk().await).await;
    cdp.set_empty_body(sniffed.empty);
    match cdp.http1_head_decision(&response.headers, &sniffed.mime, None).await {
        resource_fetch::HeadAction::Read => {}
        resource_fetch::HeadAction::ReadAvailable => {
            response.read_available_body(crate::download::REFUSED_BODY_READ_WINDOW.saturating_sub(sniffed.held_bytes()));
            repair_prefix = cdp.transports_cache_repair();
        }
        resource_fetch::HeadAction::Finish => return Ok(NetworkResponse::head_only(status, &response.headers.header_lines())),
        resource_fetch::HeadAction::Reject => return Err(SendError::Net(http1::net_error::NetError::Failed)),
    }
    let mut body = Vec::new();
    let mut transferred = 0;
    let mut signalled = false;
    loop {
        log.begin(SourceType::UrlRequest, 1, "HTTP_TRANSACTION_READ_BODY");
        let next = sniffed.next(async || response.next_chunk().await).await;
        log.end(SourceType::UrlRequest, 1, "HTTP_TRANSACTION_READ_BODY");
        match next {
            Some(Ok(chunk)) => {
                transferred += chunk.len();
                cdp.receive_chunk(&chunk, &mut body).await?;
                if let Some(ChunkSignal { first, progress }) = signal {
                    progress.store(body.len(), Ordering::SeqCst);
                    if !signalled {
                        signalled = true;
                        let _ = first.try_send(());
                    }
                }
            }
            Some(Err(error)) => {
                if matches!(error, SendError::Net(http1::net_error::NetError::ConnectionAborted))
                    && repair_prefix {
                    return Ok(NetworkResponse::with_body(status, &response.headers.header_lines(), body));
                }
                if matches!(error, SendError::Net(http1::net_error::NetError::ContentLengthMismatch))
                    && !response.headers.has_header(b"content-encoding") {
                    cdp.preserve_truncated_body(status, body);
                }
                cdp.loading_failed(&send_error_text(&error), false);
                return Err(error);
            }
            None => break,
        }
    }
    let encoded_length = cdp::encoded_data_length(&response.headers, transferred);
    let body = match cdp.decode_body(mode, status, &response.headers.header_lines(), body).await {
        Ok(body) => body,
        Err(()) => {
            let error = SendError::Net(http1::net_error::NetError::ContentDecodingFailed);
            cdp.loading_failed(&send_error_text(&error), false);
            return Err(error);
        }
    };
    cdp.finish_download().await;
    cdp.body_finished(encoded_length, &response.headers.header_lines(), &body);
    let headers = response.headers.header_lines().into_iter().map(|(name, value)| (name.to_vec(), value.to_vec())).collect();
    Ok(NetworkResponse { status, headers, body })
}

fn close_inbox<T>(inbox: &smol::channel::Receiver<T>) {
    inbox.close();
    while inbox.try_recv().is_ok() {}
}
