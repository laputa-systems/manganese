use std::cell::RefCell;
use std::future::Future;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener as StdTcpListener, TcpStream as StdTcpStream};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self as sync_channel, Receiver as SyncReceiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::thread::JoinHandle;
use std::time::Duration;

use devtools_endpoint::endpoint::Endpoint;
use devtools_endpoint::handler::ProtocolSource;
use devtools_endpoint::launch;
use devtools_endpoint::registry::SequenceIds;
use futures_io::{AsyncRead, AsyncWrite};
use h12tiny_core::runtime::AsyncIoTimer;
use http1::client::{self, Connected, PreparedRequest, SendError};
use http1::request::{CacheLoad, RequestInfo, UploadBody};
use http1::request_url::RequestUrl;
use http1::response_reader::ConnectionVerdict;
use http1::stream_parser::SocketLiveness;
use runtime::Deadline;
use smol::channel::{self, Sender as AsyncSender};
use smol::net::TcpStream as AsyncTcpStream;
use smol::{Async, Task};
use socks_egress::{ConnectError, Destination, RelayDialer, SocksConnector, Tunnel};

mod https;
pub use https::{
    CancellableHttpsRequest, Closing, Credential, FetchError, FormSource, HTTPS_URL, H2Cancellation, H2Observations, HttpsCancellation, HttpsDialError, HttpsFetch, HttpsOrigin, HttpsPost, NetworkResponse, HttpsResponseFetch, HttpsStreamedRequest, InvalidForm, OriginScript, Phase,
    Presented, ROOT, RedirectFailure, StreamingUploadFailure, TlsObservations, Versions, cancel_h2, cancel_https, cancel_https_traced, fixture_tls, https_fetch, https_fetch_through,
    https_fetch_through_logged, https_fetch_through_traced, https_navigate_through_traced, https_post_through_traced, https_request_cancellable, https_streamed_request_through_traced, rsa_fixture_tls,
};

mod cdp;
pub use cdp::Cdp;

mod adblock_seed;
mod http_auth;
mod content_decoding;
mod document_cache;
mod event_stream;
mod http_allowance;
mod download;
mod download_checkpoints;
mod download_resume;
mod download_type;
#[doc(inline)]
pub use download_resume::DownloadResumeError;
mod local_storage;

mod netlog;
pub use netlog::{NetLog, Param, SourceType};

mod navigation;
pub mod network_role;
mod network_trace;
mod process_documents;
mod resource_fetch;
mod transport_security;
pub use resource_fetch::{CorsRequest, CorsResourceError, CorsResponse, ResourceCookieAccess, ResourceMode, ResourceRedirectMode, ResourceResponse, fetch_cors_resource};
#[doc(inline)]
pub use event_stream::{EventSourceClose, EventSourceCredentials, EventSourceEvent, EventSourceRequest, EventSourceStream};
pub use navigation::{DocumentResourceError, DocumentResourceRequest, NavigationCompletion, NavigationProfile, NavigationService};

const WITNESS_URL: &str = "http://manganese.invalid:8123/witness";
const FULL_BODY_LEN: usize = 64;
const PARTIAL_BODY: &[u8] = b"partial-body";
const MAX_RETAINED_CONNECTIONS: usize = 8;
pub(crate) const RELAY_POLL_INTERVAL: Duration = Duration::from_millis(50);
pub(crate) const OBSERVATION_TIMEOUT: Duration = Duration::from_millis(2000);
pub(crate) const TRIGGER_ELAPSED: Duration = Duration::from_millis(9);
const CONTENT_TYPE_ALERT: u8 = 21;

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
    inner: AsyncTcpStream,
    _guard: ConnectionGuard,
}

