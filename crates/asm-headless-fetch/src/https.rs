use std::cell::Cell;
use std::future::Future;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream as StdTcpStream};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver as SyncReceiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use http1::client::{self, Connected, SendError};
use http1::response_reader::ConnectionVerdict;
use runtime::Deadline;
use rustls::crypto::{Credentials, Identity, SingleCredential};
use rustls::enums::ApplicationProtocol;
use rustls::error::{AlertDescription, Error as TlsError};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{Connection, ServerConfig, ServerSide, Tcp, VecInput};
use smol::channel::{self, Sender as AsyncSender};
use socks_egress::{ConnectError, Destination, SocksConnector, Tunnel};
use tls_client::{BrowserTls, CertificatePolicy, NextProto, TlsFailure, TlsStream, TrustEntry, TrustKind};

use crate::{ConnectionCounter, RelayObservations, RetainedConnections, TestLiveness, TrackedRelay, TrackedStream, egress, make_request, spawn_relay, RelayMode, OBSERVATION_TIMEOUT, RELAY_POLL_INTERVAL, TRIGGER_ELAPSED};

pub const HTTPS_URL: &str = "https://verified.https.test/witness";
pub const ROOT: &[u8] = include_bytes!("../data/root.der");
const LEAF: &[u8] = include_bytes!("../data/leaf.der");
const EXPIRED: &[u8] = include_bytes!("../data/expired.der");
const UNTRUSTED: &[u8] = include_bytes!("../data/untrusted.der");
const LEAF_KEY: &[u8] = include_bytes!("../data/leaf.key.der");
const CHROMIUM_PROTOCOLS: [NextProto; 2] = [NextProto::Http2, NextProto::Http11];
const ORIGIN_READ_TIMEOUT: Duration = Duration::from_millis(1000);
const CONTENT_TYPE_HANDSHAKE: u8 = 22;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presented {
    Verified,
    Expired,
    Untrusted,
}

