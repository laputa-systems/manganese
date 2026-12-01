use std::io::Read;
use std::io::Write;
use std::net::SocketAddr;
use std::net::TcpStream;
use std::time::Duration;

use devtools_endpoint::compression::Inflater;
use devtools_endpoint::endpoint::Endpoint;
use devtools_endpoint::endpoint::NavigationResult;
use devtools_endpoint::handler::ProtocolSource;
use devtools_endpoint::handler::Session;
use devtools_endpoint::launch;
use devtools_endpoint::registry::SequenceIds;

const FIXTURE: &[u8] = b"{\"version\":{\"major\":\"1\",\"minor\":\"3\"},\"domains\":[]}";
const EVENT: &str = r#"{"method":"Network.loadingFinished","params":{"requestId":"1","encodedDataLength":103}}"#;

fn endpoint() -> Endpoint {
    let mut config = launch::config();
    config.protocol = ProtocolSource::Bytes(FIXTURE.to_vec());
    Endpoint::start(SocketAddr::from(([127, 0, 0, 1], 0)), config, launch::registry(Box::new(SequenceIds::new()))).expect("the endpoint starts")
}

fn connect(endpoint: &Endpoint) -> TcpStream {
    let stream = TcpStream::connect(endpoint.local_addr()).expect("the endpoint accepts");
    stream.set_read_timeout(Some(Duration::from_millis(500))).expect("a timeout");
    stream
}

fn read_all(stream: &mut TcpStream) -> Vec<u8> {
    let mut out = Vec::new();
    let mut chunk = [0u8; 4096];
    while let Ok(count) = stream.read(&mut chunk) {
        if count == 0 {
            break;
        }
        out.extend_from_slice(&chunk[..count]);
    }
    out
}

fn get(endpoint: &Endpoint, path: &str) -> Vec<u8> {
    let mut stream = connect(endpoint);
    write!(stream, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:9221\r\n\r\n").expect("the request is sent");
    let mut out = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let count = stream.read(&mut chunk).expect("the endpoint answers");
        assert_ne!(count, 0, "the endpoint closed before answering");
        out.extend_from_slice(&chunk[..count]);
        if let Some(split) = out.windows(4).position(|window| window == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&out[..split]).to_ascii_lowercase();
            let length: usize = head.split("content-length:").nth(1).and_then(|rest| rest.split("\r\n").next()).and_then(|value| value.trim().parse().ok()).expect("a content length");
            if out.len() >= split + 4 + length {
                return out;
            }
        }
    }
}

fn body(response: &[u8]) -> &[u8] {
    let split = response.windows(4).position(|window| window == b"\r\n\r\n").expect("a header block") + 4;
    &response[split..]
}

fn masked_text(payload: &[u8]) -> Vec<u8> {
    let key = [1u8, 2, 3, 4];
    let mut frame = vec![0x81, 0x80 | payload.len() as u8];
    frame.extend_from_slice(&key);
    frame.extend(payload.iter().enumerate().map(|(index, byte)| byte ^ key[index % 4]));
    frame
}

fn websocket(endpoint: &Endpoint, path: &str, extra: &str) -> TcpStream {
    let mut stream = connect(endpoint);
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n{extra}\r\n"
    )
    .expect("the handshake is sent");
    let mut handshake = Vec::new();
    while !handshake.ends_with(b"\r\n\r\n") {
        let mut byte = [0u8; 1];
        stream.read_exact(&mut byte).expect("the handshake answer");
        handshake.push(byte[0]);
    }
    assert!(handshake.starts_with(b"HTTP/1.1 101"), "{}", String::from_utf8_lossy(&handshake));
    stream
}

fn read_frame(stream: &mut TcpStream) -> Option<(u8, Vec<u8>)> {
    let mut head = [0u8; 2];
    stream.read_exact(&mut head).ok()?;
    assert_eq!(head[1] & 0x80, 0, "the endpoint writes unmasked frames");
    let length = match head[1] & 0x7f {
        126 => {
            let mut bytes = [0u8; 2];
            stream.read_exact(&mut bytes).expect("an extended length");
            usize::from(u16::from_be_bytes(bytes))
        }
        127 => {
            let mut bytes = [0u8; 8];
            stream.read_exact(&mut bytes).expect("an extended length");
            usize::try_from(u64::from_be_bytes(bytes)).expect("a frame length")
        }
        length => usize::from(length),
    };
    let mut payload = vec![0u8; length];
    stream.read_exact(&mut payload).expect("a frame payload");
    Some((head[0], payload))
}