impl AsyncRead for TrackedStream {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut [u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for TrackedStream {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_close(cx)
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

#[derive(Debug, Default)]
pub struct RelayObservations {
    pub handshake: AtomicBool,
    pub request_seen: AtomicBool,
    pub peer_closed: AtomicBool,
    pub server_closed: AtomicBool,
    pub timed_out: AtomicBool,
    pub connect_address_type: Mutex<Option<u8>>,
    pub connect_target: Mutex<String>,
    pub request: Mutex<String>,
    pub request_bytes: Mutex<Vec<u8>>,
    pub tls: TlsObservations,
    pub h2: H2Observations,
}

#[derive(Debug)]
pub enum RelayMode {
    RejectConnect,
    Complete(Vec<u8>),
    Capture {
        response: Vec<u8>,
    },
    Replay {
        response: Vec<u8>,
        hold_open: bool,
    },
    Stall {
        request_seen: AsyncSender<()>,
        release: SyncReceiver<()>,
        observed: AsyncSender<()>,
    },
    StallHandshake {
        greeting_seen: AsyncSender<()>,
        observed: AsyncSender<()>,
    },
    Https(HttpsOrigin),
    /// Serves one HTTPS origin script per successive SOCKS connection.
    HttpsSequence(Vec<HttpsOrigin>),
    /// Serves the supplied HTTPS origins on independently owned connections.
    HttpsConcurrent(Vec<HttpsOrigin>),
    /// Serves one script per accepted tunnel, with independent tunnel workers.
    Concurrent(Vec<RelayMode>),
    Forward(SocketAddr),
}

#[derive(Debug)]
pub struct Relay {
    address: SocketAddr,
    stop: Arc<AtomicBool>,
    stop_signal: SyncSender<()>,
    thread: Option<JoinHandle<()>>,
    observations: Arc<RelayObservations>,
    counter: Arc<ConnectionCounter>,
}

impl Relay {
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    pub fn observations(&self) -> &Arc<RelayObservations> {
        &self.observations
    }

    pub fn counter(&self) -> &Arc<ConnectionCounter> {
        &self.counter
    }

    pub fn has_live_child(&self) -> bool {
        self.thread.is_some()
    }

    pub fn stop_and_join(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.stop_signal.try_send(());
        if let Some(thread) = self.thread.take() {
            if thread.join().is_err() {
                eprintln!("relay stub panicked during cleanup");
            }
        }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}

pub fn spawn_relay(mode: RelayMode) -> Relay {
    let listener = StdTcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).expect("the relay binds loopback");
    let address = listener.local_addr().expect("the relay has an address");
    let stop = Arc::new(AtomicBool::new(false));
    let (stop_signal, stop_rx) = sync_channel::sync_channel(1);
    let observations = Arc::new(RelayObservations::default());
    let counter = Arc::new(ConnectionCounter::default());
    let thread_stop = stop.clone();
    let thread_observations = observations.clone();
    let thread = std::thread::Builder::new()
        .name("socks5-relay-stub".into())
        .spawn(move || relay_loop(listener, thread_stop, stop_rx, mode, thread_observations))
        .expect("the relay thread starts");
    Relay { address, stop, stop_signal, thread: Some(thread), observations, counter }
}

const MAX_CONCURRENT_RELAY_TUNNELS: usize = 34;

fn relay_loop(
    listener: StdTcpListener,
    stop: Arc<AtomicBool>,
    stop_rx: SyncReceiver<()>,
    mode: RelayMode,
    observations: Arc<RelayObservations>,
) {
    match mode {
        RelayMode::HttpsConcurrent(origins) => {
            assert!(origins.len() <= MAX_CONCURRENT_RELAY_TUNNELS, "too many concurrent fixture origins");
            return concurrent_relay(listener, stop, stop_rx, origins.into_iter().map(RelayMode::Https), observations);
        }
        RelayMode::Concurrent(modes) => {
            assert!(modes.len() <= MAX_CONCURRENT_RELAY_TUNNELS, "too many concurrent fixture origins");
            return concurrent_relay(listener, stop, stop_rx, modes.into_iter(), observations);
        }
        RelayMode::Forward(target) => {
            return concurrent_relay(listener, stop, stop_rx, std::iter::repeat_with(|| RelayMode::Forward(target)), observations);
        }
        _ => {}
    }
    listener.set_nonblocking(true).expect("the relay accept loop is nonblocking");
    let mut connection_index = 0;
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((mut stream, _)) => {
                handle_connection(&mut stream, &mode, connection_index, &observations, &stop);
                connection_index += 1;
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                match stop_rx.recv_timeout(RELAY_POLL_INTERVAL) {
                    Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
                    Err(RecvTimeoutError::Timeout) => {}
                }
            }
            Err(error) => panic!("relay accept failed: {error}"),
        }
    }
}

fn concurrent_relay(
    listener: StdTcpListener, stop: Arc<AtomicBool>, stop_rx: SyncReceiver<()>,
    mut modes: impl Iterator<Item = RelayMode>, observations: Arc<RelayObservations>,
) {
    struct StopOnExit(Arc<AtomicBool>);
    impl Drop for StopOnExit {
        fn drop(&mut self) { self.0.store(true, Ordering::SeqCst); }
    }
    listener.set_nonblocking(true).expect("the relay accept loop is nonblocking");
    std::thread::scope(|scope| {
        let _shutdown = StopOnExit(Arc::clone(&stop));
        let mut workers: Vec<std::thread::ScopedJoinHandle<'_, ()>> = Vec::new();
        while !stop.load(Ordering::SeqCst) {
            while let Some(index) = workers.iter().position(|worker| worker.is_finished()) {
                workers.swap_remove(index).join().expect("a concurrent relay worker completes");
            }
            if workers.len() < MAX_CONCURRENT_RELAY_TUNNELS {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let Some(mode) = modes.next() else { break };
                        let stop = Arc::clone(&stop);
                        let observations = Arc::clone(&observations);
                        workers.push(scope.spawn(move || {
                            handle_connection(&mut stream, &mode, 0, &observations, &stop);
                        }));
                        continue;
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                    Err(error) => panic!("relay accept failed: {error}"),
                }
            }
            match stop_rx.recv_timeout(RELAY_POLL_INTERVAL) {
                Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    });
}

fn handle_connection(stream: &mut StdTcpStream, mode: &RelayMode, connection_index: usize, observations: &RelayObservations, stop: &AtomicBool) {
    stream.set_read_timeout(Some(Duration::from_millis(1000))).expect("a bounded relay read");
    let mut greeting = [0u8; 2];
    stream.read_exact(&mut greeting).expect("a SOCKS greeting");
    assert_eq!(greeting[0], 5, "SOCKS5 greeting");
    let mut methods = vec![0u8; greeting[1] as usize];
    stream.read_exact(&mut methods).expect("SOCKS methods");
    if let RelayMode::StallHandshake { greeting_seen, observed } = mode {
        let _ = greeting_seen.try_send(());
        observe_client_close(stream, observations);
        let _ = observed.try_send(());
        return;
    }
    stream.write_all(&[5, 0]).expect("no-authentication method");

    let mut request_head = [0u8; 4];
    stream.read_exact(&mut request_head).expect("a SOCKS CONNECT request");
    assert_eq!(&request_head[..3], &[5, 1, 0], "SOCKS5 CONNECT");
    *observations.connect_address_type.lock().expect("address type lock") = Some(request_head[3]);
    let (host, port) = match request_head[3] {
        1 => {
            let mut octets = [0u8; 4];
            stream.read_exact(&mut octets).expect("an IPv4 target");
            (format!("{}.{}.{}.{}", octets[0], octets[1], octets[2], octets[3]), read_port(stream))
        }
        3 => {
            let mut length = [0u8; 1];
            stream.read_exact(&mut length).expect("a domain length");
            let mut name = vec![0u8; length[0] as usize];
            stream.read_exact(&mut name).expect("a domain target");
            (String::from_utf8(name).expect("an ASCII target"), read_port(stream))
        }
        other => panic!("unsupported SOCKS address type {other}"),
    };
    *observations.connect_target.lock().expect("target lock") = format!("{host}:{port}");
    if matches!(mode, RelayMode::RejectConnect) {
        stream.write_all(&[5, 2, 0, 1, 0, 0, 0, 0, 0, 0]).expect("a SOCKS rejection reply");
        observe_client_close(stream, observations);
        return;
    }
    stream.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).expect("a SOCKS success reply");
    observations.handshake.store(true, Ordering::SeqCst);
    match mode {
        RelayMode::Https(origin) => {
            https::serve(stream, origin, observations, stop);
            return;
        }
        RelayMode::HttpsSequence(origins) => {
            if let Some(origin) = origins.get(connection_index) {
                https::serve(stream, origin, observations, stop);
            }
            return;
        }
        _ => {}
    }
    if let RelayMode::Forward(target) = mode {
        forward(stream, *target, observations, stop);
        return;
    }
    if let RelayMode::Capture { response } = mode {
        let captured = read_http_request(stream);
        *observations.request_bytes.lock().expect("request bytes lock") = captured;
        observations.request_seen.store(true, Ordering::SeqCst);
        stream.write_all(response).expect("the scripted response");
        stream.flush().expect("a flushed response");
        observations.server_closed.store(true, Ordering::SeqCst);
        return;
    }
    if let RelayMode::Replay { response, hold_open } = mode {
        let captured = read_http_request(stream);
        *observations.request_bytes.lock().expect("request bytes lock") = captured;
        observations.request_seen.store(true, Ordering::SeqCst);
        stream.write_all(response).expect("the replayed response");
        stream.flush().expect("a replayed response");
        observations.server_closed.store(true, Ordering::SeqCst);
        while *hold_open && !stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(10));
        }
        return;
    }

    let mut buffer = [0u8; 4096];
    let read = stream.read(&mut buffer).expect("an HTTP request through the relay");
    assert_ne!(read, 0, "the client sends a request");
    *observations.request.lock().expect("request lock") = String::from_utf8_lossy(&buffer[..read]).into_owned();
    observations.request_seen.store(true, Ordering::SeqCst);

    match mode {
        RelayMode::Complete(body) => {
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            stream.write_all(head.as_bytes()).expect("response headers");
            stream.write_all(body).expect("response body");
            stream.flush().expect("a flushed response");
            observations.server_closed.store(true, Ordering::SeqCst);
        }
        RelayMode::Stall { request_seen, release, observed } => {
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {FULL_BODY_LEN}\r\nConnection: close\r\n\r\n");
            stream.write_all(head.as_bytes()).expect("response headers");
            stream.write_all(PARTIAL_BODY).expect("a partial response body");
            stream.flush().expect("a flushed partial response");
            let _ = request_seen.try_send(());
            while !stop.load(Ordering::SeqCst) {
                match release.recv_timeout(RELAY_POLL_INTERVAL) {
                    Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
                    Err(RecvTimeoutError::Timeout) => {}
                }
            }
            observe_client_close(stream, observations);
            let _ = observed.try_send(());
        }
        RelayMode::RejectConnect => unreachable!("the CONNECT was rejected above"),
        RelayMode::StallHandshake { .. } => unreachable!("the handshake stall answered no greeting"),
        RelayMode::Https(_) | RelayMode::HttpsSequence(_) | RelayMode::HttpsConcurrent(_) => unreachable!("the HTTPS origin served the tunnel"),
        RelayMode::Concurrent(_) => unreachable!("the relay selected the tunnel script before accepting"),
        RelayMode::Forward(_) => unreachable!("the forwarding origin served the tunnel"),
        RelayMode::Capture { .. } => unreachable!("the capture mode answered above"),
        RelayMode::Replay { .. } => unreachable!("the replay mode answered above"),
    }
}

