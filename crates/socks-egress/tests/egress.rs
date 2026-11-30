use std::convert::Infallible;
use std::error::Error as StdError;
use std::future::poll_fn;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};
use std::thread::JoinHandle;
use std::time::Duration;

use bytes::Bytes;
use futures_io::{AsyncRead, AsyncWrite};
use h12tiny_client::{Client, Connector, DialError, ErrorKind, RequestOptions, ResolveFuture, Resolver};
use h12tiny_core::runtime::{AsyncIoTimer, FnExecutor};
use http_body::{Body, Frame};
use socks_egress::{ConnectError, Destination, NetError, SocksConnector, TcpRelay};

const RELAY_READ_TIMEOUT: Duration = Duration::from_secs(5);
const CONNECT_SUCCEEDED: [u8; 10] = [5, 0, 0, 1, 0, 0, 0, 0, 0, 0];

enum RelayScript {
    Serve(&'static [u8]),
    StallAfterGreeting(smol::channel::Sender<()>),
}

#[derive(Debug, Default)]
struct RelayLog {
    greeting: Vec<u8>,
    connect: Vec<u8>,
    request: Vec<u8>,
    closed_by_client: bool,
}

fn read_exactly(stream: &mut TcpStream, size: usize) -> Vec<u8> {
    let mut bytes = vec![0; size];
    stream.read_exact(&mut bytes).expect("the relay reads the client's SOCKS bytes");
    bytes
}

struct RelayFixture {
    address: SocketAddr,
    thread: Option<JoinHandle<RelayLog>>,
}

impl RelayFixture {
    fn finish(mut self) -> RelayLog {
        self.thread.take().expect("the relay is joined once").join().expect("the relay thread finishes")
    }
}

impl Drop for RelayFixture {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            if let Ok(mut unblock) = TcpStream::connect(self.address) {
                let _ = unblock.write_all(&[0; 3]);
            }
            let _ = thread.join();
        }
    }
}

fn spawn_relay(script: RelayScript) -> RelayFixture {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).expect("the relay binds loopback");
    let address = listener.local_addr().expect("the relay has an address");
    let thread = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("the client reaches the relay");
        stream.set_read_timeout(Some(RELAY_READ_TIMEOUT)).expect("a bounded relay read");
        let mut log = RelayLog { greeting: read_exactly(&mut stream, 3), ..RelayLog::default() };
        match script {
            RelayScript::StallAfterGreeting(seen) => {
                seen.send_blocking(()).expect("the test waits for the greeting");
                let mut byte = [0; 1];
                log.closed_by_client = matches!(stream.read(&mut byte), Ok(0));
            }
            RelayScript::Serve(response) => {
                stream.write_all(&[5, 0]).expect("the relay selects no authentication");
                let mut connect = read_exactly(&mut stream, 5);
                let rest = usize::from(connect[4]) + 2;
                connect.extend(read_exactly(&mut stream, rest));
                log.connect = connect;
                stream.write_all(&CONNECT_SUCCEEDED).expect("the relay accepts the CONNECT");
                let mut chunk = [0; 1024];
                while !log.request.windows(4).any(|window| window == b"\r\n\r\n") {
                    let read = stream.read(&mut chunk).expect("the relay reads the tunneled request");
                    assert_ne!(read, 0, "the client closed the tunnel before finishing its request");
                    log.request.extend_from_slice(&chunk[..read]);
                }
                stream.write_all(response).expect("the relay answers through the tunnel");
            }
        }
        log
    });
    RelayFixture { address, thread: Some(thread) }
}

fn connect_request(host: &str, port: u16) -> Vec<u8> {
    let mut request = vec![5, 1, 0, 3, u8::try_from(host.len()).expect("a short test host")];
    request.extend_from_slice(host.as_bytes());
    request.extend_from_slice(&port.to_be_bytes());
    request
}

fn idle_origin() -> TcpListener {
    let origin = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).expect("the origin binds loopback");
    origin.set_nonblocking(true).expect("a nonblocking origin");
    origin
}

fn assert_origin_untouched(origin: &TcpListener) {
    match origin.accept() {
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
        Ok((_, peer)) => panic!("the destination was dialed directly from {peer}"),
        Err(error) => panic!("the origin listener failed: {error}"),
    }
}

fn connector(relay: SocketAddr) -> SocksConnector<TcpRelay> {
    SocksConnector::new(relay, TcpRelay, Arc::new(AsyncIoTimer))
}

async fn write_all<S: AsyncWrite + Unpin>(stream: &mut S, mut data: &[u8]) {
    while !data.is_empty() {
        let written = poll_fn(|cx| Pin::new(&mut *stream).poll_write(cx, data)).await.expect("the tunnel accepts bytes");
        data = &data[written..];
    }
}

async fn read_to_end<S: AsyncRead + Unpin>(stream: &mut S) -> Vec<u8> {
    let mut received = Vec::new();
    let mut chunk = [0; 1024];
    loop {
        let read = poll_fn(|cx| Pin::new(&mut *stream).poll_read(cx, &mut chunk)).await.expect("the tunnel delivers bytes");
        if read == 0 {
            return received;
        }
        received.extend_from_slice(&chunk[..read]);
    }
}

