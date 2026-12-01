use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use asm_headless_fetch::{
    Cdp, Closing, FetchError, HttpsOrigin, NavigationService, NetLog, OriginScript, Presented, RelayMode, endpoint, fixture_tls, http_get, https_navigate_through_traced, spawn_relay,
};
use devtools_endpoint::handler::Session;
use devtools_endpoint::launch;

const CAPTURE: &str = include_str!("../data/cdp/browser-https.json");
const PAGE: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 20\r\nConnection: close\r\n\r\n<!doctype html>ok!!!";
const CLIENT_KEY: [u8; 4] = [0x11, 0x22, 0x33, 0x44];

fn capture() -> Vec<String> {
    CAPTURE.lines().filter(|line| !line.is_empty() && !line.starts_with('#')).map(str::to_owned).collect()
}

fn completion(service: &NavigationService) -> asm_headless_fetch::NavigationCompletion {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(result) = service.take_completion(launch::PAGE_ID) {
            return result;
        }
        assert!(std::time::Instant::now() < deadline, "the navigation did not terminate");
        std::thread::yield_now();
    }
}

struct Client {
    stream: TcpStream,
}

impl Client {
    fn open(address: SocketAddr, path: &str) -> Self {
        let stream = TcpStream::connect(address).expect("the endpoint accepts the session");
        stream.set_read_timeout(Some(Duration::from_millis(500))).expect("a bounded session read");
        let mut client = Self { stream };
        client.handshake(path);
        client
    }

    fn handshake(&mut self, path: &str) {
        write!(
            self.stream,
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
        )
        .expect("the handshake is sent");
        let mut response = Vec::new();
        while !response.ends_with(b"\r\n\r\n") {
            let mut byte = [0u8; 1];
            self.stream.read_exact(&mut byte).expect("the handshake answer");
            response.push(byte[0]);
        }
        let response = String::from_utf8(response).expect("a UTF-8 handshake");
        assert!(response.starts_with("HTTP/1.1 101 WebSocket Protocol Handshake\r\n"), "{response}");
        assert!(response.contains("\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n"), "{response}");
    }

    fn send_text(&mut self, payload: &[u8]) {
        assert!(payload.len() <= 125, "a short test message");
        let mut frame = vec![0x81, 0x80 | payload.len() as u8];
        frame.extend_from_slice(&CLIENT_KEY);
        frame.extend(payload.iter().enumerate().map(|(index, byte)| byte ^ CLIENT_KEY[index % 4]));
        self.stream.write_all(&frame).expect("the message is sent");
    }

    fn read_frame(&mut self) -> (u8, Vec<u8>) {
        let mut head = [0u8; 2];
        self.stream.read_exact(&mut head).expect("a server frame");
        assert_eq!(head[1] & 0x80, 0, "the endpoint writes unmasked frames");
        let length = match head[1] & 0x7f {
            126 => {
                let mut bytes = [0u8; 2];
                self.stream.read_exact(&mut bytes).expect("an extended length");
                usize::from(u16::from_be_bytes(bytes))
            }
            127 => {
                let mut bytes = [0u8; 8];
                self.stream.read_exact(&mut bytes).expect("an extended length");
                usize::try_from(u64::from_be_bytes(bytes)).expect("a frame length")
            }
            length => usize::from(length),
        };
        let mut payload = vec![0u8; length];
        self.stream.read_exact(&mut payload).expect("a frame payload");
        (head[0], payload)
    }

    fn read_text(&mut self) -> String {
        let (opcode, payload) = self.read_frame();
        assert_eq!(opcode, 0x81, "the endpoint writes text frames");
        String::from_utf8(payload).expect("a UTF-8 CDP message")
    }

    fn assert_idle(&mut self) {
        let mut byte = [0u8; 1];
        match self.stream.read(&mut byte) {
            Err(error) if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Ok(0) => panic!("the endpoint closed the session"),
            Ok(_) => panic!("the session received a frame it must not receive"),
            Err(error) => panic!("the session read failed: {error}"),
        }
    }

    fn close_and_expect_shutdown(&mut self) {
        let mut frame = vec![0x88, 0x80];
        frame.extend_from_slice(&CLIENT_KEY);
        self.stream.write_all(&frame).expect("the close frame is sent");
        assert_eq!(self.read_frame(), (0x88, vec![0x03, 0xe8]), "the endpoint answers the close");
        let mut rest = Vec::new();
        self.stream.read_to_end(&mut rest).expect("the endpoint closes the session");
        assert!(rest.is_empty(), "no frame follows the close");
    }
}