fn forward(
    stream: &mut StdTcpStream,
    target: SocketAddr,
    observations: &RelayObservations,
    stop: &AtomicBool,
) {
    let Ok(mut upstream) = StdTcpStream::connect(target) else {
        observations.peer_closed.store(true, Ordering::SeqCst);
        return;
    };
    upstream
        .set_read_timeout(Some(Duration::from_millis(1000)))
        .expect("a bounded forwarding read");

    let Ok(mut client_read) = stream.try_clone() else {
        return;
    };
    let mut first = [0u8; 1];
    let Ok(1) = client_read.peek(&mut first) else { return; };
    if first[0] == 22 {
        let Ok(hello) = https::read_record(&mut client_read) else {
            return;
        };
        *observations.tls.client_hello.lock().expect("hello lock") = hello.clone();
        if upstream.write_all(&hello).is_err() {
            return;
        }

        let Ok(answer) = https::read_record(&mut upstream) else {
            return;
        };
        *observations.tls.negotiated_suite.lock().expect("suite lock") = server_hello_suite(&answer);
        if stream.write_all(&answer).is_err() {
            return;
        }
    }

    let (Ok(mut upstream_read), Ok(mut upstream_write), Ok(mut client_write)) = (
        upstream.try_clone(),
        upstream.try_clone(),
        stream.try_clone(),
    ) else {
        return;
    };

    std::thread::scope(|scope| {
        scope.spawn(|| splice(&mut client_read, &mut upstream_write, stop));
        splice(&mut upstream_read, &mut client_write, stop);
    });
}

