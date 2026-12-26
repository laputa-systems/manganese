use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use devtools_endpoint::endpoint::{Endpoint, NavigationCommand, NavigationReceiver, NavigationResult, PageCommand};
use devtools_endpoint::launch;
use devtools_endpoint::registry::SequenceIds;

async fn next_navigation(receiver: &NavigationReceiver) -> Option<NavigationCommand> {
    match receiver.recv().await? {
        PageCommand::Navigate(command) => Some(command),
        other => panic!("expected a navigation, not {other:?}"),
    }
}

fn browser(endpoint: &Endpoint) -> TcpStream {
    let mut socket = TcpStream::connect(endpoint.local_addr()).unwrap();
    socket.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    write!(socket, "GET /devtools/browser/{} HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n", launch::BROWSER_ID).unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") { let mut byte = [0]; socket.read_exact(&mut byte).unwrap(); head.push(byte[0]); }
    assert!(head.starts_with(b"HTTP/1.1 101"));
    socket
}

fn send(socket: &mut TcpStream, text: &str) {
    let payload = text.as_bytes();
    let key = [1u8, 2, 3, 4];
    let mut frame = vec![0x81];
    if payload.len() < 126 { frame.push(0x80 | payload.len() as u8); }
    else { frame.push(0xfe); frame.extend_from_slice(&(payload.len() as u16).to_be_bytes()); }
    frame.extend_from_slice(&key);
    frame.extend(payload.iter().enumerate().map(|(i, byte)| byte ^ key[i % 4]));
    socket.write_all(&frame).unwrap();
}

fn recv(socket: &mut TcpStream) -> String {
    let mut head = [0; 2];
    socket.read_exact(&mut head).unwrap();
    let size = match head[1] & 0x7f {
        126 => { let mut bytes = [0; 2]; socket.read_exact(&mut bytes).unwrap(); u16::from_be_bytes(bytes) as usize }
        size => size as usize,
    };
    let mut payload = vec![0; size];
    socket.read_exact(&mut payload).unwrap();
    String::from_utf8(payload).unwrap()
}

fn target(reply: &str) -> &str {
    reply.split_once("\"targetId\":\"").unwrap().1.split('"').next().unwrap()
}

