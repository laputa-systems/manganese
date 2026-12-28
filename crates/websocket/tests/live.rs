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
    let request = OpenRequest::new("ws://example.test/", "https://example.test/path", "test");
    let error = block_on(open(&relay, &tls, &request)).unwrap_err();
    assert!(matches!(error, websocket::OpenError::InvalidOrigin));
}

use base64::Engine as _;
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

fn peer(secure: bool, compressed: bool, no_context: bool, corrupt: bool, masked: bool, pause: Option<(smol::channel::Sender<()>, std::sync::mpsc::Receiver<()>)>) -> (std::net::SocketAddr, Worker) {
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
        assert!(head.contains("Host: verified.https.test\r\n"));
        let encoding = if secure { "gzip, deflate, br, zstd" } else { "gzip, deflate" };
        assert!(head.contains(&format!("Accept-Encoding: {encoding}\r\n")));
        let key = head.lines().find_map(|line| line.strip_prefix("Sec-WebSocket-Key: ")).unwrap();
        let mut hash = Sha1::new();
        hash.update(key.as_bytes());
        hash.update(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
        let accept = base64::engine::general_purpose::STANDARD.encode(hash.finalize());
        assert!(head.contains("Sec-WebSocket-Extensions: permessage-deflate; client_max_window_bits\r\n"));
        let extension = if no_context { "Sec-WebSocket-Extensions: permessage-deflate; server_no_context_takeover; client_no_context_takeover\r\n" } else if compressed { "Sec-WebSocket-Extensions: permessage-deflate\r\n" } else { "" };
        write!(io, "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: {accept}\r\n{extension}\r\n").unwrap();
        let (opcode, sent) = read_masked(io.as_mut());
        if masked {
            io.write_all(&[0x81, 0x81, 1, 2, 3, 4, b'x' ^ 1]).unwrap();
            let (opcode, close) = read_masked(io.as_mut());
            assert_eq!(opcode, 0x88);
            assert_eq!(close, 1002u16.to_be_bytes());
            return;
        }
        if corrupt {
            assert_eq!(opcode, 0xc1);
            io.write_all(&[0xc1, 1, 0xff]).unwrap();
            let (opcode, close) = read_masked(io.as_mut());
            assert_eq!(opcode, 0x88);
            assert_eq!(close, 1002u16.to_be_bytes());
            return;
        }
        if compressed {
            assert_eq!(opcode, 0xc1);
            assert_eq!(sent, [0xca, 0x48, 0xcd, 0xc9, 0xc9, 0x07, 0x00]);
            io.write_all(&[0x41, 3, 0xca, 0x48, 0xcd]).unwrap();
            if let Some((signal, release)) = pause {
                signal.try_send(()).unwrap();
                release.recv_timeout(Duration::from_secs(5)).unwrap();
            }
            io.write_all(&[0x89, 1, b'!', 0x80, 4, 0xc9, 0xc9, 0x07, 0x00]).unwrap();
            assert_eq!(read_masked(io.as_mut()), (0x8a, b"!".to_vec()));
        } else {
            assert_eq!((opcode, sent), (0x81, b"hello".to_vec()));
            io.write_all(&[0x01, 2, b'h', b'e', 0x80, 3, b'l', b'l', b'o']).unwrap();
        }
        if compressed {
            let (opcode, second) = read_masked(io.as_mut());
            assert_eq!(opcode, 0xc1);
            let expected: &[u8] = if no_context { &[0xca, 0x48, 0xcd, 0xc9, 0xc9, 0x07, 0x00] } else { &[0xca, 0x00, 0x11, 0x00, 0x00] };
            assert_eq!(second, expected);
            io.write_all(&[0xc1, expected.len() as u8]).unwrap();
            io.write_all(expected).unwrap();
        }
        let (opcode, close) = read_masked(io.as_mut());
        assert_eq!(opcode, 0x88);
        assert_eq!(close, 1000u16.to_be_bytes());
        io.write_all(&[0x88, 2, 3, 0xe8]).unwrap();
    });
    (address, worker)
}