#[test]
fn the_assembly_publishes_the_captured_network_events_to_an_enabled_page_session() {
    let mut relay = spawn_relay(RelayMode::Https(HttpsOrigin::new(OriginScript::Respond { response: PAGE.to_vec(), closing: Closing::CloseNotify })));
    let cdp = Cdp::enabled();
    let fetched = https_navigate_through_traced(
        relay.address(),
        Arc::clone(relay.counter()),
        "https://verified.https.test/",
        &fixture_tls(),
        &NetLog::disabled(),
        &cdp,
    );
    relay.stop_and_join();
    assert_eq!(fetched.outcome.expect("the verified HTTPS fetch completes"), b"<!doctype html>ok!!!".to_vec());
    let events = cdp.render();
    assert_eq!(events, capture(), "the fetch produced the frozen browser's three lines");

    let service = endpoint();
    let page = Session::Page(launch::PAGE_ID.to_owned());
    let mut client = Client::open(service.local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));

    for event in &events {
        assert_eq!(service.publish(&page, event), 0, "Chromium reports no event before Network.enable");
    }
    client.assert_idle();

    client.send_text(br#"{"id":1,"method":"Network.enable"}"#);
    assert_eq!(client.read_text(), r#"{"id":1,"result":{}}"#);

    for event in &events {
        assert_eq!(service.publish(&page, event), 1, "the enabled page session receives the event");
    }
    let received: Vec<String> = (0..events.len()).map(|_| client.read_text()).collect();
    assert_eq!(received, capture(), "the three events arrive in publication order with the capture's payloads");

    client.close_and_expect_shutdown();
    assert!(http_get(service.local_addr(), "/json/version").starts_with(b"HTTP/1.1 200 OK\r\n"), "the endpoint keeps serving");
}

#[test]
fn page_navigate_uses_the_verified_https_response_and_correlates_its_reply() {
    let response = b"HTTP/1.1 201 Created\r\nContent-Type: text/plain\r\nContent-Length: 6\r\n\r\nactual";
    let mut relay = spawn_relay(RelayMode::Https(HttpsOrigin::new(OriginScript::Respond {
        response: response.to_vec(), closing: Closing::CloseNotify,
    })));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls)
        .expect("the navigation service starts");
    let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    page.send_text(br#"{"id":17,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
    let reply = page.read_text();
    let completion = completion(&service);
    assert_eq!(reply, format!(r#"{{"id":17,"result":{{"frameId":"{}","loaderId":"{}","isDownload":false}}}}"#, launch::PAGE_ID, completion.loader_id));
    assert_eq!(completion.frame_id, launch::PAGE_ID);
    let received = completion.outcome.expect("the peer response was verified");
    assert_eq!(received.status, 201);
    assert_eq!(received.body, b"actual");
    assert!(received.headers.iter().any(|(name, value)| name.eq_ignore_ascii_case(b"content-type") && value == b"text/plain"));
    assert!(relay.observations().request.lock().expect("request lock").starts_with("GET /witness HTTP/1.1\r\n"));
    page.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn page_navigate_reports_a_real_certificate_failure() {
    let mut origin = HttpsOrigin::new(OriginScript::Respond { response: PAGE.to_vec(), closing: Closing::CloseNotify });
    origin.presented = Presented::Untrusted;
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls)
        .expect("the navigation service starts");
    let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    page.send_text(br#"{"id":18,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
    let reply = page.read_text();
    let completion = completion(&service);
    assert!(matches!(completion.outcome, Err(FetchError::Http1(_))));
    assert_eq!(reply, format!(r#"{{"id":18,"result":{{"frameId":"{}","loaderId":"{}","errorText":"net::ERR_CERT_AUTHORITY_INVALID","isDownload":false}}}}"#, launch::PAGE_ID, completion.loader_id));
    page.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn page_navigate_replies_at_the_response_head_and_keeps_reading_the_body() {
    for truncated in [false, true] {
        let (head_sent, head) = smol::channel::bounded(1);
        let (release, released) = std::sync::mpsc::sync_channel(1);
        let mut relay = spawn_relay(RelayMode::Https(HttpsOrigin::new(OriginScript::DeferredBody {
            partial: b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\n".to_vec(),
            rest: if truncated { b"cut".to_vec() } else { b"actual".to_vec() },
            head_sent, release: released,
        })));
        let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls)
            .expect("the navigation service starts");
        let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
        page.send_text(br#"{"id":19,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
        let sent = smol::block_on(smol::future::or(async { head.recv().await.is_ok() }, async {
            smol::Timer::after(Duration::from_secs(5)).await;
            false
        }));
        assert!(sent, "the origin sent the response head");
        let reply = page.read_text();
        assert!(reply.starts_with(&format!(r#"{{"id":19,"result":{{"frameId":"{}","loaderId":""#, launch::PAGE_ID)), "{reply}");
        assert!(reply.ends_with(r#"","isDownload":false}}"#), "{reply}");
        assert!(service.take_completion(launch::PAGE_ID).is_none(), "the deferred body has not completed");
        release.send(()).expect("the origin waits for body release");
        let completion = completion(&service);
        if truncated {
            assert!(matches!(completion.outcome, Err(FetchError::Http1(_))), "the later body failure is retained");
        } else {
            let response = completion.outcome.expect("the deferred response completes");
            assert_eq!(response.status, 200);
            assert_eq!(response.body, b"actual");
        }
        page.assert_idle();
        page.close_and_expect_shutdown();
        drop(service);
        relay.stop_and_join();
        assert_eq!(relay.counter().active(), 0);
    }
}

#[test]
fn page_navigate_keeps_the_response_after_an_h2_post_header_reset() {
    let row = include_str!("../data/cdp/browser-h2-body-errors.txt").lines()
        .find(|line| line.starts_with("reset-cancel|")).expect("the captured reset response");
    let wire = row.split('|').nth(4).expect("the captured response frames");
    let frames = wire.as_bytes().chunks(2).map(|pair| {
        u8::from_str_radix(std::str::from_utf8(pair).expect("ASCII hex"), 16).expect("a frame byte")
    }).collect();
    let mut origin = HttpsOrigin::new(OriginScript::H2WireResponse(frames));
    origin.alpn = vec![b"h2".to_vec()];
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls)
        .expect("the navigation service starts");
    let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    page.send_text(br#"{"id":20,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
    let reply = page.read_text();
    let completion = completion(&service);
    assert_eq!(reply, format!(r#"{{"id":20,"result":{{"frameId":"{}","loaderId":"{}","isDownload":false}}}}"#, launch::PAGE_ID, completion.loader_id));
    let error = completion.outcome.expect_err("the response body was reset");
    assert_eq!(error.net_error(), Some(-337));
    page.assert_idle();
    page.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn dropping_navigation_service_cancels_a_stalled_request() {
    let (request_sent, request) = smol::channel::bounded(1);
    let (closed_sent, closed) = smol::channel::bounded(1);
    let mut relay = spawn_relay(RelayMode::Https(HttpsOrigin::new(OriginScript::StallResponse {
        request_seen: request_sent, observed: closed_sent,
    })));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls)
        .expect("the navigation service starts");
    let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    page.send_text(br#"{"id":21,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
    let arrived = smol::block_on(smol::future::or(async { request.recv().await.is_ok() }, async {
        smol::Timer::after(Duration::from_secs(5)).await;
        false
    }));
    assert!(arrived, "the origin saw the request");
    drop(service);
    let observed = smol::block_on(smol::future::or(async { closed.recv().await.is_ok() }, async {
        smol::Timer::after(Duration::from_secs(5)).await;
        false
    }));
    relay.stop_and_join();
    assert!(observed && relay.observations().peer_closed.load(std::sync::atomic::Ordering::SeqCst));
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn successive_navigations_use_distinct_loaders_and_current_responses() {
    let first = HttpsOrigin::new(OriginScript::Respond { response: PAGE.to_vec(), closing: Closing::CloseNotify });
    let second = HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 201 Created\r\nContent-Length: 6\r\n\r\nsecond".to_vec(), closing: Closing::CloseNotify,
    });
    let mut relay = spawn_relay(RelayMode::HttpsSequence(vec![first, second]));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls)
        .expect("the navigation service starts");
    let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    page.send_text(br#"{"id":22,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
    let first_reply = page.read_text();
    let first = completion(&service);
    assert!(first_reply.contains(&first.loader_id));
    assert_eq!(first.outcome.expect("the first response completes").status, 200);
    page.send_text(br#"{"id":23,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
    let second_reply = page.read_text();
    let second = completion(&service);
    assert!(second_reply.contains(&second.loader_id));
    assert_ne!(first.loader_id, second.loader_id);
    assert_eq!(second.outcome.expect("the second response completes").status, 201);
    page.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
    assert_eq!(relay.counter().active(), 0);
}
