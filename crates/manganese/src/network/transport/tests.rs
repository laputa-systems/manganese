use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::fd::OwnedFd;
use std::process::{Command, Stdio};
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

fn received_frame(plain: &[u8], stream: u32, kind: u8) -> bool {
    if plain.len() < PREFACE.len() { return false; }
    let mut frames = plain.strip_prefix(PREFACE).expect("expected the HTTP/2 client preface");
    while frames.len() >= 9 {
        let length = u32::from_be_bytes([0, frames[0], frames[1], frames[2]]) as usize;
        if frames.len() < length + 9 { return false; }
        if frames[3] == kind && frames[5..9] == stream.to_be_bytes() {
            match kind {
                1 => assert_eq!(frames[4] & 5, 5),
                3 => assert_eq!(&frames[9..9 + length], &8_u32.to_be_bytes()),
                _ => panic!("unexpected frame type {kind}"),
            }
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
enum Exchange { Http11, NoAlpn, H2, Compressed, ShortBody, Reuse, Multiplex, GoAway }

fn origin(peer: TcpStream, case: Exchange) -> usize {
    origin_when(peer, case, || {})
}

fn origin_when(mut peer: TcpStream, case: Exchange, release: impl FnOnce()) -> usize {
    let protocol = match case {
        Exchange::Http11 => Some(ApplicationProtocol::Http11),
        Exchange::NoAlpn => None,
        Exchange::H2 | Exchange::Compressed | Exchange::ShortBody | Exchange::Reuse | Exchange::Multiplex | Exchange::GoAway => Some(ApplicationProtocol::Http2),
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
    let mut receive = |peer: &mut TcpStream, tls: &mut Connection<ServerSide, Tcp>, stream, kind| loop {
        if h2 && received_frame(&plain, stream, kind) { break; }
        let mut buffer = [0; 8192];
        let count = peer.read(&mut buffer).unwrap();
        assert_ne!(count, 0, "network worker closed early");
        let mut bytes = &buffer[..count];
        while !bytes.is_empty() { input.read(&mut bytes).unwrap(); }
        let mut output = Vec::new();
        tls.read_tls(&mut input, &mut output).handle_all(&mut plain).unwrap();
        peer.write_all(&output).unwrap();
        if !h2 && plain.ends_with(b"\r\n\r\n") {
            assert!(plain.starts_with(b"GET /test?x=1 HTTP/1.1\r\n"));
            break;
        }
    };
    receive(&mut peer, &mut tls, 1, 1);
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
    if case == Exchange::Multiplex {
        for stream in [3, 5, 7, 9] { receive(&mut peer, &mut tls, stream, 1); }
        release();
        let mut reply = Vec::new();
        frame(&mut reply, 3, 1, 4, b"\x88");
        frame(&mut reply, 3, 0, 0, b"partial");
        frame(&mut reply, 5, 1, 4, b"\x88");
        frame(&mut reply, 5, 0, 1, b"second");
        frame(&mut reply, 9, 3, 0, &2_u32.to_be_bytes());
        let mut output = Vec::new();
        tls.write(rustls::crypto::cipher::OutboundPlain::from(reply.as_slice()), &mut output).unwrap();
        peer.write_all(&output).unwrap();
        receive(&mut peer, &mut tls, 3, 3);
        for (stream, data) in [(7, b"third".as_slice()), (11, b"final")] {
            if stream == 11 { receive(&mut peer, &mut tls, 11, 1); }
            reply.clear();
            frame(&mut reply, stream, 1, 4, b"\x88");
            frame(&mut reply, stream, 0, 1, data);
            output.clear();
            tls.write(rustls::crypto::cipher::OutboundPlain::from(reply.as_slice()), &mut output).unwrap();
            peer.write_all(&output).unwrap();
        }
    }
    if case == Exchange::Reuse {
        for (stream, data) in [(3, b"style".as_slice()), (5, b"script"), (7, b"xhr")] {
            receive(&mut peer, &mut tls, u32::from(stream), 1);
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

const CHILD: &str = "MANGANESE_TEST_LOCAL_TLS";

fn fixture() -> (TcpStream, child::Worker, OwnedFd) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let peer = listener.accept().unwrap().0;
    let (worker, pid) = test_worker("negotiate_verified_https", Stdio::from(OwnedFd::from(client)));
    (peer, worker, pid)
}

fn test_worker(test: &str, error: Stdio) -> (child::Worker, OwnedFd) {
    let (control, child) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap();
    let worker = Command::new(std::env::current_exe().unwrap())
        .arg("--exact").arg(format!("network::transport::tests::{test}"))
        .stdin(Stdio::from(child)).stderr(error).stdout(Stdio::null())
        .env_clear().env(CHILD, "1").spawn().unwrap();
    let pid = Pid::from_child(&worker);
    let worker = child::Worker::network_fixture(control, worker);
    (worker, pidfd_open(pid, PidfdFlags::empty()).unwrap())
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
        let (peer, worker, pid) = fixture();
        let mut request = Request {
            agent: Default::default(), kind: Kind::Document, url: "https://verified.https.test/test?x=1#ignored".into(), referer: String::new(),
            cookie: String::new(), cache_load: http1::request::CacheLoad::Normal, validators: Default::default(),
        };
        if case == Exchange::Reuse {
            let slot = crate::network::connection::Slot::default();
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
        let control = &worker.socket;
        wire::start(control, wire::Turn::FIRST, &request).unwrap();
        let encoded_len = origin(peer, case);
        crate::interrupt::wait(control, rustix::event::PollFlags::IN, Some(Instant::now() + TIMEOUT), || false).unwrap();
        let response = wire::response(control, wire::Turn::FIRST, Kind::Document, true);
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
            wire::start(control, next, &request).unwrap();
            crate::interrupt::wait(control, rustix::event::PollFlags::IN, Some(Instant::now() + TIMEOUT), || false).unwrap();
            let failure = wire::response(control, next, Kind::Document, true).err().unwrap();
            if case == Exchange::Compressed {
                assert_eq!(failure.to_string(), "net::ERR_INVALID_RESPONSE");
            } else {
                assert_eq!(failure.kind(), io::ErrorKind::NotConnected, "{failure}");
            }
        }
        rustix::net::shutdown(control, rustix::net::Shutdown::Write).unwrap();
        smol::block_on(worker.finish(Instant::now() + TIMEOUT)).unwrap();
    }
}

fn test_request(kind: Kind) -> Request {
    Request {
        agent: Default::default(), kind, url: "https://verified.https.test/test".into(), referer: String::new(),
        cookie: String::new(), cache_load: http1::request::CacheLoad::Normal, validators: Default::default(),
    }
}

fn completed(socket: &impl std::os::fd::AsFd, turn: wire::Turn, body: &[u8]) {
    let head = HttpResponseHeaders::from_mojo(b"HTTP/2.0 200 OK\0\0").unwrap();
    wire::finish(socket, turn, Ok(Response {
        head, certificates: vec![LEAF.to_vec()], encoded_len: body.len(), body: body.to_vec(),
    })).unwrap();
}

#[test]
fn a_closed_connection_redials_and_the_replacement_expires() {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};

    let slot = crate::network::connection::Slot::default();
    let request = test_request(Kind::Document);
    let parsed = RequestUrl::parse(&request.url).unwrap();
    let mut previous = None;
    for attempt in 0..2 {
        let before = Instant::now();
        let (peer, worker, pid) = fixture();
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

#[test]
fn one_connection_can_complete_out_of_order_and_cancel_one_incomplete_stream() {
    use smol::future::poll_once;

    let slot = crate::network::connection::Slot::default();
    let (peer, worker, pid) = fixture();
    let mut request = test_request(Kind::Document);
    let deadline = Instant::now() + TIMEOUT;
    let parsed = RequestUrl::parse(&request.url).unwrap();
    std::thread::scope(|scope| {
        let (release, ready) = std::sync::mpsc::channel();
        scope.spawn(move || origin_when(peer, Exchange::Multiplex, || ready.recv_timeout(TIMEOUT).unwrap()));
        smol::block_on(async {
            let (_, original) = slot.exchange_with(&parsed, &request, deadline, &|| false, async { Ok(worker) }).await.unwrap();
            assert!(!original.reused);
            request.kind = Kind::Xhr;
            let fetch = || slot.exchange_with(&parsed, &request, deadline, &|| false, async {
                Err(io::Error::other("unexpected extra connection"))
            });
            let mut first = Box::pin(fetch());
            assert!(poll_once(&mut first).await.is_none());
            slot.expire(Instant::now() + Duration::from_secs(30));
            let mut second = Box::pin(fetch());
            assert!(poll_once(&mut second).await.is_none(), "second stream must share the connection");
            let mut third = Box::pin(fetch());
            assert!(poll_once(&mut third).await.is_none());
            let mut fourth = Box::pin(fetch());
            assert!(poll_once(&mut fourth).await.is_none());
            let full = fetch().await.err().unwrap();
            assert_eq!(full.kind(), io::ErrorKind::QuotaExceeded);
            release.send(()).unwrap();
            let reset = fourth.await.err().unwrap();
            assert_eq!(reset.to_string(), "net::ERR_INVALID_RESPONSE");
            let (body, link) = second.await.unwrap();
            assert_eq!(body.body, b"second");
            assert!(link.reused);
            assert_eq!(link.id, original.id);
            drop(first);
            let (body, link) = third.await.unwrap();
            assert_eq!(body.body, b"third");
            assert_eq!(link.id, original.id);
            let (body, link) = fetch().await.unwrap();
            assert_eq!(body.body, b"final");
            assert_eq!(link.id, original.id);
        });
    });
    slot.close();
    crate::interrupt::wait(&pid, rustix::event::PollFlags::IN, Some(deadline), || false).unwrap();
}

#[test]
fn a_late_reply_is_discarded_only_once() {
    use wire::Turn;

    if std::env::var_os(CHILD).is_some() {
        let socket = child::channel().unwrap();
        let reply = |turn, byte| completed(&socket, turn, &[byte]);
        wire::request(&socket, Turn::FIRST).unwrap();
        reply(Turn::FIRST, 1);
        let canceled = Turn::FIRST.next().unwrap();
        wire::request(&socket, canceled).unwrap();
        assert!(matches!(wire::command(&socket), Ok(wire::Command::Cancel(turn)) if turn == canceled));
        let live = canceled.next().unwrap();
        wire::request(&socket, live).unwrap();
        reply(canceled, 2);
        reply(live, 3);
        wire::request(&socket, live.next().unwrap()).unwrap();
        reply(canceled, 2);
        return;
    }

    let slot = crate::network::connection::Slot::default();
    let (worker, pid) = test_worker("a_late_reply_is_discarded_only_once", Stdio::inherit());
    let request = test_request(Kind::Xhr);
    let deadline = Instant::now() + TIMEOUT;
    let parsed = RequestUrl::parse(&request.url).unwrap();
    smol::block_on(async {
        let (first, _) = slot.exchange_with(&parsed, &request, deadline, &|| false, async { Ok(worker) }).await.unwrap();
        assert_eq!(first.body, [1]);
        let fetch = || slot.exchange_with(&parsed, &request, deadline, &|| false, async {
            Err(io::ErrorKind::ConnectionRefused.into())
        });
        assert!(smol::future::poll_once(fetch()).await.is_none());
        assert_eq!(fetch().await.unwrap().0.body, [3]);
        assert_eq!(fetch().await.err().unwrap().kind(), io::ErrorKind::InvalidData);
        assert_eq!(fetch().await.err().unwrap().kind(), io::ErrorKind::ConnectionRefused);
    });
    crate::interrupt::wait(&pid, rustix::event::PollFlags::IN, Some(deadline), || false).unwrap();
}

#[test]
fn canceled_turns_retire_the_worker_on_exhaustion_or_failed_delivery() {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};

    if std::env::var_os(CHILD).is_some() {
        let socket = child::channel().unwrap();
        wire::request(&socket, wire::Turn::FIRST).unwrap();
        completed(&socket, wire::Turn::FIRST, &[]);
        std::thread::park_timeout(TIMEOUT);
        return;
    }

    let request = test_request(Kind::Xhr);
    let parsed = RequestUrl::parse(&request.url).unwrap();
    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum End { Exhausted, WithSibling, Broken }
    for end in [End::Exhausted, End::WithSibling, End::Broken] {
        let slot = crate::network::connection::Slot::default();
        let (worker, pid) = test_worker("canceled_turns_retire_the_worker_on_exhaustion_or_failed_delivery", Stdio::inherit());
        let control = rustix::io::dup(&worker.socket).unwrap();
        let deadline = Instant::now() + TIMEOUT;
        let exited = || {
            let zero = Timespec { tv_sec: 0, tv_nsec: 0 };
            poll(&mut [PollFd::new(&pid, PollFlags::IN)], Some(&zero)).unwrap() != 0
        };
        smol::block_on(async {
            slot.exchange_with(&parsed, &request, deadline, &|| false, async { Ok(worker) }).await.unwrap();
            let fetch = || slot.exchange_with(&parsed, &request, deadline, &|| false, async {
                Err(io::ErrorKind::ConnectionRefused.into())
            });
            let mut sibling = None;
            for number in 2..=32 {
                let mut pending = Box::pin(fetch());
                assert!(smol::future::poll_once(&mut pending).await.is_none());
                assert!(!exited());
                if end == End::Broken {
                    rustix::net::shutdown(&control, rustix::net::Shutdown::Write).unwrap();
                    break;
                }
                if end == End::WithSibling && number == 2 {
                    sibling = Some(pending);
                    let mut invalid = test_request(Kind::Xhr);
                    invalid.cookie = "one=1\r\ntwo=2".into();
                    let result = slot.exchange_with(&parsed, &invalid, deadline, &|| false, async {
                        Err(io::ErrorKind::ConnectionRefused.into())
                    }).await;
                    assert_eq!(result.err().unwrap().kind(), io::ErrorKind::InvalidData);
                }
            }
            if let Some(mut earlier) = sibling {
                assert!(!exited(), "worker exited with an active sibling");
                assert!(smol::future::poll_once(&mut earlier).await.is_none());
            }
            assert!(exited(), "retained a worker after cancellation ({end:?})");
            assert_eq!(fetch().await.err().unwrap().kind(), io::ErrorKind::ConnectionRefused);
        });
    }
}

#[test]
fn a_transport_timeout_retires_the_driver_without_replaying_the_request() {
    struct Timeout;

    impl Read for Timeout {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> { Err(io::ErrorKind::TimedOut.into()) }
    }

    impl Write for Timeout {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> { Ok(bytes.len()) }
        fn flush(&mut self) -> io::Result<()> { Ok(()) }
    }

    if std::env::var_os(CHILD).is_some() {
        let socket = Async::new(child::channel().unwrap()).unwrap();
        let executor = LocalExecutor::new();
        smol::block_on(async {
            let (client, connection) = h2_client::connect(smol::io::AssertAsync::new(Timeout)).await.unwrap();
            let driver = executor.spawn(connection);
            while !driver.is_finished() { executor.tick().await; }
            let streams = Http2 { authority: "verified.https.test".into(), client, chain: vec![LEAF.to_vec()] };
            let session = Session { streams, driver };
            socket.read_with(|fd| wire::request(fd, wire::Turn::FIRST)).await.unwrap();
            completed(socket.get_ref(), wire::Turn::FIRST, &[]);
            session.serve(&socket).await.unwrap();
        });
        return;
    }

    let (worker, pid) = test_worker("a_transport_timeout_retires_the_driver_without_replaying_the_request", Stdio::inherit());
    let slot = crate::network::connection::Slot::default();
    let request = test_request(Kind::Xhr);
    let parsed = RequestUrl::parse(&request.url).unwrap();
    let deadline = Instant::now() + TIMEOUT;
    smol::block_on(async {
        slot.exchange_with(&parsed, &request, deadline, &|| false, async { Ok(worker) }).await.unwrap();
        let fetch = || slot.exchange_with(&parsed, &request, deadline, &|| false, async {
            Err(io::ErrorKind::ConnectionRefused.into())
        });
        assert_eq!(fetch().await.err().unwrap().kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(fetch().await.err().unwrap().kind(), io::ErrorKind::ConnectionRefused);
    });
    crate::interrupt::wait(&pid, rustix::event::PollFlags::IN, Some(deadline), || false).unwrap();
}
