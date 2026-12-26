use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::fd::OwnedFd;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use rustls::crypto::{Credentials, Identity, SingleCredential};
use rustls::enums::ApplicationProtocol;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{Connection, ServerConfig, ServerSide, Tcp, VecInput};
use rustix::process::{Pid, PidfdFlags, pidfd_open};
use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair};
use tls_client::{TrustEntry, TrustKind};

use super::*;

const ROOT: &[u8] = include_bytes!("../../../../asm-headless-fetch/data/root.der");
const LEAF: &[u8] = include_bytes!("../../../../asm-headless-fetch/data/leaf.der");
const KEY: &[u8] = include_bytes!("../../../../asm-headless-fetch/data/leaf.key.der");
const PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
const TIMEOUT: Duration = Duration::from_secs(8);

fn received_headers(plain: &[u8], stream: u32) -> bool {
    if plain.len() < PREFACE.len() { return false; }
    let mut frames = plain.strip_prefix(PREFACE).expect("expected the HTTP/2 client preface");
    while frames.len() >= 9 {
        let length = u32::from_be_bytes([0, frames[0], frames[1], frames[2]]) as usize;
        if frames.len() < length + 9 { return false; }
        if frames[3] == 1 && frames[5..9] == stream.to_be_bytes() {
            assert_eq!(frames[4] & 5, 5);
            return true;
        }
        frames = &frames[length + 9..];
    }
    false
}

fn frame(output: &mut Vec<u8>, stream: u8, kind: u8, flags: u8, payload: &[u8]) {
    let length = u8::try_from(payload.len()).unwrap();
    output.extend_from_slice(&[0, 0, length, kind, flags, 0, 0, 0, stream]);
    output.extend_from_slice(payload);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Exchange { Http11, NoAlpn, H2, Compressed, ShortBody, Reuse, GoAway }

fn origin(mut peer: TcpStream, case: Exchange) -> usize {
    let protocol = match case {
        Exchange::Http11 => Some(ApplicationProtocol::Http11),
        Exchange::NoAlpn => None,
        Exchange::H2 | Exchange::Compressed | Exchange::ShortBody | Exchange::Reuse | Exchange::GoAway => Some(ApplicationProtocol::Http2),
    };
    peer.set_read_timeout(Some(TIMEOUT)).unwrap();
    peer.set_write_timeout(Some(TIMEOUT)).unwrap();
    let provider = Arc::new(rustls_graviola::default_provider());
    let key = provider.key_provider.load_private_key(PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(KEY.to_vec()))).unwrap();
    let identity = Identity::from_cert_chain(vec![CertificateDer::from(LEAF.to_vec())]).unwrap();
    let credentials = Credentials::new_unchecked(Arc::new(identity), key);
    let mut config = ServerConfig::builder(provider).with_no_client_auth()
        .with_server_credential_resolver(Arc::new(SingleCredential::from(credentials))).unwrap();
    config.alpn_protocols = protocol.iter().cloned().collect();
    let mut tls: Connection<ServerSide, Tcp> = Connection::new(Arc::new(config)).unwrap();
    let mut input = VecInput::default();
    let mut plain = Vec::new();
    let h2 = protocol == Some(ApplicationProtocol::Http2);
    let mut receive = |peer: &mut TcpStream, tls: &mut Connection<ServerSide, Tcp>, stream| loop {
        let mut buffer = [0; 8192];
        let count = peer.read(&mut buffer).unwrap();
        assert_ne!(count, 0, "network worker closed early");
        let mut bytes = &buffer[..count];
        while !bytes.is_empty() { input.read(&mut bytes).unwrap(); }
        let mut output = Vec::new();
        tls.read_tls(&mut input, &mut output).handle_all(&mut plain).unwrap();
        peer.write_all(&output).unwrap();
        let sent = if h2 { received_headers(&plain, stream) } else { plain.ends_with(b"\r\n\r\n") };
        if sent {
            if !h2 { assert!(plain.starts_with(b"GET /test?x=1 HTTP/1.1\r\n")); }
            break;
        }
    };
    receive(&mut peer, &mut tls, 1);
    assert_eq!(tls.alpn_protocol(), protocol.as_ref());
    let mut reply = Vec::new();
    let mut body = b"page".to_vec();
    if h2 {
        reply.extend_from_slice(&[0, 0, 0, 4, 0, 0, 0, 0, 0]);
        // RFC 7541 Appendix A. Index 8 is :status 200. Names 31, 26
        // and 28 are content-type, content-encoding and content-length.
        let mut fields = b"\x88\x0f\x10\x09text/html".to_vec();
        if case == Exchange::Compressed {
            use zlib_rs::{Deflate, DeflateFlush, Status};
            let mut gzip = Deflate::new(6, true, 31);
            let mut encoded = vec![0; 128];
            assert_eq!(gzip.compress(&body, &mut encoded, DeflateFlush::Finish).unwrap(), Status::StreamEnd);
            encoded.truncate(gzip.total_out() as usize);
            body = encoded;
            fields.extend_from_slice(b"\x0f\x0b\x04gzip");
        }
        let length = (body.len() + usize::from(case == Exchange::ShortBody)).to_string();
        fields.extend_from_slice(&[0x0f, 0x0d, length.len() as u8]);
        fields.extend_from_slice(length.as_bytes());
        frame(&mut reply, 1, 1, 4, &fields);
        frame(&mut reply, 1, 0, 0, &body[..2]);
        frame(&mut reply, 1, 0, 1, &body[2..]);
        if case == Exchange::GoAway { frame(&mut reply, 0, 7, 0, &[0, 0, 0, 1, 0, 0, 0, 0]); }
    } else {
        reply.extend_from_slice(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 4\r\n\r\npage");
    }
    let mut output = Vec::new();
    tls.write(rustls::crypto::cipher::OutboundPlain::from(reply.as_slice()), &mut output).unwrap();
    peer.write_all(&output).unwrap();
    if case == Exchange::Reuse {
        for (stream, data) in [(3, b"style".as_slice()), (5, b"script"), (7, b"xhr")] {
            receive(&mut peer, &mut tls, u32::from(stream));
            let mut reply = Vec::new();
            frame(&mut reply, stream, 1, 4, b"\x88");
            frame(&mut reply, stream, 0, 1, data);
            let mut output = Vec::new();
            tls.write(rustls::crypto::cipher::OutboundPlain::from(reply.as_slice()), &mut output).unwrap();
            peer.write_all(&output).unwrap();
        }
    }
    body.len()
}

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

const CHILD: &str = "MANGANESE_TEST_LOCAL_TLS";

fn fixture() -> (TcpStream, OwnedFd, Child) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let peer = listener.accept().unwrap().0;
    let (control, child) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap();
    let worker = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "network::transport::tests::negotiate_verified_https"])
        .stdin(Stdio::from(child)).stderr(Stdio::from(OwnedFd::from(client))).stdout(Stdio::null())
        .env_clear().env(CHILD, "1").spawn().unwrap();
    (peer, control, worker)
}