fn splice(source: &mut StdTcpStream, sink: &mut StdTcpStream, stop: &AtomicBool) {
    let mut buffer = [0u8; 4096];
    while !stop.load(Ordering::SeqCst) {
        match source.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                if sink
                    .write_all(&buffer[..read])
                    .and_then(|()| sink.flush())
                    .is_err()
                {
                    break;
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) => {}
            Err(_) => break,
        }
    }

    let _ = sink.shutdown(std::net::Shutdown::Write);
}

fn server_hello_suite(record: &[u8]) -> Option<u16> {
    const RECORD_HEADER: usize = 5;
    const HANDSHAKE_HEADER: usize = 4;
    const SERVER_HELLO_PREFIX: usize = 2 + 32;
    const CONTENT_TYPE_HANDSHAKE: u8 = 22;
    const HANDSHAKE_TYPE_SERVER_HELLO: u8 = 2;

    if record.get(..RECORD_HEADER)?[0] != CONTENT_TYPE_HANDSHAKE
        || *record.get(RECORD_HEADER)? != HANDSHAKE_TYPE_SERVER_HELLO
    {
        return None;
    }

    let session_id_len_at = RECORD_HEADER + HANDSHAKE_HEADER + SERVER_HELLO_PREFIX;
    let suite_at = session_id_len_at + 1 + usize::from(*record.get(session_id_len_at)?);
    let suite = record.get(suite_at..suite_at + 2)?;
    Some(u16::from_be_bytes([suite[0], suite[1]]))
}