#[test]
fn loopback_destinations_travel_through_the_relay_as_names() {
    let origin = idle_origin();
    let port = origin.local_addr().expect("the origin has an address").port();
    let relay = spawn_relay(RelayScript::Serve(b"from-the-relay"));
    let destination = Destination::new("127.0.0.1", port).expect("a loopback destination");
    let received = smol::block_on(async {
        let mut tunnel = connector(relay.address).connect(&destination).await.expect("the relay opens the tunnel");
        write_all(&mut tunnel, b"GET / HTTP/1.1\r\n\r\n").await;
        read_to_end(&mut tunnel).await
    });
    let log = relay.finish();
    assert_eq!(received, b"from-the-relay");
    assert_eq!(log.greeting, [5, 1, 0]);
    assert_eq!(log.connect, connect_request("127.0.0.1", port), "the IP literal is sent as a domain name");
    assert_origin_untouched(&origin);
}

#[test]
fn a_refusing_relay_fails_without_a_direct_attempt() {
    let origin = idle_origin();
    let destination = Destination::new("127.0.0.1", origin.local_addr().expect("the origin has an address").port()).expect("a destination");
    let refusing = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).expect("a port to free");
    let relay = refusing.local_addr().expect("the freed port");
    drop(refusing);
    let error = smol::block_on(connector(relay).connect(&destination)).expect_err("nothing listens at the relay");
    assert!(matches!(error, ConnectError::RelayConnect(_)), "{error:?}");
    assert_eq!(error.net_error(), NetError::ProxyConnectionFailed);
    assert_origin_untouched(&origin);
}

#[test]
fn dropping_a_pending_connect_closes_the_relay_connection() {
    let (seen_tx, seen_rx) = smol::channel::bounded(1);
    let relay = spawn_relay(RelayScript::StallAfterGreeting(seen_tx));
    let destination = Destination::new("stalled.test", 80).expect("a destination");
    let connector = connector(relay.address);
    smol::block_on(smol::future::or(
        async {
            let outcome = connector.connect(&destination).await;
            panic!("the stalled handshake completed: {outcome:?}");
        },
        async {
            seen_rx.recv().await.expect("the relay saw the greeting");
        },
    ));
    let log = relay.finish();
    assert!(log.closed_by_client, "the relay saw the client close after the connect was dropped");
}

#[derive(Default)]
struct NoBody;

impl Body for NoBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        Poll::Ready(None)
    }

    fn is_end_stream(&self) -> bool {
        true
    }
}

struct RefusingResolver(Arc<AtomicBool>);

impl Resolver for RefusingResolver {
    fn resolve(&self, host: String, _port: u16) -> ResolveFuture {
        self.0.store(true, Ordering::SeqCst);
        Box::pin(async move { Err(format!("local resolution of {host} is forbidden").into()) as Result<Vec<SocketAddr>, DialError> })
    }
}

fn client(relay: SocketAddr, resolved: Arc<AtomicBool>) -> Client<NoBody> {
    let connector = Connector::builder().resolver(RefusingResolver(resolved)).tcp_dialer(connector(relay)).build();
    let mut builder = Client::builder(FnExecutor::new(|future| smol::spawn(future).detach()));
    builder.connector(connector);
    builder.build::<NoBody>()
}

#[test]
fn smolith_client_requests_tunnel_through_the_tcp_dialer_without_local_resolution() {
    let relay = spawn_relay(RelayScript::Serve(b"HTTP/1.1 200 OK\r\nContent-Length: 17\r\nConnection: close\r\n\r\nthrough-the-relay"));
    let resolved = Arc::new(AtomicBool::new(false));
    let client = client(relay.address, resolved.clone());
    let body = smol::block_on(async {
        let response = client.get("http://manganese.invalid/witness".parse().expect("a request URI")).await.expect("the request completes");
        assert_eq!(response.status(), 200);
        let mut body = response.into_body();
        let mut received = Vec::new();
        while let Some(frame) = poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await {
            if let Ok(data) = frame.expect("a body frame").into_data() {
                received.extend_from_slice(&data);
            }
        }
        received
    });
    let log = relay.finish();
    assert_eq!(body, b"through-the-relay");
    assert_eq!(log.connect, connect_request("manganese.invalid", 80));
    assert!(log.request.starts_with(b"GET /witness HTTP/1.1\r\n"), "{:?}", String::from_utf8_lossy(&log.request));
    assert!(!resolved.load(Ordering::SeqCst), "h12tiny never consults its resolver behind the SOCKS dialer");
}

#[test]
fn the_request_connect_deadline_bounds_the_relay_handshake() {
    let (seen_tx, _seen_rx) = smol::channel::bounded(1);
    let relay = spawn_relay(RelayScript::StallAfterGreeting(seen_tx));
    let client = client(relay.address, Arc::new(AtomicBool::new(false)));
    let options = RequestOptions::new().with_connect_timeout(Duration::from_millis(200)).expect("a positive deadline");
    let request = http::Request::get("http://stalled.test/").body(NoBody).expect("a request");
    let error = smol::block_on(client.request_with_options(request, options)).expect_err("the stalled relay never answers");
    assert_eq!(error.kind(), ErrorKind::Connect);
    let mut source: Option<&(dyn StdError + 'static)> = error.source();
    let mut cause = None;
    while let Some(current) = source {
        if let Some(connect) = current.downcast_ref::<ConnectError>() {
            cause = Some(connect);
            break;
        }
        source = current.source();
    }
    assert!(matches!(cause, Some(ConnectError::DeadlineExceeded)), "{error:?}");
    assert!(relay.finish().closed_by_client, "the expired attempt closed the relay connection");
}