#[test]
fn real_ws_and_wss_echo_fragmented_messages_and_close_through_socks() {
    for (secure, compressed, no_context) in [(false, false, false), (true, false, false), (false, true, false), (true, true, false), (false, true, true), (true, true, true)] {
        let (address, worker) = peer(secure, compressed, no_context, false, false, None);
        let relay = SocksConnector::new(address, TcpRelay, Arc::new(AsyncIoTimer));
        let url = format!("{}://verified.https.test:{}/socket?q=1", if secure { "wss" } else { "ws" }, if secure { 443 } else { 80 });
        let request = OpenRequest::new(url, "https://source.test", "test-browser");
        block_on(async {
            let (mut channel, _) = open(&relay, &fixture_tls(), &request).await.unwrap();
            channel.send_text("hello").await.unwrap();
            assert_eq!(channel.receive().await.unwrap(), websocket::Message::Text("hello".into()));
            if compressed {
                channel.send_text("hello").await.unwrap();
                assert_eq!(channel.receive().await.unwrap(), websocket::Message::Text("hello".into()));
            }
            channel.close(1000, "").await.unwrap();
            assert!(matches!(channel.receive().await.unwrap(), websocket::Message::Close(_)));
        });
        worker.join();
    }
}

#[test]
fn malformed_compressed_message_closes_the_live_channel() {
    let (address, worker) = peer(false, true, false, true, false, None);
    let relay = SocksConnector::new(address, TcpRelay, Arc::new(AsyncIoTimer));
    let request = OpenRequest::new("ws://verified.https.test/socket?q=1", "https://source.test", "test-browser");
    block_on(async {
        let (mut channel, _) = open(&relay, &fixture_tls(), &request).await.unwrap();
        channel.send_text("hello").await.unwrap();
        assert!(matches!(channel.receive().await, Err(websocket::ChannelError::Compression)));
        assert!(matches!(channel.receive().await, Err(websocket::ChannelError::Closed)));
    });
    worker.join();
}

#[test]
fn canceling_a_fragmented_read_preserves_the_message() {
    let (signal, seen) = smol::channel::bounded(1);
    let (resume, release) = std::sync::mpsc::sync_channel(1);
    let (address, worker) = peer(false, true, false, false, false, Some((signal, release)));
    let relay = SocksConnector::new(address, TcpRelay, Arc::new(AsyncIoTimer));
    let request = OpenRequest::new("ws://verified.https.test/socket?q=1", "https://source.test", "test-browser");
    block_on(async {
        let (mut channel, _) = open(&relay, &fixture_tls(), &request).await.unwrap();
        channel.send_text("hello").await.unwrap();
        let mut read = Box::pin(channel.receive());
        smol::future::or(async { read.as_mut().await.unwrap(); panic!("the final fragment is withheld") }, async { seen.recv().await.unwrap() }).await;
        drop(read);
        resume.send(()).unwrap();
        assert_eq!(channel.receive().await.unwrap(), websocket::Message::Text("hello".into()));
        channel.send_text("hello").await.unwrap();
        assert_eq!(channel.receive().await.unwrap(), websocket::Message::Text("hello".into()));
        channel.close(1000, "").await.unwrap();
        assert!(matches!(channel.receive().await.unwrap(), websocket::Message::Close(_)));
    });
    worker.join();
}

