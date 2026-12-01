use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use asm_headless_fetch::{
    Cdp, Closing, HttpsOrigin, NetLog, OriginScript, RelayMode, endpoint, fixture_tls, http_get, https_navigate_through_traced, spawn_relay,
};
use devtools_endpoint::handler::Session;
use devtools_endpoint::launch;

const CAPTURE: &str = include_str!("../data/cdp/browser-https.json");
const PAGE: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 20\r\nConnection: close\r\n\r\n<!doctype html>ok!!!";
const CLIENT_KEY: [u8; 4] = [0x11, 0x22, 0x33, 0x44];

fn capture() -> Vec<String> {
    CAPTURE.lines().filter(|line| !line.is_empty() && !line.starts_with('#')).map(str::to_owned).collect()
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
