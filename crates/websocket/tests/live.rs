use futures_lite::future::block_on;
use h12tiny_core::runtime::AsyncIoTimer;
use socks_egress::{SocksConnector, TcpRelay};
use std::sync::Arc;
use tls_client::{BrowserTls, CertificatePolicy};
use websocket::{OpenRequest, open};

#[test]
fn rejects_non_websocket_urls_before_dialing() {
    let relay = SocksConnector::new("127.0.0.1:1".parse().unwrap(), TcpRelay, Arc::new(AsyncIoTimer));
    let tls = BrowserTls::new(CertificatePolicy::new(Vec::new()));
    let request = OpenRequest::new("https://example.test/", "https://example.test", "test");
    let error = block_on(open(&relay, &tls, &request)).unwrap_err();
    assert!(matches!(error, websocket::OpenError::InvalidUrl));
}

use base64::Engine as _;
use fastwebsockets::{Frame, OpCode, Payload};
use sha1::{Digest, Sha1};
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;
use tls_client::{TlsFailure, TrustEntry, TrustKind};

const ROOT: &[u8] = include_bytes!("../../asm-headless-fetch/data/root.der");
const LEAF: &[u8] = include_bytes!("../../asm-headless-fetch/data/leaf.der");
const KEY: &[u8] = include_bytes!("../../asm-headless-fetch/data/leaf.key.der");

fn fixture_tls() -> BrowserTls {
    BrowserTls::new(CertificatePolicy::new(vec![TrustEntry { kind: TrustKind::Anchor, der: ROOT.to_vec(), dns_names: Vec::new(), cidrs: Vec::new() }]))
}

struct TlsPeer {
    stream: TcpStream,
    connection: rustls::Connection<rustls::ServerSide, rustls::Tcp>,
    input: rustls::VecInput,
    plaintext: Vec<u8>,
}

impl TlsPeer {
    fn new(stream: TcpStream) -> Self {
        use rustls::crypto::{Credentials, Identity, SingleCredential};
        use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
        let provider = Arc::new(rustls_graviola::default_provider());
        let key = provider.key_provider.load_private_key(PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(KEY.to_vec()))).unwrap();
        let identity = Identity::from_cert_chain(vec![CertificateDer::from(LEAF.to_vec())]).unwrap();
        let credentials = Credentials::new_unchecked(Arc::new(identity), key);
        let mut config = rustls::ServerConfig::builder(provider).with_no_client_auth().with_server_credential_resolver(Arc::new(SingleCredential::from(credentials))).unwrap();
        config.alpn_protocols = vec![rustls::enums::ApplicationProtocol::from(b"http/1.1".to_vec())];
        Self { stream, connection: rustls::Connection::new(Arc::new(config)).unwrap(), input: rustls::VecInput::default(), plaintext: Vec::new() }
    }
}

impl Read for TlsPeer {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        loop {
            if !self.plaintext.is_empty() {
                let count = output.len().min(self.plaintext.len());
                output[..count].copy_from_slice(&self.plaintext[..count]);
                self.plaintext.drain(..count);
                return Ok(count);
            }
            let mut encrypted = [0; 4096];
            let count = self.stream.read(&mut encrypted)?;
            if count == 0 { return Ok(0); }
            let mut bytes = &encrypted[..count];
            while !bytes.is_empty() { self.input.read(&mut bytes)?; }
            let mut reply = Vec::new();
            self.connection.read_tls(&mut self.input, &mut reply).handle_all(&mut self.plaintext).map_err(io::Error::other)?;
            self.stream.write_all(&reply)?;
        }
    }
}

impl Write for TlsPeer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut encrypted = Vec::new();
        self.connection.write(rustls::crypto::cipher::OutboundPlain::from(bytes), &mut encrypted).map_err(io::Error::other)?;
        self.stream.write_all(&encrypted)?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> { self.stream.flush() }
}

trait Peer: Read + Write {}
impl<T: Read + Write> Peer for T {}

fn read_masked(stream: &mut dyn Peer) -> (u8, Vec<u8>) {
    let mut head = [0; 2];
    stream.read_exact(&mut head).unwrap();
    assert!(head[1] & 0x80 != 0);
    assert!(head[1] & 0x7f < 126);
    let mut mask = [0; 4];
    stream.read_exact(&mut mask).unwrap();
    let mut payload = vec![0; usize::from(head[1] & 0x7f)];
    stream.read_exact(&mut payload).unwrap();
    for (index, byte) in payload.iter_mut().enumerate() { *byte ^= mask[index % 4]; }
    (head[0], payload)
}

struct Worker {
    address: std::net::SocketAddr,
    thread: Option<thread::JoinHandle<()>>,
}

impl Worker {
    fn start(listener: TcpListener, task: impl FnOnce(TcpListener) + Send + 'static) -> Self {
        let address = listener.local_addr().unwrap();
        let thread = thread::spawn(move || task(listener));
        Self { address, thread: Some(thread) }
    }

    fn join(mut self) {
        self.thread.take().unwrap().join().unwrap();
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            let _ = TcpStream::connect(self.address);
            let _ = thread.join();
        }
    }
}

