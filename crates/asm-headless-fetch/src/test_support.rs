//! Scripted network peers and standalone service witnesses for the assembly.
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener as StdTcpListener, TcpStream as StdTcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self as sync_channel, Receiver as SyncReceiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use devtools_endpoint::endpoint::Endpoint;
use devtools_endpoint::handler::ProtocolSource;
use devtools_endpoint::launch;
use devtools_endpoint::registry::SequenceIds;
use smol::channel::{self, Sender as AsyncSender};

use super::*;

#[doc(inline)]
pub use crate::https::test_support::{
    Closing, Credential, FIXTURE_VERIFICATION_TIME, HTTPS_URL, H2Cancellation, H2Headers, H2Observations, HttpsCancellation, HttpsOrigin, OriginScript, Phase, Presented, ROOT, TlsObservations, Versions, cancel_h2, cancel_https, cancel_https_traced, fixture_tls, https_fetch, rsa_fixture_tls,
};

const WITNESS_URL: &str = "http://manganese.invalid:8123/witness";
const FULL_BODY_LEN: usize = 64;
const PARTIAL_BODY: &[u8] = b"partial-body";
pub(crate) const RELAY_POLL_INTERVAL: Duration = Duration::from_millis(50);
pub(crate) const OBSERVATION_TIMEOUT: Duration = Duration::from_secs(2);
const CONTENT_TYPE_ALERT: u8 = 21;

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
    HttpOrigin {
        run: fn(&mut StdTcpStream),
        completed: AsyncSender<()>,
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

    /// Stops the relay and waits for its worker.
    ///
    /// # Panics
    /// Panics if the relay worker did not complete successfully.
    pub fn stop_and_join(&mut self) {
        self.stop().expect("relay stub completed without a panic");
    }

    fn stop(&mut self) -> std::thread::Result<()> {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.stop_signal.try_send(());
        self.thread.take().map_or(Ok(()), |thread| thread.join())
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        if self.stop().is_err() { eprintln!("relay stub panicked during cleanup"); }
    }
}

pub fn spawn_relay(mode: RelayMode) -> Relay {
    let listener = StdTcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).expect("the relay binds loopback");
    spawn_relay_on(listener, mode)
}

/// Runs the scripted relay on a listener supplied by the fixture.
pub fn spawn_relay_on(listener: StdTcpListener, mode: RelayMode) -> Relay {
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
    if !read_handshake_bytes(stream, &mut greeting) { return; }
    assert_eq!(greeting[0], 5, "SOCKS5 greeting");
    let mut methods = vec![0u8; greeting[1] as usize];
    if !read_handshake_bytes(stream, &mut methods) { return; }
    if let RelayMode::StallHandshake { greeting_seen, observed } = mode {
        let _ = greeting_seen.try_send(());
        observe_client_close(stream, observations);
        let _ = observed.try_send(());
        return;
    }
    stream.write_all(&[5, 0]).expect("no-authentication method");

    let mut request_head = [0u8; 4];
    if !read_handshake_bytes(stream, &mut request_head) { return; }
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
            https::test_support::serve(stream, origin, observations, stop);
            return;
        }
        RelayMode::HttpsSequence(origins) => {
            if let Some(origin) = origins.get(connection_index) {
                https::test_support::serve(stream, origin, observations, stop);
            }
            return;
        }
        _ => {}
    }
    if let RelayMode::Forward(target) = mode {
        forward(stream, *target, observations, stop);
        return;
    }
    if let RelayMode::HttpOrigin { run, completed } = mode {
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
        run(stream);
        let _ = completed.try_send(());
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
        RelayMode::HttpOrigin { .. } => unreachable!("the HTTP origin answered above"),
        RelayMode::Replay { .. } => unreachable!("the replay mode answered above"),
    }
}

fn read_handshake_bytes(stream: &mut StdTcpStream, bytes: &mut [u8]) -> bool {
    match stream.read_exact(bytes) {
        Ok(()) => true,
        Err(error) if matches!(error.kind(), io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset | io::ErrorKind::BrokenPipe) => false,
        Err(error) => panic!("SOCKS handshake read failed: {error}"),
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
        let Ok(hello) = https::test_support::read_record(&mut client_read) else {
            return;
        };
        *observations.tls.client_hello.lock().expect("hello lock") = hello.clone();
        if upstream.write_all(&hello).is_err() {
            return;
        }

        let Ok(answer) = https::test_support::read_record(&mut upstream) else {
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

async fn dial(egress: &SocksConnector<TrackedRelay>, destination: Destination) -> Result<Connected<Tunnel<TrackedStream>>, ConnectError> {
    let stream = egress.connect(&destination).await?;
    Ok(Connected { stream, liveness: Arc::new(TestLiveness), verdict: Arc::new(ConnectionVerdict::default()) })
}

pub fn fetch(relay: &Relay) -> Vec<u8> {
    fetch_through(relay.address(), relay.counter().clone(), WITNESS_URL).expect("the accepted client completes the fetch")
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