fn read_http_request(stream: &mut StdTcpStream) -> Vec<u8> {
    let mut captured = Vec::new();
    let mut buffer = [0u8; 4096];
    let mut head_end = None;
    loop {
        if let Some(end) = head_end
            && request_complete(&captured[..end], &captured[end..])
        {
            break;
        }
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                captured.extend_from_slice(&buffer[..read]);
                if head_end.is_none() {
                    head_end = captured.windows(4).position(|window| window == b"\r\n\r\n").map(|at| at + 4);
                }
            }
            Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => break,
            Err(error) => panic!("the relay reading a request failed: {error}"),
        }
    }
    captured
}

fn request_complete(head: &[u8], body: &[u8]) -> bool {
    if transfer_encoding_chunked(head) {
        return chunked_body_complete(body);
    }
    match content_length(head) {
        Some(length) => body.len() >= length,
        None => true,
    }
}

fn header_value<'a>(head: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    head.split(|byte| *byte == b'\n')
        .filter_map(|line| line.strip_suffix(b"\r"))
        .find_map(|line| {
            let (field, value) = line.split_once(|byte| *byte == b':')?;
            field.eq_ignore_ascii_case(name).then(|| trim_bytes(value))
        })
}

fn trim_bytes(mut value: &[u8]) -> &[u8] {
    while let [first, rest @ ..] = value
        && (*first == b' ' || *first == b'\t')
    {
        value = rest;
    }
    while let [rest @ .., last] = value
        && (*last == b' ' || *last == b'\t')
    {
        value = rest;
    }
    value
}

fn content_length(head: &[u8]) -> Option<usize> {
    std::str::from_utf8(header_value(head, b"Content-Length")?).ok()?.trim().parse().ok()
}

fn transfer_encoding_chunked(head: &[u8]) -> bool {
    header_value(head, b"Transfer-Encoding").is_some_and(|value| value.eq_ignore_ascii_case(b"chunked"))
}

fn chunked_body_complete(mut body: &[u8]) -> bool {
    loop {
        let Some(line_end) = body.windows(2).position(|window| window == b"\r\n") else {
            return false;
        };
        let size_field = body[..line_end].split(|byte| *byte == b';').next().unwrap_or_default();
        let Ok(text) = std::str::from_utf8(size_field) else {
            return false;
        };
        let Ok(size) = usize::from_str_radix(text.trim(), 16) else {
            return false;
        };
        body = &body[line_end + 2..];
        if size == 0 {
            return body.starts_with(b"\r\n");
        }
        if body.len() < size + 2 {
            return false;
        }
        body = &body[size + 2..];
    }
}

pub(crate) fn observe_client_close(stream: &mut StdTcpStream, observations: &RelayObservations) {
    let mut buffer = Vec::new();
    loop {
        let mut chunk = [0u8; 4096];
        match stream.read(&mut chunk) {
            Ok(0) => {
                observations.peer_closed.store(true, Ordering::SeqCst);
                return;
            }
            Ok(count) => {
                buffer.extend_from_slice(&chunk[..count]);
                while buffer.len() >= 5 {
                    let size = 5 + usize::from(u16::from_be_bytes([buffer[3], buffer[4]]));
                    if buffer.len() < size {
                        break;
                    }
                    if buffer[0] == CONTENT_TYPE_ALERT && size >= 7 {
                        *observations.tls.client_alert.lock().expect("alert lock") = Some(rustls::error::AlertDescription(buffer[6]));
                    }
                    buffer.drain(..size);
                }
            }
            Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                observations.timed_out.store(true, Ordering::SeqCst);
                return;
            }
            Err(_) => {
                observations.peer_closed.store(true, Ordering::SeqCst);
                return;
            }
        }
    }
}