#[test]
fn rendered_commit_installs_one_loader_and_rejects_stale_load_events() {
    let (endpoint, receiver) = Endpoint::start_with_navigation(
        SocketAddr::from(([127, 0, 0, 1], 0)), launch::config(), launch::registry(Box::new(SequenceIds::new())),
    ).unwrap();
    let mut socket = browser(&endpoint);
    send(&mut socket, r#"{"id":1,"method":"Target.createTarget","params":{"url":"http://example.test/"}}"#);
    let target = target(&recv(&mut socket)).to_owned();
    let navigation = smol::block_on(next_navigation(&receiver)).unwrap();
    let (tx, rx) = smol::channel::bounded(1);
    let url = "https://final.test/";
    let doc = navigation.commit_rendered(url, None, "ready", tx, "new".into()).unwrap();
    assert_eq!(doc.url(), url);
    assert!(!doc.is_closed());
    assert!(!rx.is_closed());
    let events = endpoint.event_publisher();
    let (late, _) = smol::channel::bounded(1);
    assert!(!events.rendered(&target, "ready", late, [0., 1.], "late".into()));
    assert!(!events.publish_loaded(&target, "old", [0., 1.]));
    assert!(events.publish_loaded(&target, "ready", [0., 1.]));
    assert!(!events.publish_loaded(&target, "ready", [0., 1.]));
    send(&mut socket, &format!(r#"{{"id":2,"method":"Target.getTargetInfo","params":{{"targetId":"{target}"}}}}"#));
    let reply = recv(&mut socket);
    assert!(reply.contains(r#""title":"new""#) && reply.contains(url), "{reply}");
    drop(endpoint);
    assert!(doc.is_closed());
}

#[test]
fn target_creation_queues_navigation_without_a_debugger_session() {
    let (endpoint, receiver) = Endpoint::start_with_navigation(
        SocketAddr::from(([127, 0, 0, 1], 0)), launch::config(), launch::registry(Box::new(SequenceIds::new())),
    ).unwrap();
    let mut socket = browser(&endpoint);
    send(&mut socket, r#"{"id":1,"method":"Target.createTarget","params":{"url":"HTTP://example.test/path"}}"#);
    let reply = recv(&mut socket);
    let target = target(&reply).to_owned();
    let navigation = smol::block_on(next_navigation(&receiver)).unwrap();
    assert_eq!(navigation.target_id(), target);
    assert_eq!(navigation.url(), "http://example.test/path");
    let lifetime = navigation.target_lifetime();
    assert!(navigation.respond(NavigationResult { frame_id: target.clone(), loader_id: Some("loader".into()), error_text: None, is_download: false }));
    send(&mut socket, r#"{"id":2,"method":"Browser.getVersion"}"#);
    assert!(recv(&mut socket).starts_with(r#"{"id":2,"result":{"protocolVersion":"#));
    send(&mut socket, &format!(r#"{{"id":3,"method":"Target.closeTarget","params":{{"targetId":"{target}"}}}}"#));
    assert_eq!(recv(&mut socket), r#"{"id":3,"result":{"success":true}}"#);
    assert!(lifetime.is_closed());
}

#[test]
fn closing_the_created_target_cancels_initial_navigation() {
    let (endpoint, receiver) = Endpoint::start_with_navigation(
        SocketAddr::from(([127, 0, 0, 1], 0)), launch::config(), launch::registry(Box::new(SequenceIds::new())),
    ).unwrap();
    let mut socket = browser(&endpoint);
    send(&mut socket, r#"{"id":4,"method":"Target.createTarget","params":{"url":"https://example.test/"}}"#);
    let reply = recv(&mut socket);
    let target = target(&reply).to_owned();
    let navigation = smol::block_on(next_navigation(&receiver)).unwrap();
    let lifetime = navigation.target_lifetime();
    send(&mut socket, &format!(r#"{{"id":5,"method":"Target.closeTarget","params":{{"targetId":"{target}"}}}}"#));
    assert_eq!(recv(&mut socket), r#"{"id":5,"result":{"success":true}}"#);
    assert!(lifetime.is_closed());
    let (tx, rx) = smol::channel::bounded(1);
    assert!(navigation.commit_rendered("https://final.test/", None, "closed", tx, "late".into()).is_none());
    assert!(rx.is_closed());
    assert!(endpoint.committed_document(&target, "closed").is_none());
    assert!(!navigation.respond(NavigationResult { frame_id: target, loader_id: None, error_text: None, is_download: false }));
}

#[test]
fn full_initial_navigation_queue_rejects_creation_without_leaving_a_target() {
    let (endpoint, _receiver) = Endpoint::start_with_navigation(
        SocketAddr::from(([127, 0, 0, 1], 0)), launch::config(), launch::registry(Box::new(SequenceIds::new())),
    ).unwrap();
    let mut socket = browser(&endpoint);
    for id in 0..32 {
        send(&mut socket, &format!(r#"{{"id":{id},"method":"Target.createTarget","params":{{"url":"http://example.test/{id}"}}}}"#));
        assert!(recv(&mut socket).contains("\"targetId\""));
    }
    send(&mut socket, r#"{"id":32,"method":"Target.createTarget","params":{"url":"http://example.test/full"}}"#);
    assert_eq!(recv(&mut socket), r#"{"id":32,"error":{"code":-32000,"message":"Navigation consumer unavailable"}}"#);
    send(&mut socket, r#"{"id":33,"method":"Target.getTargets"}"#);
    assert_eq!(recv(&mut socket).matches("\"type\":\"page\"").count(), 33);
}

#[test]
fn auto_attach_only_observes_admitted_initial_targets() {
    let (endpoint, _receiver) = Endpoint::start_with_navigation(
        SocketAddr::from(([127, 0, 0, 1], 0)), launch::config(), launch::registry(Box::new(SequenceIds::new())),
    ).unwrap();
    let mut socket = browser(&endpoint);
    send(&mut socket, r#"{"id":100,"method":"Target.setAutoAttach","params":{"autoAttach":true,"waitForDebuggerOnStart":false,"flatten":true,"filter":[{"type":"page"}]}}"#);
    assert!(recv(&mut socket).contains("Target.attachedToTarget"));
    assert_eq!(recv(&mut socket), r#"{"id":100,"result":{}}"#);
    for id in 0..32 {
        send(&mut socket, &format!(r#"{{"id":{id},"method":"Target.createTarget","params":{{"url":"http://example.test/{id}"}}}}"#));
        let event = recv(&mut socket);
        assert!(event.contains("Target.attachedToTarget"), "{event}");
        let reply = recv(&mut socket);
        assert_eq!(target(&event), target(&reply));
    }
    send(&mut socket, r#"{"id":32,"method":"Target.createTarget","params":{"url":"http://example.test/full"}}"#);
    assert_eq!(recv(&mut socket), r#"{"id":32,"error":{"code":-32000,"message":"Navigation consumer unavailable"}}"#);
    send(&mut socket, r#"{"id":33,"method":"Browser.getVersion"}"#);
    assert!(recv(&mut socket).starts_with(r#"{"id":33,"result":{"protocolVersion":"#));
}

#[test]
fn received_but_unstarted_navigations_keep_their_admission_slots() {
    let (endpoint, receiver) = Endpoint::start_with_navigation(
        SocketAddr::from(([127, 0, 0, 1], 0)), launch::config(), launch::registry(Box::new(SequenceIds::new())),
    ).unwrap();
    let mut socket = browser(&endpoint);
    let mut queued = Vec::new();
    for id in 0..32 {
        send(&mut socket, &format!(r#"{{"id":{id},"method":"Target.createTarget","params":{{"url":"http://example.test/{id}"}}}}"#));
        assert!(recv(&mut socket).contains("\"targetId\""));
        queued.push(smol::block_on(next_navigation(&receiver)).unwrap());
    }
    send(&mut socket, r#"{"id":32,"method":"Target.createTarget","params":{"url":"http://example.test/full"}}"#);
    assert_eq!(recv(&mut socket), r#"{"id":32,"error":{"code":-32000,"message":"Navigation consumer unavailable"}}"#);
    queued[0].start();
    send(&mut socket, r#"{"id":33,"method":"Target.createTarget","params":{"url":"http://example.test/free"}}"#);
    assert!(recv(&mut socket).contains("\"targetId\""));
}

#[test]
fn blank_target_needs_no_navigation_and_closed_consumer_rejects_http() {
    let (endpoint, receiver) = Endpoint::start_with_navigation(
        SocketAddr::from(([127, 0, 0, 1], 0)), launch::config(), launch::registry(Box::new(SequenceIds::new())),
    ).unwrap();
    let mut socket = browser(&endpoint);
    send(&mut socket, r#"{"id":1,"method":"Target.createTarget","params":{"url":"about:blank"}}"#);
    assert!(recv(&mut socket).contains("\"targetId\""));
    let request = smol::block_on(smol::future::or(next_navigation(&receiver), async { smol::Timer::after(Duration::from_millis(100)).await; None }));
    assert!(request.is_none());
    drop(receiver);
    send(&mut socket, r#"{"id":8,"method":"Target.setDiscoverTargets","params":{"discover":true,"filter":[{"type":"page"}]}}"#);
    for _ in 0..2 { assert!(recv(&mut socket).contains("Target.targetCreated")); }
    assert_eq!(recv(&mut socket), r#"{"id":8,"result":{}}"#);
    send(&mut socket, r#"{"id":2,"method":"Target.createTarget","params":{"url":"https://example.test/"}}"#);
    assert_eq!(recv(&mut socket), r#"{"id":2,"error":{"code":-32000,"message":"Navigation consumer unavailable"}}"#);
}

#[test]
fn http_target_creation_admits_the_document_before_returning_its_descriptor() {
    let (endpoint, receiver) = Endpoint::start_with_navigation(
        SocketAddr::from(([127, 0, 0, 1], 0)), launch::config(), launch::registry(Box::new(SequenceIds::new())),
    ).unwrap();
    let request = || {
        let mut socket = TcpStream::connect(endpoint.local_addr()).unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        socket.write_all(b"PUT /json/new?http://example.test/page HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").unwrap();
        let mut bytes = [0; 4096];
        let count = socket.read(&mut bytes).unwrap();
        String::from_utf8(bytes[..count].to_vec()).unwrap()
    };
    let response = request();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    let command = smol::block_on(smol::future::or(next_navigation(&receiver), async {
        smol::Timer::after(Duration::from_secs(2)).await;
        None
    })).expect("HTTP target creation enqueues its document");
    assert_eq!(command.url(), "http://example.test/page");
    drop(receiver);
    assert!(request().starts_with("HTTP/1.1 503"));
}

fn start_attached_tab() -> (Endpoint, TcpStream, NavigationCommand, String) {
    let (endpoint, receiver) = Endpoint::start_browser_with_local_pages(
        SocketAddr::from(([127, 0, 0, 1], 0)), launch::config(), launch::registry(Box::new(SequenceIds::new())),
    ).unwrap();
    let mut socket = browser(&endpoint);
    send(&mut socket, r#"{"id":1,"method":"Target.createTarget","params":{"url":"about:blank"}}"#);
    let target = target(&recv(&mut socket)).to_owned();
    let navigation = smol::block_on(next_navigation(&receiver)).unwrap();
    assert_eq!(navigation.target_id(), target);
    send(&mut socket, &format!(r#"{{"id":2,"method":"Target.attachToTarget","params":{{"targetId":"{target}","flatten":true}}}}"#));
    assert!(recv(&mut socket).contains("Target.attachedToTarget"));
    let attached = recv(&mut socket);
    let session = attached.split_once("\"sessionId\":\"").unwrap().1.split('"').next().unwrap().to_owned();
    send(&mut socket, &format!(r#"{{"id":3,"method":"Runtime.enable","sessionId":"{session}"}}"#));
    send(&mut socket, r#"{"id":4,"method":"Browser.getVersion"}"#);
    let response = recv(&mut socket);
    assert!(response.starts_with(r#"{"id":4,"result":"#), "{response}");
    (endpoint, socket, navigation, session)
}

#[test]
fn new_tab_keeps_early_commands_on_the_initial_renderer_only() {
    let (_endpoint, mut socket, navigation, session) = start_attached_tab();
    let (wrong, _) = smol::channel::bounded(1);
    assert!(navigation.commit_rendered("about:blank", None, "other", wrong, String::new()).is_none());
    let (tx, rx) = navigation.renderer_commands();
    let document = navigation.commit_rendered("about:blank", None, "first", tx, String::new()).unwrap();
    assert!(!document.is_closed());
    drop(navigation);
    let request = rx.try_recv().unwrap();
    assert_eq!(request.id, 3);
    request.respond(br#"{"id":3,"result":{}}"#);
    assert_eq!(recv(&mut socket), format!(r#"{{"id":3,"result":{{}},"sessionId":"{session}"}}"#));
    assert!(rx.try_recv().is_err());
}

#[test]
fn failed_initial_load_finishes_pending_commands_without_a_renderer() {
    let (_endpoint, mut socket, navigation, session) = start_attached_tab();
    drop(navigation);
    let reply = recv(&mut socket);
    assert!(reply.contains("\"id\":3") && reply.contains("Renderer unavailable") && reply.contains(&session), "{reply}");
}