fn peer(secure: bool) -> (std::net::SocketAddr, Worker) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let worker = Worker::start(listener, move |listener| {
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut greeting = [0; 3];
        stream.read_exact(&mut greeting).unwrap();
        assert_eq!(greeting, [5, 1, 0]);
        stream.write_all(&[5, 0]).unwrap();
        let mut head = [0; 5];
        stream.read_exact(&mut head).unwrap();
        assert_eq!(&head[..4], &[5, 1, 0, 3]);
        let mut destination = vec![0; usize::from(head[4]) + 2];
        stream.read_exact(&mut destination).unwrap();
        assert_eq!(&destination[..destination.len() - 2], b"verified.https.test");
        assert_eq!(&destination[destination.len() - 2..], &if secure { 443u16 } else { 80u16 }.to_be_bytes());
        stream.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).unwrap();
        let mut io: Box<dyn Peer> = if secure { Box::new(TlsPeer::new(stream)) } else { Box::new(stream) };
        let mut request = Vec::new();
        let mut byte = [0; 1];
        while !request.ends_with(b"\r\n\r\n") { io.read_exact(&mut byte).unwrap(); request.push(byte[0]); }
        let head = std::str::from_utf8(&request).unwrap();
        assert!(head.starts_with("GET /socket?q=1 HTTP/1.1\r\n"));
        assert!(head.contains("Origin: https://source.test\r\n"));
        let key = head.lines().find_map(|line| line.strip_prefix("Sec-WebSocket-Key: ")).unwrap();
        let mut hash = Sha1::new();
        hash.update(key.as_bytes());
        hash.update(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
        let accept = base64::engine::general_purpose::STANDARD.encode(hash.finalize());
        write!(io, "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: {accept}\r\n\r\n").unwrap();
        assert_eq!(read_masked(io.as_mut()), (0x81, b"hello".to_vec()));
        io.write_all(&[0x01, 2, b'h', b'e', 0x80, 3, b'l', b'l', b'o']).unwrap();
        let (opcode, close) = read_masked(io.as_mut());
        assert_eq!(opcode, 0x88);
        assert_eq!(close, 1000u16.to_be_bytes());
        io.write_all(&[0x88, 2, 3, 0xe8]).unwrap();
    });
    (address, worker)
}

#[test]
fn real_ws_and_wss_echo_fragmented_messages_and_close_through_socks() {
    for secure in [false, true] {
        let (address, worker) = peer(secure);
        let relay = SocksConnector::new(address, TcpRelay, Arc::new(AsyncIoTimer));
        let url = format!("{}://verified.https.test/socket?q=1", if secure { "wss" } else { "ws" });
        let request = OpenRequest::new(url, "https://source.test", "test-browser");
        block_on(async {
            let (channel, _) = open(&relay, &fixture_tls(), &request).await.unwrap();
            let (mut reader, mut writer) = channel.split();
            writer.write_frame(Frame::text(Payload::Borrowed(b"hello"))).await.unwrap();
            let frame = reader.read_frame(&mut |_| async { Ok::<(), io::Error>(()) }).await.unwrap();
            assert_eq!(frame.opcode, OpCode::Text);
            assert_eq!(&*frame.payload, b"hello");
            writer.write_frame(Frame::close(1000, b"")).await.unwrap();
            let frame = reader.read_frame(&mut |_| async { Ok::<(), io::Error>(()) }).await.unwrap();
            assert_eq!(frame.opcode, OpCode::Close);
        });
        worker.join();
    }
}

fn accept_socks(listener: TcpListener) -> TcpStream {
    let (mut stream, _) = listener.accept().unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut greeting = [0; 3];
    stream.read_exact(&mut greeting).unwrap();
    stream.write_all(&[5, 0]).unwrap();
    let mut head = [0; 5];
    stream.read_exact(&mut head).unwrap();
    assert_eq!(&head[..4], &[5, 1, 0, 3]);
    let mut target = vec![0; usize::from(head[4]) + 2];
    stream.read_exact(&mut target).unwrap();
    stream.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).unwrap();
    stream
}

#[test]
fn wss_rejects_wrong_hostname_and_untrusted_certificates() {
    for wrong_hostname in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let worker = Worker::start(listener, move |listener| {
            let stream = accept_socks(listener);
            let mut peer = TlsPeer::new(stream);
            let mut input = [0; 1];
            assert!(!matches!(peer.read(&mut input), Ok(n) if n > 0));
        });
        let relay = SocksConnector::new(address, TcpRelay, Arc::new(AsyncIoTimer));
        let host = if wrong_hostname { "wrong.https.test" } else { "verified.https.test" };
        let tls = if wrong_hostname { fixture_tls() } else { BrowserTls::new(CertificatePolicy::new(Vec::new())) };
        let request = OpenRequest::new(format!("wss://{host}/"), "https://source.test", "test-browser");
        assert!(matches!(block_on(open(&relay, &tls, &request)), Err(websocket::OpenError::Tls(TlsFailure::Certificate(_)))));
        worker.join();
    }
}

#[test]
fn canceling_the_opening_handshake_closes_the_socks_tunnel() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (seen, observed) = smol::channel::bounded(1);
    let worker = Worker::start(listener, move |listener| {
        let mut stream = accept_socks(listener);
        let mut request = Vec::new();
        let mut byte = [0; 1];
        while !request.ends_with(b"\r\n\r\n") { stream.read_exact(&mut byte).unwrap(); request.push(byte[0]); }
        seen.try_send(()).unwrap();
        assert_eq!(stream.read(&mut byte).unwrap(), 0);
    });
    let relay = SocksConnector::new(address, TcpRelay, Arc::new(AsyncIoTimer));
    let tls = fixture_tls();
    let request = OpenRequest::new("ws://verified.https.test/", "https://source.test", "test-browser");
    block_on(async {
        let mut opening = Box::pin(open(&relay, &tls, &request));
        smol::future::or(async { opening.as_mut().await.unwrap(); panic!("the peer has not accepted the handshake") }, async { observed.recv().await.unwrap() }).await;
        drop(opening);
    });
    worker.join();
}