impl Presented {
    fn der(self) -> &'static [u8] {
        match self {
            Presented::Verified => LEAF,
            Presented::Expired => EXPIRED,
            Presented::Untrusted => UNTRUSTED,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Versions {
    Tls13AndTls12,
    Tls12Only,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Closing {
    CloseNotify,
    Truncate,
}

#[derive(Debug)]
pub enum OriginScript {
    Respond { response: Vec<u8>, closing: Closing },
    Answer(Vec<u8>),
    StallHandshake { hello_seen: AsyncSender<()>, observed: AsyncSender<()> },
    StallResponse { request_seen: AsyncSender<()>, observed: AsyncSender<()> },
    StallBody { partial: Vec<u8>, request_seen: AsyncSender<()>, release: SyncReceiver<()>, observed: AsyncSender<()> },
}

#[derive(Debug)]
pub struct HttpsOrigin {
    pub presented: Presented,
    pub alpn: Vec<Vec<u8>>,
    pub max_fragment_size: Option<usize>,
    pub segment: Option<usize>,
    pub versions: Versions,
    pub script: OriginScript,
}

impl HttpsOrigin {
    pub fn new(script: OriginScript) -> Self {
        Self { presented: Presented::Verified, alpn: vec![b"http/1.1".to_vec()], max_fragment_size: None, segment: None, versions: Versions::Tls13AndTls12, script }
    }

    fn config(&self) -> Arc<ServerConfig> {
        let mut provider = rustls_graviola::default_provider();
        if self.versions == Versions::Tls12Only {
            provider.tls13_cipher_suites = Default::default();
        }
        let provider = Arc::new(provider);
        let key = provider.key_provider.load_private_key(PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(LEAF_KEY.to_vec()))).expect("the fixture key loads");
        let identity = Identity::from_cert_chain(vec![CertificateDer::from(self.presented.der().to_vec())]).expect("a fixture chain");
        let credentials = Credentials::new_unchecked(Arc::new(identity), key);
        let mut config = ServerConfig::builder(provider)
            .with_no_client_auth()
            .with_server_credential_resolver(Arc::new(SingleCredential::from(credentials)))
            .expect("the fixture origin configuration");
        config.alpn_protocols = self.alpn.iter().map(|protocol| ApplicationProtocol::from(protocol.clone())).collect();
        config.max_fragment_size = self.max_fragment_size;
        Arc::new(config)
    }
}

#[derive(Debug, Default)]
pub struct TlsObservations {
    pub client_hello: Mutex<Vec<u8>>,
    pub server_name: Mutex<Option<String>>,
    pub alpn: Mutex<Option<Vec<u8>>>,
    pub client_alert: Mutex<Option<AlertDescription>>,
    pub client_close_notify: AtomicBool,
    pub client_bytes_after_response: AtomicUsize,
}

fn send(stream: &mut StdTcpStream, bytes: &[u8], segment: Option<usize>) -> io::Result<()> {
    match segment {
        None => stream.write_all(bytes)?,
        Some(size) => {
            for chunk in bytes.chunks(size) {
                stream.write_all(chunk)?;
                stream.flush()?;
            }
        }
    }
    stream.flush()
}

fn read_record(stream: &mut StdTcpStream) -> io::Result<Vec<u8>> {
    let mut header = [0u8; 5];
    stream.read_exact(&mut header)?;
    let mut record = header.to_vec();
    record.resize(5 + usize::from(u16::from_be_bytes([header[3], header[4]])), 0);
    stream.read_exact(&mut record[5..])?;
    Ok(record)
}

fn wait_for_release(release: &SyncReceiver<()>, stop: &AtomicBool) {
    while !stop.load(Ordering::SeqCst) {
        match release.recv_timeout(RELAY_POLL_INTERVAL) {
            Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

struct Origin<'a> {
    stream: &'a mut StdTcpStream,
    segment: Option<usize>,
    conn: Connection<ServerSide, Tcp>,
    input: VecInput,
    plaintext: Vec<u8>,
    tls: &'a TlsObservations,
}

impl Origin<'_> {
    fn flush(&mut self, output: &mut Vec<u8>) -> io::Result<()> {
        let result = send(self.stream, output, self.segment);
        output.clear();
        result
    }

    fn process(&mut self) -> Result<bool, TlsError> {
        let mut output = Vec::new();
        let processed = self.conn.read_tls(&mut self.input, &mut output).handle_all(&mut self.plaintext);
        let _alert_or_handshake_bytes = self.flush(&mut output);
        match processed {
            Ok(state) => Ok(state.peer_has_closed()),
            Err(error) => {
                if let TlsError::AlertReceived(alert) = error {
                    *self.tls.client_alert.lock().expect("alert lock") = Some(alert);
                }
                Err(error)
            }
        }
    }

    fn read_more(&mut self) -> io::Result<usize> {
        let mut buffer = [0u8; 4096];
        let count = self.stream.read(&mut buffer)?;
        let mut bytes = &buffer[..count];
        if count == 0 {
            self.input.read(&mut bytes)?;
        }
        while !bytes.is_empty() {
            self.input.read(&mut bytes)?;
        }
        Ok(count)
    }

    fn request(&mut self) -> Option<Vec<u8>> {
        loop {
            self.process().ok()?;
            if !self.conn.is_handshaking() {
                *self.tls.server_name.lock().expect("server name lock") = self.conn.side().server_name().map(|name| name.as_ref().to_owned());
                *self.tls.alpn.lock().expect("alpn lock") = self.conn.alpn_protocol().map(|protocol| protocol.as_ref().to_vec());
                if self.plaintext.windows(4).any(|window| window == b"\r\n\r\n") {
                    return Some(std::mem::take(&mut self.plaintext));
                }
            }
            match self.read_more() {
                Ok(0) | Err(_) => return None,
                Ok(_) => {}
            }
        }
    }

    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        let mut output = Vec::new();
        self.conn.write(rustls::crypto::cipher::OutboundPlain::from(bytes), &mut output).map_err(io::Error::other)?;
        self.flush(&mut output)
    }

    fn close_notify(&mut self) -> io::Result<()> {
        let mut output = Vec::new();
        self.conn.send_close_notify(&mut output).map_err(io::Error::other)?;
        self.flush(&mut output)
    }

    fn observe_client_after_response(&mut self) {
        let mut buffer = [0u8; 4096];
        loop {
            match self.stream.read(&mut buffer) {
                Ok(0) | Err(_) => return,
                Ok(count) => {
                    self.tls.client_bytes_after_response.fetch_add(count, Ordering::SeqCst);
                    let mut bytes = &buffer[..count];
                    while !bytes.is_empty() {
                        if self.input.read(&mut bytes).is_err() {
                            return;
                        }
                    }
                    if let Ok(true) = self.process() {
                        self.tls.client_close_notify.store(true, Ordering::SeqCst);
                    }
                }
            }
        }
    }
}

pub(crate) fn serve(stream: &mut StdTcpStream, origin: &HttpsOrigin, observations: &RelayObservations, stop: &AtomicBool) {
    stream.set_read_timeout(Some(ORIGIN_READ_TIMEOUT)).expect("a bounded origin read");
    let tls = &observations.tls;
    let Ok(hello) = read_record(stream) else {
        observations.peer_closed.store(true, Ordering::SeqCst);
        return;
    };
    assert_eq!(hello[0], CONTENT_TYPE_HANDSHAKE, "the client speaks TLS first");
    *tls.client_hello.lock().expect("hello lock") = hello.clone();
    match &origin.script {
        OriginScript::Answer(bytes) => {
            let _answered = send(stream, bytes, origin.segment);
            let _half_closed = stream.shutdown(std::net::Shutdown::Write);
            observations.server_closed.store(true, Ordering::SeqCst);
            crate::observe_client_close(stream, observations);
            return;
        }
        OriginScript::StallHandshake { hello_seen, observed } => {
            let _ = hello_seen.try_send(());
            crate::observe_client_close(stream, observations);
            let _ = observed.try_send(());
            return;
        }
        _ => {}
    }
    let mut server = Origin { stream, segment: origin.segment, conn: Connection::new(origin.config()).expect("a fixture server connection"), input: VecInput::default(), plaintext: Vec::new(), tls };
    let mut bytes = &hello[..];
    while !bytes.is_empty() {
        server.input.read(&mut bytes).expect("the ClientHello fits the input buffer");
    }
    let Some(request) = server.request() else {
        observations.peer_closed.store(true, Ordering::SeqCst);
        return;
    };
    *observations.request.lock().expect("request lock") = String::from_utf8_lossy(&request).into_owned();
    observations.request_seen.store(true, Ordering::SeqCst);
    match &origin.script {
        OriginScript::Respond { response, closing } => {
            server.write(response).expect("the origin writes its response");
            if *closing == Closing::CloseNotify {
                server.close_notify().expect("the origin sends close_notify");
            }
            observations.server_closed.store(true, Ordering::SeqCst);
            server.stream.shutdown(std::net::Shutdown::Write).expect("the origin half-closes");
            server.observe_client_after_response();
        }
        OriginScript::StallResponse { request_seen, observed } => {
            let _ = request_seen.try_send(());
            crate::observe_client_close(server.stream, observations);
            let _ = observed.try_send(());
        }
        OriginScript::StallBody { partial, request_seen, release, observed } => {
            server.write(partial).expect("the origin writes a partial response");
            let _ = request_seen.try_send(());
            wait_for_release(release, stop);
            crate::observe_client_close(server.stream, observations);
            let _ = observed.try_send(());
        }
        OriginScript::Answer(_) | OriginScript::StallHandshake { .. } => unreachable!("answered before the server handshake"),
    }
}

pub fn fixture_tls() -> BrowserTls {
    BrowserTls::new(CertificatePolicy::new(vec![TrustEntry { kind: TrustKind::Anchor, der: ROOT.to_vec(), dns_names: Vec::new(), cidrs: Vec::new() }]))
}

#[derive(Debug)]
pub enum HttpsDialError {
    Connect(ConnectError),
    Tls(TlsFailure),
    UnsupportedProtocol(NextProto),
}

impl HttpsDialError {
    pub fn net_error(&self) -> Option<i32> {
        match self {
            HttpsDialError::Connect(error) => Some(error.net_error().code()),
            HttpsDialError::Tls(TlsFailure::Transport(error)) => Some(socks_egress::NetError::from_io(error).code()),
            HttpsDialError::Tls(failure) => failure.net_error(),
            HttpsDialError::UnsupportedProtocol(_) => None,
        }
    }
}

type HttpsStream = TlsStream<Tunnel<TrackedStream>>;

async fn dial_https(
    egress: &SocksConnector<TrackedRelay>,
    tls: &BrowserTls,
    destination: Destination,
    negotiated: &Cell<Option<Option<NextProto>>>,
) -> Result<Connected<HttpsStream>, HttpsDialError> {
    let tunnel = egress.connect(&destination).await.map_err(HttpsDialError::Connect)?;
    let stream = tls.connect(tunnel, destination.host(), &CHROMIUM_PROTOCOLS).await.map_err(HttpsDialError::Tls)?;
    let protocol = stream.negotiated_protocol();
    negotiated.set(Some(protocol));
    if let Some(NextProto::Http2) = protocol {
        return Err(HttpsDialError::UnsupportedProtocol(NextProto::Http2));
    }
    Ok(Connected { stream, liveness: Arc::new(TestLiveness), verdict: Arc::new(ConnectionVerdict::default()) })
}

#[derive(Debug)]
pub struct HttpsFetch {
    pub outcome: Result<Vec<u8>, SendError<HttpsDialError>>,
    pub negotiated: Option<Option<NextProto>>,
}

fn body_error(error: SendError) -> SendError<HttpsDialError> {
    match error {
        SendError::Connect(error) => SendError::Connect(HttpsDialError::Connect(error)),
        SendError::Net(error) => SendError::Net(error),
        SendError::Transport(error) => SendError::Transport(error),
    }
}

pub fn https_fetch_through(relay: SocketAddr, counter: Arc<ConnectionCounter>, url: &str, tls: &BrowserTls) -> HttpsFetch {
    let executor = smol::LocalExecutor::new();
    let request = make_request(url);
    let retained = RetainedConnections::default();
    let egress = egress(relay, counter, &retained);
    let negotiated = Cell::new(None);
    let outcome = smol::block_on(executor.run(async {
        let tasks = Rc::new(std::cell::RefCell::new(Vec::new()));
        let handles = tasks.clone();
        let exec = &executor;
        let spawn = move |future: Pin<Box<dyn Future<Output = ()>>>| {
            handles.borrow_mut().push(exec.spawn(future));
        };
        let outcome = async {
            let mut response = client::send(&request, |destination| dial_https(&egress, tls, destination, &negotiated), &spawn).await?;
            let mut body = Vec::new();
            while let Some(chunk) = response.next_chunk().await {
                body.extend_from_slice(&chunk.map_err(body_error)?);
            }
            Ok(body)
        }
        .await;
        retained.release();
        tasks.borrow_mut().clear();
        outcome
    }));
    HttpsFetch { outcome, negotiated: negotiated.get() }
}

pub fn https_fetch(relay: &crate::Relay, tls: &BrowserTls) -> HttpsFetch {
    https_fetch_through(relay.address(), relay.counter().clone(), HTTPS_URL, tls)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    TlsHandshake,
    ResponseHeaders,
    ResponseBody,
}

#[derive(Debug)]
pub struct HttpsCancellation {
    pub outcome: &'static str,
    pub active_connections: usize,
    pub retained_connections: usize,
    pub peer_closed: bool,
    pub relay_timed_out: bool,
    pub request_seen: bool,
}

pub fn cancel_https(phase: Phase) -> HttpsCancellation {
    let (signal_tx, signal_rx) = channel::bounded(1);
    let (observed_tx, observed_rx) = channel::bounded(1);
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
    let script = match phase {
        Phase::TlsHandshake => OriginScript::StallHandshake { hello_seen: signal_tx, observed: observed_tx },
        Phase::ResponseHeaders => OriginScript::StallResponse { request_seen: signal_tx, observed: observed_tx },
        Phase::ResponseBody => OriginScript::StallBody {
            partial: b"HTTP/1.1 200 OK\r\nContent-Length: 64\r\n\r\npartial-body".to_vec(),
            request_seen: signal_tx,
            release: release_rx,
            observed: observed_tx,
        },
    };
    let mut relay = spawn_relay(RelayMode::Https(HttpsOrigin::new(script)));
    let counter = relay.counter().clone();
    let retained = RetainedConnections::default();
    let egress = egress(relay.address(), counter.clone(), &retained);
    let tls = fixture_tls();
    let negotiated = Cell::new(None);
    let (cancel_trigger, deadline) = Deadline::controlled();
    let executor = smol::LocalExecutor::new();
    let request = make_request(HTTPS_URL);
    let (outcome, active, retained_count) = smol::block_on(executor.run(async {
        let tasks = Rc::new(std::cell::RefCell::new(Vec::new()));
        let handles = tasks.clone();
        let exec = &executor;
        let spawn = move |future: Pin<Box<dyn Future<Output = ()>>>| {
            handles.borrow_mut().push(exec.spawn(future));
        };
        let fetch = async {
            let mut response = match client::send(&request, |destination| dial_https(&egress, &tls, destination, &negotiated), &spawn).await {
                Ok(response) => response,
                Err(_) => return "failed",
            };
            while let Some(chunk) = response.next_chunk().await {
                if chunk.is_err() {
                    return "failed";
                }
            }
            "complete"
        };
        let cancel = async {
            let _ = deadline.wait().await;
            "canceled"
        };
        let arm = async {
            let _ = signal_rx.recv().await;
            cancel_trigger.fire(TRIGGER_ELAPSED).expect("the controlled trigger is live");
            let _ = release_tx.try_send(());
        };
        let (outcome, ()) = smol::future::zip(smol::future::or(fetch, cancel), arm).await;
        retained.release();
        tasks.borrow_mut().clear();
        let observed = smol::future::or(async { observed_rx.recv().await.is_ok() }, async {
            smol::Timer::after(OBSERVATION_TIMEOUT).await;
            false
        })
        .await;
        assert!(observed, "the relay completed its final read within the bound");
        (outcome, counter.active(), retained.len())
    }));
    let peer_closed = relay.observations().peer_closed.load(Ordering::SeqCst);
    let relay_timed_out = relay.observations().timed_out.load(Ordering::SeqCst);
    let request_seen = relay.observations().request_seen.load(Ordering::SeqCst);
    relay.stop_and_join();
    HttpsCancellation { outcome, active_connections: active, retained_connections: retained_count, peer_closed, relay_timed_out, request_seen }
}