#[test]
fn negotiate_verified_https() {
    if std::env::var_os(CHILD).is_some() {
        let policy = CertificatePolicy::new(vec![TrustEntry {
            kind: TrustKind::Anchor, der: ROOT.to_vec(), dns_names: Vec::new(), cidrs: Vec::new(),
        }]).with_verification_time(1_796_860_800);
        let stream = TcpStream::from(rustix::io::dup(io::stderr()).unwrap());
        std::process::exit(if serve(stream, policy).is_ok() { 0 } else { 1 });
    }
    for case in [Exchange::Reuse, Exchange::Http11, Exchange::NoAlpn, Exchange::H2, Exchange::Compressed, Exchange::ShortBody, Exchange::GoAway] {
        let (peer, control, worker) = fixture();
        let mut request = Request {
            kind: Kind::Document, url: "https://verified.https.test/test?x=1#ignored".into(), referer: String::new(),
            cookie: String::new(), cache_load: http1::request::CacheLoad::Normal, validators: Default::default(),
        };
        if case == Exchange::Reuse {
            let slot = crate::network::connection::Slot::default();
            let pid = pidfd_open(Pid::from_raw(worker.id() as i32).unwrap(), PidfdFlags::empty()).unwrap();
            let worker = child::Worker::network_fixture(control, worker);
            std::thread::scope(|scope| {
                scope.spawn(move || origin(peer, case));
                let deadline = Instant::now() + TIMEOUT;
                let parsed = RequestUrl::parse(&request.url).unwrap();
                let first = slot.exchange_with(&parsed, &request, deadline, &|| false, async { Ok(worker) });
                let (response, transfer) = smol::block_on(first).unwrap();
                assert_eq!(response.body, b"page");
                assert!(!transfer.reused);
                for (kind, name) in [(Kind::Style, "style"), (Kind::Script, "script"), (Kind::Xhr, "xhr")] {
                    request.kind = kind;
                    request.url = format!("https://verified.https.test/{name}");
                    request.cookie = format!("turn={name}");
                    let parsed = RequestUrl::parse(&request.url).unwrap();
                    let (response, link) = smol::block_on(slot.exchange(&parsed, &request, deadline, &|| false)).unwrap();
                    assert_eq!(link.id, transfer.id);
                    assert!(link.reused);
                    assert_eq!(response.certificates[0], LEAF);
                    assert_eq!(response.body, name.as_bytes());
                }
            });
            let checks = std::cell::Cell::new(0);
            let stopped = || {
                checks.set(checks.get() + 1);
                checks.get() > 1
            };
            let parsed = RequestUrl::parse(&request.url).unwrap();
            let retry = slot.exchange(&parsed, &request, Instant::now() + TIMEOUT, &stopped);
            let error = smol::block_on(retry).err().unwrap();
            assert_eq!(error.kind(), io::ErrorKind::ConnectionAborted);
            assert_eq!(checks.get(), 2);
            crate::interrupt::wait(&pid, rustix::event::PollFlags::IN, Some(Instant::now() + TIMEOUT), || false).unwrap();
            continue;
        }
        let mut worker = Running(worker);
        wire::start(&control, wire::Turn::FIRST, &request).unwrap();
        let pid = pidfd_open(Pid::from_raw(worker.0.id() as i32).unwrap(), PidfdFlags::empty()).unwrap();
        let encoded_len = origin(peer, case);
        crate::interrupt::wait(&control, rustix::event::PollFlags::IN, Some(Instant::now() + TIMEOUT), || false).unwrap();
        let response = wire::response(&control, wire::Turn::FIRST, Kind::Document, true);
        if case == Exchange::ShortBody {
            assert_eq!(response.err().unwrap().to_string(), "net::ERR_INVALID_RESPONSE");
        } else {
            let response = response.unwrap();
            let h2 = matches!(case, Exchange::H2 | Exchange::Compressed | Exchange::GoAway);
            assert_eq!(response.head.version().major, if h2 { 2 } else { 1 });
            assert_eq!(response.head.response_code(), 200);
            assert_eq!(response.head.normalized_header(b"Content-Type").unwrap(), b"text/html");
            assert_eq!(response.body, b"page");
            assert_eq!(response.encoded_len, encoded_len);
            assert_eq!(response.certificates[0], LEAF);
        }
        if matches!(case, Exchange::H2 | Exchange::Compressed | Exchange::GoAway) {
            let next = wire::Turn::FIRST.next().unwrap();
            if case == Exchange::Compressed { request.url = "https://other.https.test/script".into(); }
            wire::start(&control, next, &request).unwrap();
            crate::interrupt::wait(&control, rustix::event::PollFlags::IN, Some(Instant::now() + TIMEOUT), || false).unwrap();
            let failure = wire::response(&control, next, Kind::Document, true).err().unwrap();
            if case == Exchange::Compressed {
                assert_eq!(failure.to_string(), "net::ERR_INVALID_RESPONSE");
            } else {
                assert_eq!(failure.kind(), io::ErrorKind::NotConnected, "{failure}");
            }
        }
        drop(control);
        crate::interrupt::wait(&pid, rustix::event::PollFlags::IN, Some(Instant::now() + TIMEOUT), || false).unwrap();
        assert!(worker.0.wait().unwrap().success());
    }
}