#[test]
fn connected_upgrade_bounds_whole_messages_but_allows_control_frames() {
    for oversized in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let worker = Worker::start(listener, move |listener| {
            let (mut peer, _) = listener.accept().unwrap();
            peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                peer.read_exact(&mut byte).unwrap();
                head.push(byte[0]);
            }
            let head = std::str::from_utf8(&head).unwrap();
            assert!(head.starts_with("GET /live?room=7 HTTP/1.1\r\n"));
            assert!(head.contains(&format!("Origin: http://{address}\r\n")));
            assert!(!head.contains("Sec-WebSocket-Extensions:"));
            let key = head.lines().find_map(|line| line.strip_prefix("Sec-WebSocket-Key: ")).unwrap();
            let hash = Sha1::digest(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11"));
            let accept = base64::engine::general_purpose::STANDARD.encode(hash);
            write!(peer, "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: {accept}\r\n\r\n").unwrap();
            assert_eq!(read_masked(&mut peer), (0x82, vec![0, 1, 255]));
            peer.write_all(b"\x01\x02ab\x89\x04ping").unwrap();
            assert_eq!(read_masked(&mut peer), (0x8a, b"ping".to_vec()));
            if oversized {
                peer.write_all(b"\x80\x02cd").unwrap();
                assert_eq!(read_masked(&mut peer), (0x88, 1009u16.to_be_bytes().to_vec()));
            } else {
                peer.write_all(b"\x80\x01c").unwrap();
                assert_eq!(read_masked(&mut peer), (0x88, Vec::new()));
                peer.write_all(b"\x88\x00").unwrap();
            }
        });
        block_on(async {
            let request = OpenRequest::new(format!("ws://{address}/live?room=7"), format!("http://{address}"), "client");
            let socket = smol::Async::<TcpStream>::connect(address).await.unwrap();
            let (mut channel, _) = websocket::upgrade(socket, &request, 3).await.unwrap();
            assert!(matches!(channel.send_text("four").await, Err(websocket::ChannelError::MessageTooLarge)));
            channel.send_binary(&[0, 1, 255]).await.unwrap();
            if oversized {
                assert!(matches!(channel.receive().await, Err(websocket::ChannelError::MessageTooLarge)));
            } else {
                assert_eq!(channel.receive().await.unwrap(), websocket::Message::Text("abc".into()));
                channel.close_without_status().await.unwrap();
                assert_eq!(channel.receive().await.unwrap(), websocket::Message::Close(Vec::new()));
            }
        });
        worker.join();
    }
}