fn read_port(stream: &mut StdTcpStream) -> u16 {
    let mut port = [0u8; 2];
    stream.read_exact(&mut port).expect("a target port");
    u16::from_be_bytes(port)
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
            let stream = Async::<StdTcpStream>::connect(relay).await?;
            retained.retain(stream.get_ref());
            Ok(TrackedStream { inner: AsyncTcpStream::from(stream), _guard: ConnectionGuard::new(counter) })
        })
    }
}

pub(crate) fn egress(relay: SocketAddr, counter: Arc<ConnectionCounter>, retained: &RetainedConnections) -> SocksConnector<TrackedRelay> {
    SocksConnector::new(relay, TrackedRelay { counter, retained: retained.clone() }, Arc::new(AsyncIoTimer))
}

async fn dial(egress: &SocksConnector<TrackedRelay>, destination: Destination) -> Result<Connected<Tunnel<TrackedStream>>, ConnectError> {
    let stream = egress.connect(&destination).await?;
    Ok(Connected { stream, liveness: Arc::new(TestLiveness), verdict: Arc::new(ConnectionVerdict::default()) })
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

fn navigation_request_info(url: &str) -> RequestInfo {
    const NAVIGATION_ACCEPT: &[u8] = b"text/html,application/xhtml+xml,application/xml;q=0.9,image/jxl,image/avif,image/webp,image/apng,*/*;q=0.8,application/signed-exchange;v=b3;q=0.7";
    const CLIENT_HINTS: &[(&[u8], &[u8])] = &[
        (b"sec-ch-ua", br#""Not:A-Brand";v="8", "Chromium";v="156""#),
        (b"sec-ch-ua-mobile", b"?0"),
        (b"sec-ch-ua-platform", br#""Linux""#),
    ];
    const FETCH_METADATA: &[(&[u8], &[u8])] = &[
        (b"Sec-Fetch-Site", b"none"),
        (b"Sec-Fetch-Mode", b"navigate"),
        (b"Sec-Fetch-User", b"?1"),
        (b"Sec-Fetch-Dest", b"document"),
    ];

    let url = RequestUrl::parse(url).expect("a canonical request URL");
    let user_agent = devtools_endpoint::launch::HEADLESS_USER_AGENT.as_bytes();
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
    if trustworthy {
        headers.extend_from_slice(FETCH_METADATA);
    }
    RequestInfo {
        url,
        method: b"GET".to_vec(),
        cache_load: CacheLoad::Normal,
        upload: UploadBody::None,
        caller_headers: headers.iter().map(|(name, value)| (name.to_vec(), value.to_vec())).collect(),
        referrer: None,
        user_agent: user_agent.to_vec(),
        accept_language: b"en-US,en;q=0.9".to_vec(),
        cookie_line: Vec::new(),
    }
}

pub(crate) fn make_request(url: &str) -> PreparedRequest {
    PreparedRequest::new(&navigation_request_info(url)).expect("the request builds")
}

pub fn fetch(relay: &Relay) -> Vec<u8> {
    fetch_through(relay.address(), relay.counter().clone(), WITNESS_URL).expect("the accepted client completes the fetch")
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
        let authorized = cdp.document_request(url, &mut info, &mut request).await?;
        let cache = cache.filter(|_| !authorized && !cdp.intercepts_authentication());
        let pending = match crate::document_cache::lookup(cache, url, &mut info, &mut request, cdp).await {
            crate::document_cache::Lookup::Hit(response) => return Ok(response),
            crate::document_cache::Lookup::Reading(reader) => return reader.receive(cdp).await,
            crate::document_cache::Lookup::Fetch(pending) => pending,
            crate::document_cache::Lookup::Repair(repair) => {
                let result = repair.deliver(&info, cdp, |info| {
                    let (egress, retained, spawn) = (&egress, &retained, &spawn);
                    async move {
                        let request = PreparedRequest::new(&info).map_err(|_| FetchError::InvalidTarget)?;
                        let private = Cdp::recording_identity();
                        let response = fetch_prepared_events(egress, retained, relay, &request, log, &private, spawn, None, mode, None).await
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
        if result.is_ok() && cdp.has_auth_retry() { guard.disarm(); }
        match (result, pending) {
            (Ok(response), Some(write)) => Ok(write.finish(response, cdp.take_encoded_body(), cdp)),
            (Err(error), Some(write)) => {
                if let Some(body) = cdp.take_truncated_body() { write.store_truncated(body); }
                Err(error)
            }
            (result, None) => result,
        }
    }).await
}

#[cfg(test)]
mod http_navigation_test {
    use super::*;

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
    if let Some(gate) = head_gate {
        let headers = response.headers.header_lines();
        match gate(status, &headers).resolve().await {
            resource_fetch::HeadAction::Read => {}
            resource_fetch::HeadAction::Finish => return Ok(NetworkResponse::head_only(status, &headers)),
            resource_fetch::HeadAction::Reject => return Err(SendError::Net(http1::net_error::NetError::Failed)),
        }
    }
    match cdp.http1_head_decision(&response.headers).await {
        resource_fetch::HeadAction::Read => {}
        resource_fetch::HeadAction::Finish => return Ok(NetworkResponse::head_only(status, &response.headers.header_lines())),
        resource_fetch::HeadAction::Reject => return Err(SendError::Net(http1::net_error::NetError::Failed)),
    }
    let mut body = Vec::new();
    let mut transferred = 0;
    let mut signalled = false;
    loop {
        log.begin(SourceType::UrlRequest, 1, "HTTP_TRANSACTION_READ_BODY");
        let next = response.next_chunk().await;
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

pub fn endpoint() -> Endpoint {
    let mut config = launch::config();
    config.protocol = ProtocolSource::Bytes(Vec::new());
    Endpoint::start(
        SocketAddr::from(([127, 0, 0, 1], 0)),
        config,
        launch::registry(Box::new(SequenceIds::new())),
    )
    .expect("the DevTools endpoint starts")
}

#[derive(Debug)]
pub struct CancellationWiring {
    pub propagate: bool,
    pub cleanup: bool,
}

#[derive(Debug)]
pub struct CancellationObservation {
    pub outcome: &'static str,
    pub body_len: usize,
    pub active_connections: usize,
    pub retained_connections: usize,
    pub peer_closed: bool,
    pub relay_timed_out: bool,
    pub request_seen: bool,
}

#[derive(Debug)]
pub struct HandshakeCancellation {
    pub outcome: &'static str,
    pub active_connections: usize,
    pub retained_connections: usize,
    pub peer_closed: bool,
    pub relay_timed_out: bool,
}

pub fn cancel_during_handshake() -> HandshakeCancellation {
    let (greeting_tx, greeting_rx) = channel::bounded(1);
    let (observed_tx, observed_rx) = channel::bounded(1);
    let (cancel_trigger, deadline) = Deadline::controlled();
    let mut relay = spawn_relay(RelayMode::StallHandshake { greeting_seen: greeting_tx, observed: observed_tx });
    let counter = relay.counter().clone();
    let retained = RetainedConnections::default();
    let egress = egress(relay.address(), counter.clone(), &retained);
    let executor = smol::LocalExecutor::new();
    let request = make_request(WITNESS_URL);
    let (outcome, active, retained_count) = smol::block_on(executor.run(async {
        let spawn = |future: Pin<Box<dyn Future<Output = ()>>>| executor.spawn(future).detach();
        let fetch = async {
            match client::send(&request, |destination| dial(&egress, destination), &spawn).await {
                Ok(_) => "complete",
                Err(_) => "failed",
            }
        };
        let cancel = async {
            let _ = deadline.wait().await;
            "canceled"
        };
        let arm = async {
            let _ = greeting_rx.recv().await;
            cancel_trigger.fire(TRIGGER_ELAPSED).expect("the controlled trigger is live");
        };
        let (outcome, ()) = smol::future::zip(smol::future::or(fetch, cancel), arm).await;
        retained.release();
        let observed = smol::future::or(
            async { observed_rx.recv().await.is_ok() },
            async {
                smol::Timer::after(OBSERVATION_TIMEOUT).await;
                false
            },
        )
        .await;
        assert!(observed, "the relay completed its final read within the bound");
        (outcome, counter.active(), retained.len())
    }));
    let peer_closed = relay.observations().peer_closed.load(Ordering::SeqCst);
    let relay_timed_out = relay.observations().timed_out.load(Ordering::SeqCst);
    relay.stop_and_join();
    HandshakeCancellation { outcome, active_connections: active, retained_connections: retained_count, peer_closed, relay_timed_out }
}

pub fn run_cancellation(wiring: CancellationWiring) -> CancellationObservation {
    let progress = Arc::new(AtomicUsize::new(0));
    let (request_seen_tx, request_seen_rx) = channel::bounded(1);
    let (release_tx, release_rx) = sync_channel::sync_channel(1);
    let (observed_tx, observed_rx) = channel::bounded(1);
    let (first_chunk_tx, first_chunk_rx) = channel::bounded(1);
    let (cancel_trigger, deadline) = Deadline::controlled();
    let (watchdog_trigger, watchdog_deadline) = Deadline::controlled();
    let mut relay = spawn_relay(RelayMode::Stall {
        request_seen: request_seen_tx,
        release: release_rx,
        observed: observed_tx,
    });
    let counter = relay.counter().clone();
    let retained = RetainedConnections::default();
    let egress = egress(relay.address(), counter.clone(), &retained);
    let executor = smol::LocalExecutor::new();
    let request = make_request(WITNESS_URL);
    let (outcome, active, body_len, retained_count) = smol::block_on(executor.run(async {
        let tasks: Rc<RefCell<Vec<Task<()>>>> = Rc::new(RefCell::new(Vec::new()));
        let handles = tasks.clone();
        let exec = &executor;
        let spawn = move |future: Pin<Box<dyn Future<Output = ()>>>| {
            let task = exec.spawn(async move { future.await });
            handles.borrow_mut().push(task);
        };
        let observed_progress = progress.clone();
        let chunk_signal = first_chunk_tx.clone();
        let fetch = async {
            let mut response = match client::send(&request, |destination| dial(&egress, destination), &spawn).await {
                Ok(response) => response,
                Err(_) => return "failed",
            };
            let mut first = true;
            while let Some(chunk) = response.next_chunk().await {
                match chunk {
                    Ok(chunk) => {
                        observed_progress.fetch_add(chunk.len(), Ordering::SeqCst);
                        if first {
                            first = false;
                            let _ = chunk_signal.try_send(());
                        }
                    }
                    Err(_) => return "failed",
                }
            }
            "complete"
        };
        let cancel = async {
            smol::future::or(
                async {
                    let _ = deadline.wait().await;
                    "canceled"
                },
                async {
                    let _ = watchdog_deadline.wait().await;
                    "watchdog"
                },
            )
            .await
        };
        let mut cancel_trigger = Some(cancel_trigger);
        let mut watchdog_trigger = Some(watchdog_trigger);
        let arm = async {
            let _ = request_seen_rx.recv().await;
            let _ = first_chunk_rx.recv().await;
            let fired = if wiring.propagate {
                cancel_trigger.take().expect("a live cancellation trigger").fire(TRIGGER_ELAPSED)
            } else {
                watchdog_trigger.take().expect("a live watchdog trigger").fire(TRIGGER_ELAPSED)
            };
            fired.expect("the controlled trigger is live");
            release_tx.try_send(()).expect("the relay release signal is delivered");
        };
        let (outcome, ()) = smol::future::zip(smol::future::or(fetch, cancel), arm).await;
        if outcome == "canceled" {
            if wiring.cleanup {
                retained.release();
                tasks.borrow_mut().clear();
            } else {
                for task in tasks.borrow_mut().drain(..) {
                    task.detach();
                }
            }
        }
        let observed = smol::future::or(
            async { observed_rx.recv().await.is_ok() },
            async {
                smol::Timer::after(OBSERVATION_TIMEOUT).await;
                false
            },
        )
        .await;
        assert!(observed, "the relay completed its final read within the bound");
        (outcome, counter.active(), observed_progress.load(Ordering::SeqCst), retained.len())
    }));
    let request_seen = relay.observations().request_seen.load(Ordering::SeqCst);
    let peer_closed = relay.observations().peer_closed.load(Ordering::SeqCst);
    let relay_timed_out = relay.observations().timed_out.load(Ordering::SeqCst);
    relay.stop_and_join();
    CancellationObservation { outcome, body_len, active_connections: active, retained_connections: retained_count, peer_closed, relay_timed_out, request_seen }
}

pub fn http_get(address: SocketAddr, path: &str) -> Vec<u8> {
    let mut stream = StdTcpStream::connect(address).expect("the endpoint accepts a connection");
    stream.set_read_timeout(Some(Duration::from_millis(500))).expect("a bounded endpoint read");
    write!(stream, "GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n").expect("the request is sent");
    let mut output = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let read = stream.read(&mut chunk).expect("the endpoint answers");
        assert_ne!(read, 0, "the endpoint closed before answering");
        output.extend_from_slice(&chunk[..read]);
        if let Some(split) = output.windows(4).position(|window| window == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&output[..split]).to_ascii_lowercase();
            let length: usize = head
                .split("content-length:")
                .nth(1)
                .and_then(|rest| rest.split("\r\n").next())
                .and_then(|value| value.trim().parse().ok())
                .expect("a content length");
            if output.len() >= split + 4 + length {
                return output;
            }
        }
    }
}