fn expect_no_frame(stream: &mut TcpStream) {
    let mut byte = [0u8; 1];
    match stream.read(&mut byte) {
        Err(error) if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
        Ok(0) => panic!("the endpoint closed the session"),
        Ok(_) => panic!("a frame arrived when none may be sent"),
        Err(error) => panic!("the read failed: {error}"),
    }
}

#[test]
fn page_navigation_uses_a_bounded_correlated_mailbox() {
    let mut config = launch::config();
    config.protocol = ProtocolSource::Bytes(FIXTURE.to_vec());
    let (endpoint, receiver) = Endpoint::start_with_navigation(
        SocketAddr::from(([127, 0, 0, 1], 0)), config, launch::registry(Box::new(SequenceIds::new())),
    ).expect("the endpoint starts");
    let mut page = websocket(&endpoint, &format!("/devtools/page/{}", launch::PAGE_ID), "");
    let mut browser = websocket(&endpoint, &format!("/devtools/browser/{}", launch::BROWSER_ID), "");
    page.write_all(&masked_text(br#"{"id":17,"method":"Page.navigate","params":{"url":"https://example.test/path"}}"#)).unwrap();
    let command = smol::block_on(receiver.recv()).expect("a navigation request");
    assert_eq!(command.target_id(), launch::PAGE_ID);
    assert_eq!(command.url(), "https://example.test/path");
    command.respond(NavigationResult { frame_id: "frame\"1".into(), loader_id: Some("loader".into()), error_text: None, is_download: false });
    let (_, reply) = read_frame(&mut page).expect("a correlated response");
    assert_eq!(reply, br#"{"id":17,"result":{"frameId":"frame\"1","loaderId":"loader","isDownload":false}}"#);
    browser.write_all(&masked_text(br#"{"id":18,"method":"Page.navigate","params":{"url":"https://example.test"}}"#)).unwrap();
    assert!(String::from_utf8(read_frame(&mut browser).unwrap().1).unwrap().contains("wasn't found"));
    page.write_all(&masked_text(br#"{"id":19,"method":"Page.navigate","params":{}}"#)).unwrap();
    assert!(String::from_utf8(read_frame(&mut page).unwrap().1).unwrap().contains("Invalid parameters"));
    page.write_all(&masked_text(br#"{"id":22,"method":"Page.navigate","sessionId":"wrong","params":{"url":"https://example.test"}}"#)).unwrap();
    assert!(String::from_utf8(read_frame(&mut page).unwrap().1).unwrap().contains("Session with given id not found"));
    page.write_all(&masked_text(br#"{"id":20,"method":"Page.navigate","params":{"url":"https://example.test","frameId":"other"}}"#)).unwrap();
    assert!(String::from_utf8(read_frame(&mut page).unwrap().1).unwrap().contains("not supported"));
    drop(receiver);
    page.write_all(&masked_text(br#"{"id":21,"method":"Page.navigate","params":{"url":"https://example.test"}}"#)).unwrap();
    assert!(String::from_utf8(read_frame(&mut page).unwrap().1).unwrap().contains("unavailable"));
}

#[test]
fn a_navigation_cannot_recreate_a_closed_target() {
    let (endpoint, receiver) = Endpoint::start_with_navigation(
        SocketAddr::from(([127, 0, 0, 1], 0)), launch::config(), launch::registry(Box::new(SequenceIds::new())),
    ).expect("the endpoint starts");
    let mut page = websocket(&endpoint, &format!("/devtools/page/{}", launch::PAGE_ID), "");
    let mut browser = websocket(&endpoint, &format!("/devtools/browser/{}", launch::BROWSER_ID), "");
    page.write_all(&masked_text(br#"{"id":17,"method":"Page.navigate","params":{"url":"https://example.test/path"}}"#)).unwrap();
    let command = smol::block_on(receiver.recv()).expect("the navigation request");
    let close = format!(r#"{{"id":18,"method":"Target.closeTarget","params":{{"targetId":"{}"}}}}"#, launch::PAGE_ID);
    browser.write_all(&masked_text(close.as_bytes())).unwrap();
    assert_eq!(read_frame(&mut browser).unwrap().1, br#"{"id":18,"result":{"success":true}}"#);
    assert!(!command.commit());
    browser.write_all(&masked_text(br#"{"id":19,"method":"Target.getTargets"}"#)).unwrap();
    let targets = String::from_utf8(read_frame(&mut browser).unwrap().1).unwrap();
    assert!(!targets.contains(&format!("\"targetId\":\"{}\"", launch::PAGE_ID)), "{targets}");
    assert!(!targets.contains("https://example.test/path"));
}

#[test]
fn navigation_requests_are_correlated_and_abandoned_work_is_answered() {
    let mut config = launch::config();
    config.protocol = ProtocolSource::Bytes(FIXTURE.to_vec());
    let (endpoint, receiver) = Endpoint::start_with_navigation(
        SocketAddr::from(([127, 0, 0, 1], 0)), config, launch::registry(Box::new(SequenceIds::new())),
    ).unwrap();
    let mut page = websocket(&endpoint, &format!("/devtools/page/{}", launch::PAGE_ID), "");
    for id in [31, 32] {
        let message = format!(r#"{{"id":{id},"method":"Page.navigate","params":{{"url":"https://example.test/{id}"}}}}"#);
        page.write_all(&masked_text(message.as_bytes())).unwrap();
    }
    let first = smol::block_on(receiver.recv()).unwrap();
    let second = smol::block_on(receiver.recv()).unwrap();
    assert!(second.respond(NavigationResult { frame_id: "frame".into(), loader_id: None, error_text: Some("net error".into()), is_download: false }));
    drop(first);
    assert_eq!(read_frame(&mut page).unwrap().1, br#"{"id":32,"result":{"frameId":"frame","errorText":"net error","isDownload":false}}"#);
    assert!(String::from_utf8(read_frame(&mut page).unwrap().1).unwrap().contains(r#""id":31,"error""#));
    drop(endpoint);
    assert!(smol::block_on(receiver.recv()).is_none());
}

#[test]
fn page_navigation_requires_opt_in_and_rejects_a_full_mailbox() {
    let plain = endpoint();
    let mut page = websocket(&plain, &format!("/devtools/page/{}", launch::PAGE_ID), "");
    page.write_all(&masked_text(br#"{"id":1,"method":"Page.navigate","params":{"url":"https://example.test"}}"#)).unwrap();
    assert!(String::from_utf8(read_frame(&mut page).unwrap().1).unwrap().contains("wasn't found"));

    let (endpoint, receiver) = Endpoint::start_with_navigation(
        SocketAddr::from(([127, 0, 0, 1], 0)), launch::config(), launch::registry(Box::new(SequenceIds::new())),
    ).unwrap();
    let mut page = websocket(&endpoint, &format!("/devtools/page/{}", launch::PAGE_ID), "");
    for id in 0..33 {
        let message = format!(r#"{{"id":{id},"method":"Page.navigate","params":{{"url":"https://example.test"}}}}"#);
        page.write_all(&masked_text(message.as_bytes())).unwrap();
    }
    let overflow = String::from_utf8(read_frame(&mut page).unwrap().1).unwrap();
    assert!(overflow.contains(r#""id":32,"error""#));
    assert!(overflow.contains("unavailable"));
    drop(receiver);
    for _ in 0..32 {
        assert!(String::from_utf8(read_frame(&mut page).unwrap().1).unwrap().contains("unavailable"));
    }
}

#[test]
fn a_hundred_protocol_requests_each_return_the_protocol_and_the_endpoint_keeps_serving() {
    let endpoint = Endpoint::start(SocketAddr::from(([127, 0, 0, 1], 0)), launch::config(), launch::registry(Box::new(SequenceIds::new()))).expect("the endpoint starts");
    for round in 0..100 {
        let response = get(&endpoint, "/json/protocol");
        assert!(response.starts_with(b"HTTP/1.1 200 OK\r\n"), "round {round}");
        assert_eq!(body(&response), include_bytes!("../protocol.json"), "round {round}");
    }
    let version = get(&endpoint, "/json/version");
    assert!(version.starts_with(b"HTTP/1.1 200 OK\r\n"));
    assert!(String::from_utf8_lossy(body(&version)).contains("\"Browser\": \"Chrome/156.0.8078.79\""));
}

#[test]
fn protocol_requests_on_one_connection_are_answered_in_order() {
    let endpoint = endpoint();
    let mut stream = connect(&endpoint);
    for _ in 0..100 {
        write!(stream, "GET /json/protocol HTTP/1.1\r\nHost: localhost\r\n\r\n").expect("the request is sent");
    }
    let all = read_all(&mut stream);
    assert_eq!(all.windows(FIXTURE.len()).filter(|window| *window == FIXTURE).count(), 100);
}

#[test]
fn http_one_point_zero_requests_are_closed_without_a_response() {
    let endpoint = endpoint();
    let mut stream = connect(&endpoint);
    write!(stream, "GET /json/version HTTP/1.0\r\n\r\n").expect("the request is sent");
    assert!(read_all(&mut stream).is_empty());
}

#[test]
fn a_deferred_devtools_not_found_with_a_malformed_following_request_is_dropped() {
    let head = format!("GET /devtools/browser/{} HTTP/1.1\r\nHost: 127.0.0.1:9221\r\n\r\n", launch::BROWSER_ID);
    for trailing in [b"\r".as_slice(), b"\n", b"\r\n", b"\0", b"e: websocket\r\n", b"GET /x HTTP/1.0\r\n\r\n"] {
        let endpoint = endpoint();
        let mut stream = connect(&endpoint);
        let mut request = head.as_bytes().to_vec();
        request.extend_from_slice(trailing);
        stream.write_all(&request).expect("the request is sent");
        assert!(read_all(&mut stream).is_empty(), "trailing {trailing:?}");
    }
}

#[test]
fn an_io_thread_not_found_is_written_before_a_malformed_following_request() {
    let endpoint = endpoint();
    let mut stream = connect(&endpoint);
    stream.write_all(b"GET /nothing HTTP/1.1\r\nHost: 127.0.0.1:9221\r\n\r\n\n").expect("the request is sent");
    let reply = read_all(&mut stream);
    assert!(reply.starts_with(b"HTTP/1.1 404 Not Found\r\n"), "the 404 is written");
}

#[test]
fn a_deferred_not_found_with_an_incomplete_following_request_still_answers() {
    let endpoint = endpoint();
    let mut stream = connect(&endpoint);
    let head = format!("GET /devtools/browser/{} HTTP/1.1\r\nHost: 127.0.0.1:9221\r\n\r\n", launch::BROWSER_ID);
    stream.write_all(format!("{head}GET").as_bytes()).expect("the request is sent");
    let reply = read_all(&mut stream);
    assert!(reply.starts_with(b"HTTP/1.1 404 Not Found\r\n"), "the first response is written");
}

#[test]
fn an_unsafe_host_error_is_sent_before_a_malformed_following_request() {
    let endpoint = endpoint();
    let mut stream = connect(&endpoint);
    stream.write_all(b"GET /nothing HTTP/1.1\r\nHost: relay.example\r\n\r\n\n").expect("the request is sent");
    let reply = read_all(&mut stream);
    assert!(reply.starts_with(b"HTTP/1.1 500 Internal Server Error\r\n"), "the host error is written");
}

#[test]
fn a_websocket_session_answers_browser_get_version() {
    let endpoint = endpoint();
    let mut stream = connect(&endpoint);
    write!(
        stream,
        "GET /devtools/browser/{} HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
        launch::BROWSER_ID
    )
    .expect("the handshake is sent");
    std::thread::sleep(Duration::from_millis(100));
    stream.write_all(&masked_text(br#"{"id":1,"method":"Browser.getVersion"}"#)).expect("the frame is sent");
    let reply = read_all(&mut stream);
    let text = String::from_utf8_lossy(&reply);
    assert!(text.starts_with("HTTP/1.1 101 WebSocket Protocol Handshake\r\nUpgrade: WebSocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n"));
    assert!(text.contains(r#"{"id":1,"result":{"protocolVersion":"1.3","product":"Chrome/156.0.8078.79""#));
}

#[test]
fn client_disconnect_mid_request_does_not_interrupt_other_connections() {
    let endpoint = endpoint();
    let mut abandoned = connect(&endpoint);
    abandoned.write_all(b"GET /json/version HTTP/1.1\r\nHost:").expect("partial request");
    drop(abandoned);
    assert!(get(&endpoint, "/json/version").starts_with(b"HTTP/1.1 200 OK\r\n"));
}

#[test]
fn upgraded_connection_closes_after_a_close_frame() {
    let endpoint = endpoint();
    let mut stream = connect(&endpoint);
    write!(stream, "GET /devtools/browser/{} HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n", launch::BROWSER_ID).expect("handshake");
    let mut handshake = Vec::new();
    while !handshake.ends_with(b"\r\n\r\n") {
        let mut byte = [0u8; 1];
        stream.read_exact(&mut byte).expect("handshake response");
        handshake.push(byte[0]);
    }
    assert!(handshake.starts_with(b"HTTP/1.1 101"));
    stream.write_all(&[0x88, 0x80, 1, 2, 3, 4]).expect("close frame");
    let mut reply = Vec::new();
    stream.read_to_end(&mut reply).expect("server closes the connection");
    assert_eq!(reply, [0x88, 0x02, 0x03, 0xe8]);
    assert!(get(&endpoint, "/json/version").starts_with(b"HTTP/1.1 200 OK\r\n"));
}

#[test]
fn a_page_session_receives_published_events_only_after_network_enable() {
    let endpoint = endpoint();
    let mut stream = websocket(&endpoint, &format!("/devtools/page/{}", launch::PAGE_ID), "");
    let page = Session::Page(launch::PAGE_ID.to_owned());

    assert_eq!(endpoint.publish(&page, EVENT), 0, "no session has enabled Network");
    expect_no_frame(&mut stream);

    stream.write_all(&masked_text(br#"{"id":1,"method":"Network.enable"}"#)).expect("the enable is sent");
    assert_eq!(read_frame(&mut stream).expect("the enable is answered"), (0x81, br#"{"id":1,"result":{}}"#.to_vec()));

    let first = r#"{"method":"Network.requestWillBeSent","params":{}}"#;
    assert_eq!(endpoint.publish(&Session::Page(launch::OMNIBOX_ID.to_owned()), EVENT), 0, "only the connection's own session receives events");
    assert_eq!(endpoint.publish(&page, first), 1);
    assert_eq!(endpoint.publish(&page, EVENT), 1);
    assert_eq!(read_frame(&mut stream).expect("the first event"), (0x81, first.as_bytes().to_vec()));
    assert_eq!(read_frame(&mut stream).expect("the second event"), (0x81, EVENT.as_bytes().to_vec()));

    stream.write_all(&[0x88, 0x80, 1, 2, 3, 4]).expect("the close frame is sent");
    assert_eq!(read_frame(&mut stream).expect("the close is answered"), (0x88, vec![0x03, 0xe8]));
    let mut rest = Vec::new();
    stream.read_to_end(&mut rest).expect("the endpoint closes the session");
    assert!(rest.is_empty());
    assert!(get(&endpoint, "/json/version").starts_with(b"HTTP/1.1 200 OK\r\n"), "the endpoint keeps serving");
}

#[test]
fn a_deflate_session_receives_events_as_compressed_frames() {
    let endpoint = endpoint();
    let mut stream = websocket(&endpoint, &format!("/devtools/page/{}", launch::PAGE_ID), "Sec-WebSocket-Extensions: permessage-deflate\r\n");
    let page = Session::Page(launch::PAGE_ID.to_owned());
    let mut inflater = Inflater::new(15);

    stream.write_all(&masked_text(br#"{"id":1,"method":"Network.enable"}"#)).expect("the enable is sent");
    let (opcode, reply) = read_frame(&mut stream).expect("the enable is answered");
    assert_eq!(opcode, 0xc1);
    assert_eq!(inflater.inflate(&reply).expect("the reply inflates"), br#"{"id":1,"result":{}}"#);

    assert_eq!(endpoint.publish(&page, EVENT), 1);
    let (opcode, payload) = read_frame(&mut stream).expect("the event arrives");
    assert_eq!(opcode, 0xc1, "the negotiated extension compresses the event frame");
    assert_eq!(inflater.inflate(&payload).expect("the event inflates"), EVENT.as_bytes());
}

#[test]
fn dropping_endpoint_closes_an_idle_keep_alive_connection() {
    let endpoint = endpoint();
    let mut stream = connect(&endpoint);
    stream.write_all(b"GET /json/version HTTP/1.1\r\nHost: localhost\r\n\r\n").expect("request");
    assert!(read_all(&mut stream).starts_with(b"HTTP/1.1 200 OK\r\n"));
    drop(endpoint);
    let mut byte = [0u8; 1];
    assert_eq!(stream.read(&mut byte).expect("connection closes"), 0);
}