#[test]
fn masked_server_frames_are_rejected() {
    let (address, worker) = peer(false, false, false, false, true, None);
    let relay = SocksConnector::new(address, TcpRelay, Arc::new(AsyncIoTimer));
    let request = OpenRequest::new("ws://verified.https.test/socket?q=1", "https://source.test", "test-browser");
    block_on(async {
        let (mut channel, _) = open(&relay, &fixture_tls(), &request).await.unwrap();
        channel.send_text("hello").await.unwrap();
        assert!(matches!(channel.receive().await, Err(websocket::ChannelError::Protocol)));
        assert!(matches!(channel.receive().await, Err(websocket::ChannelError::Closed)));
    });
    worker.join();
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

struct PartialDialer {
    armed: Arc<std::sync::atomic::AtomicBool>,
    emitted: Arc<std::sync::atomic::AtomicUsize>,
    observed: smol::channel::Sender<()>,
}

struct PartialStream<S> {
    stream: S,
    armed: Arc<std::sync::atomic::AtomicBool>,
    emitted: Arc<std::sync::atomic::AtomicUsize>,
    observed: smol::channel::Sender<()>,
}

impl socks_egress::RelayDialer for PartialDialer {
    type Stream = PartialStream<<TcpRelay as socks_egress::RelayDialer>::Stream>;
    type Connect = std::pin::Pin<Box<dyn std::future::Future<Output = io::Result<Self::Stream>> + Send>>;

    fn connect(&self, relay: std::net::SocketAddr) -> Self::Connect {
        let connect = socks_egress::RelayDialer::connect(&TcpRelay, relay);
        let armed = Arc::clone(&self.armed);
        let emitted = Arc::clone(&self.emitted);
        let observed = self.observed.clone();
        Box::pin(async move { Ok(PartialStream { stream: connect.await?, armed, emitted, observed }) })
    }
}

impl<S: futures_lite::io::AsyncRead + Unpin> futures_lite::io::AsyncRead for PartialStream<S> {
    fn poll_read(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>, output: &mut [u8]) -> std::task::Poll<io::Result<usize>> {
        std::pin::Pin::new(&mut self.stream).poll_read(cx, output)
    }
}

impl<S: futures_lite::io::AsyncWrite + Unpin> futures_lite::io::AsyncWrite for PartialStream<S> {
    fn poll_write(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>, input: &[u8]) -> std::task::Poll<io::Result<usize>> {
        use std::sync::atomic::Ordering;
        use std::task::Poll;
        if !self.armed.load(Ordering::SeqCst) {
            return std::pin::Pin::new(&mut self.stream).poll_write(cx, input);
        }
        let emitted = self.emitted.load(Ordering::SeqCst);
        if emitted >= 3 { return Poll::Pending; }
        let limit = input.len().min(3 - emitted);
        match std::pin::Pin::new(&mut self.stream).poll_write(cx, &input[..limit]) {
            Poll::Ready(Ok(count)) => {
                let previous = self.emitted.fetch_add(count, Ordering::SeqCst);
                if previous + count == 3 { self.observed.try_send(()).unwrap(); }
                Poll::Ready(Ok(count))
            }
            result => result,
        }
    }

    fn poll_flush(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<io::Result<()>> {
        std::pin::Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_close(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<io::Result<()>> {
        std::pin::Pin::new(&mut self.stream).poll_close(cx)
    }
}

#[test]
fn canceling_a_partially_written_frame_prevents_all_channel_operations() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    for compressed in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let worker = Worker::start(listener, move |listener| {
            let mut stream = accept_socks(listener);
            let mut request = Vec::new();
            let mut byte = [0; 1];
            while !request.ends_with(b"\r\n\r\n") { stream.read_exact(&mut byte).unwrap(); request.push(byte[0]); }
            let head = std::str::from_utf8(&request).unwrap();
            let key = head.lines().find_map(|line| line.strip_prefix("Sec-WebSocket-Key: ")).unwrap();
            let mut hash = Sha1::new();
            hash.update(key.as_bytes());
            hash.update(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
            let accept = base64::engine::general_purpose::STANDARD.encode(hash.finalize());
            let extension = if compressed { "Sec-WebSocket-Extensions: permessage-deflate\r\n" } else { "" };
            write!(stream, "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: {accept}\r\n{extension}\r\n").unwrap();
            let mut prefix = [0; 3];
            stream.read_exact(&mut prefix).unwrap();
            assert_eq!(prefix[0], if compressed { 0xc1 } else { 0x81 });
            assert_ne!(prefix[1] & 0x80, 0, "the partial client frame is masked");
            assert_eq!(stream.read(&mut byte).unwrap(), 0, "no later operation completed the frame");
        });
        let armed = Arc::new(AtomicBool::new(false));
        let emitted = Arc::new(AtomicUsize::new(0));
        let (signal, observed) = smol::channel::bounded(1);
        let dialer = PartialDialer { armed: Arc::clone(&armed), emitted: Arc::clone(&emitted), observed: signal };
        let relay = SocksConnector::new(address, dialer, Arc::new(AsyncIoTimer));
        let request = OpenRequest::new("ws://verified.https.test/", "https://source.test", "test-browser");
        block_on(async {
            let (mut channel, _) = open(&relay, &fixture_tls(), &request).await.unwrap();
            armed.store(true, Ordering::SeqCst);
            let mut send = Box::pin(channel.send_text("hello"));
            smol::future::or(
                async { send.as_mut().await.unwrap(); panic!("the frame writer is blocked") },
                async { observed.recv().await.unwrap() },
            ).await;
            drop(send);
            assert_eq!(emitted.load(Ordering::SeqCst), 3);
            assert!(matches!(futures_lite::future::poll_once(channel.send_text("again")).await, Some(Err(websocket::ChannelError::Closed))));
            assert!(matches!(futures_lite::future::poll_once(channel.send_binary(b"again")).await, Some(Err(websocket::ChannelError::Closed))));
            assert!(matches!(futures_lite::future::poll_once(channel.receive()).await, Some(Err(websocket::ChannelError::Closed))));
            assert!(matches!(futures_lite::future::poll_once(channel.close(1000, "")).await, Some(Err(websocket::ChannelError::Closed))));
            assert_eq!(emitted.load(Ordering::SeqCst), 3);
        });
        worker.join();
    }
}