#[test]
fn a_closed_connection_redials_and_the_replacement_expires() {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};

    let slot = crate::network::connection::Slot::default();
    let request = Request {
        kind: Kind::Document, url: "https://verified.https.test/test".into(), referer: String::new(),
        cookie: String::new(), cache_load: http1::request::CacheLoad::Normal, validators: Default::default(),
    };
    let parsed = RequestUrl::parse(&request.url).unwrap();
    let mut previous = None;
    for attempt in 0..2 {
        let before = Instant::now();
        let (peer, control, child) = fixture();
        let pid = pidfd_open(Pid::from_raw(child.id() as i32).unwrap(), PidfdFlags::empty()).unwrap();
        let worker = child::Worker::network_fixture(control, child);
        let (response, transfer) = std::thread::scope(|scope| {
            scope.spawn(move || origin(peer, Exchange::H2));
            let fresh = async { Ok(worker) };
            smol::block_on(slot.exchange_with(&parsed, &request, before + TIMEOUT, &|| false, fresh)).unwrap()
        });
        assert_eq!(response.body, b"page");
        assert!(!transfer.reused);
        assert_ne!(transfer.id, 0);
        assert_ne!(Some(transfer.id), previous);
        previous = Some(transfer.id);
        slot.expire(before + Duration::from_secs(19));
        let zero = Timespec { tv_sec: 0, tv_nsec: 0 };
        assert_eq!(poll(&mut [PollFd::new(&pid, PollFlags::IN)], Some(&zero)).unwrap(), 0);
        if attempt == 1 {
            slot.expire(Instant::now() + Duration::from_secs(20));
            assert_eq!(poll(&mut [PollFd::new(&pid, PollFlags::IN)], Some(&zero)).unwrap(), 1);
        }
    }
}
