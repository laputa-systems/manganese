use std::io::Read;
use std::io::Write;
use std::net::SocketAddr;
use std::net::TcpStream;
use std::time::Duration;

use devtools_endpoint::compression::Inflater;
use devtools_endpoint::endpoint::{NavigationCommand, NavigationReceiver, PageCommand};
use devtools_endpoint::endpoint::Endpoint;
use devtools_endpoint::endpoint::NavigationResult;
use devtools_endpoint::handler::ProtocolSource;
use devtools_endpoint::handler::Session;
use devtools_endpoint::launch;
use devtools_endpoint::registry::SequenceIds;

const FIXTURE: &[u8] = b"{\"version\":{\"major\":\"1\",\"minor\":\"3\"},\"domains\":[]}";
const EVENT: &str = r#"{"method":"Network.loadingFinished","params":{"requestId":"1","encodedDataLength":103}}"#;

async fn next_navigation(receiver: &NavigationReceiver) -> Option<NavigationCommand> {
    match receiver.recv().await? {
        PageCommand::Navigate(command) => Some(command),
        other => panic!("expected a navigation, not {other:?}"),
    }
}

#[test]
fn stopping_the_cache_owner_rejects_pending_and_subsequent_evictions() {
    let endpoint = endpoint();
    let owner = endpoint.register_cache_owner().unwrap();
    let mut page = websocket(&endpoint, &format!("/devtools/page/{}", launch::PAGE_ID), "");
    send_command(&mut page, r#"{"id":1,"method":"Network.clearBrowserCache"}"#);
    send_command(&mut page, r#"{"id":2,"method":"Target.getTargetInfo"}"#);
    assert!(next_message(&mut page).contains(r#""id":2,"result""#));
    drop(owner);
    for id in [1, 3] {
        if id == 3 { send_command(&mut page, r#"{"id":3,"method":"Network.clearBrowserCache"}"#); }
        let response = next_message(&mut page);
        assert!(response.contains(&format!(r#""id":{id},"error""#)) && response.contains("Cache consumer unavailable"), "{response}");
    }
}

#[test]
fn auto_attach_tracks_cross_connection_targets_and_preserves_explicit_sessions() {
    let endpoint = endpoint();
    let path = format!("/devtools/browser/{}", launch::BROWSER_ID);
    let mut owner = websocket(&endpoint, &path, "");
    let mut creator = websocket(&endpoint, &path, "");
    let enable = r#"{"id":1,"method":"Target.setAutoAttach","params":{"autoAttach":true,"waitForDebuggerOnStart":false,"flatten":true,"filter":[{"type":"page"}]}}"#;
    send_command(&mut owner, enable);
    let initial = next_message(&mut owner);
    assert!(initial.contains("Target.attachedToTarget"), "{initial}");
    assert_eq!(field(&initial, "targetId"), launch::PAGE_ID);
    assert_eq!(next_message(&mut owner), r#"{"id":1,"result":{}}"#);
    send_command(&mut owner, enable);
    assert_eq!(next_message(&mut owner), r#"{"id":1,"result":{}}"#);
    send_command(&mut owner, &format!(r#"{{"id":2,"method":"Target.attachToTarget","params":{{"targetId":"{}","flatten":true}}}}"#, launch::PAGE_ID));
    let explicit = field(&next_message(&mut owner), "sessionId");
    assert_eq!(field(&next_message(&mut owner), "sessionId"), explicit);
    send_command(&mut creator, r#"{"id":3,"method":"Target.createTarget","params":{"url":"about:blank"}}"#);
    let target = field(&next_message(&mut creator), "targetId");
    let created = next_message(&mut owner);
    assert!(created.contains("Target.attachedToTarget"), "{created}");
    assert_eq!(field(&created, "targetId"), target);
    let auto = field(&created, "sessionId");
    send_command(&mut owner, &format!(r#"{{"id":4,"method":"Target.getTargetInfo","sessionId":"{auto}"}}"#));
    assert_eq!(field(&next_message(&mut owner), "targetId"), target);
    send_command(&mut owner, &format!(r#"{{"id":10,"method":"Network.enable","sessionId":"{auto}"}}"#));
    assert!(next_message(&mut owner).contains("\"id\":10"));
    assert_eq!(endpoint.publish(&Session::Page(target.clone()), EVENT), 1);
    let event = next_message(&mut owner);
    assert!(event.contains("Network.loadingFinished"), "{event}");
    assert_eq!(field(&event, "sessionId"), auto);
    send_command(&mut creator, r#"{"id":8,"method":"Target.createTarget","params":{"url":"about:blank"}}"#);
    let closed_target = field(&next_message(&mut creator), "targetId");
    let closed_session = field(&next_message(&mut owner), "sessionId");
    send_command(&mut creator, &format!(r#"{{"id":9,"method":"Target.closeTarget","params":{{"targetId":"{closed_target}"}}}}"#));
    assert!(next_message(&mut creator).contains("\"success\":true"));
    let closed = next_message(&mut owner);
    assert!(closed.contains("Inspector.detached"), "{closed}");
    assert_eq!(field(&closed, "sessionId"), closed_session);
    let detached = next_message(&mut owner);
    assert!(detached.contains("Target.detachedFromTarget"), "{detached}");
    assert_eq!(field(&detached, "sessionId"), closed_session);
    send_command(&mut owner, r#"{"id":5,"method":"Target.setAutoAttach","params":{"autoAttach":false,"waitForDebuggerOnStart":false,"flatten":true}}"#);
    let one = next_message(&mut owner);
    let two = next_message(&mut owner);
    assert!(one.contains("Target.detachedFromTarget") && two.contains("Target.detachedFromTarget"));
    assert_eq!(next_message(&mut owner), r#"{"id":5,"result":{}}"#);
    send_command(&mut owner, &format!(r#"{{"id":6,"method":"Target.getTargetInfo","sessionId":"{explicit}"}}"#));
    assert_eq!(field(&next_message(&mut owner), "targetId"), launch::PAGE_ID);
    send_command(&mut owner, &format!(r#"{{"id":7,"method":"Target.getTargetInfo","sessionId":"{auto}"}}"#));
    assert!(next_message(&mut owner).contains("Session with given id not found"));
}

#[test]
fn page_auto_attach_is_limited_to_related_targets() {
    let endpoint = endpoint();
    let mut owner = websocket(&endpoint, &format!("/devtools/browser/{}", launch::BROWSER_ID), "");
    let mut page = websocket(&endpoint, &format!("/devtools/page/{}", launch::PAGE_ID), "");
    let enable = r#"{"id":1,"method":"Target.setAutoAttach","params":{"autoAttach":true,"waitForDebuggerOnStart":true}}"#;
    send_command(&mut page, enable);
    assert_eq!(next_message(&mut page), r#"{"id":1,"result":{}}"#);
    send_command(&mut owner, &format!(r#"{{"id":2,"method":"Target.attachToTarget","params":{{"targetId":"{}","flatten":true}}}}"#, launch::PAGE_ID));
    let session = field(&next_message(&mut owner), "sessionId");
    assert_eq!(field(&next_message(&mut owner), "sessionId"), session);
    send_command(&mut owner, &format!(r#"{{"id":3,"method":"Target.setAutoAttach","params":{{"autoAttach":true,"waitForDebuggerOnStart":true,"flatten":true}},"sessionId":"{session}"}}"#));
    let answer = next_message(&mut owner);
    assert_eq!(field(&answer, "sessionId"), session);
    assert!(answer.contains(r#""id":3,"result":{}"#), "{answer}");
    send_command(&mut owner, r#"{"id":8,"method":"Target.setAutoAttach","sessionId":"unknown","params":{"autoAttach":false,"waitForDebuggerOnStart":false}}"#);
    assert_eq!(next_message(&mut owner), r#"{"id":8,"error":{"code":-32001,"message":"Session with given id not found."}}"#);
    send_command(&mut owner, r#"{"id":4,"method":"Target.createTarget","params":{"url":"about:blank"}}"#);
    let created = next_message(&mut owner);
    assert!(created.contains(r#""id":4,"result""#), "{created}");
    let sibling = field(&created, "targetId");
    send_command(&mut owner, &format!(r#"{{"id":5,"method":"Target.getTargetInfo","params":{{"targetId":"{sibling}"}}}}"#));
    let info = next_message(&mut owner);
    assert!(info.contains(r#""attached":false"#), "{info}");
    send_command(&mut page, r#"{"id":6,"method":"Target.setAutoAttach","params":{"autoAttach":false,"waitForDebuggerOnStart":false}}"#);
    assert_eq!(next_message(&mut page), r#"{"id":6,"result":{}}"#);
    for params in [r#"{"autoAttach":true}"#, r#"{"autoAttach":true,"waitForDebuggerOnStart":false,"filter":[-1]}"#] {
        send_command(&mut page, &format!(r#"{{"id":7,"method":"Target.setAutoAttach","params":{params}}}"#));
        let error = next_message(&mut page);
        assert!(error.contains(r#""code":-32602"#), "{error}");
    }
}

#[test]
fn auto_attach_defaults_to_supported_targets_and_rejects_unimplemented_wait() {
    let endpoint = endpoint();
    let mut browser = websocket(&endpoint, &format!("/devtools/browser/{}", launch::BROWSER_ID), "");
    send_command(&mut browser, r#"{"id":1,"method":"Target.setAutoAttach","params":{"autoAttach":true,"waitForDebuggerOnStart":false,"flatten":true}}"#);
    let events: Vec<_> = (0..3).map(|_| next_message(&mut browser)).collect();
    assert!(events.iter().all(|event| event.contains("Target.attachedToTarget") && event.contains("\"waitingForDebugger\":false")));
    assert_eq!(events.iter().filter(|event| event.contains("\"type\":\"page\"")).count(), 1);
    assert_eq!(events.iter().filter(|event| event.contains("\"type\":\"browser_ui\"")).count(), 2);
    assert_eq!(next_message(&mut browser), r#"{"id":1,"result":{}}"#);
    send_command(&mut browser, r#"{"id":2,"method":"Target.setAutoAttach","params":{"autoAttach":true,"waitForDebuggerOnStart":true,"flatten":true}}"#);
    assert!(next_message(&mut browser).contains("Waiting for debugger is not supported"));
    send_command(&mut browser, r#"{"id":3,"method":"Target.setAutoAttach","params":{"autoAttach":true,"waitForDebuggerOnStart":false}}"#);
    assert!(next_message(&mut browser).contains("Only flatten protocol is supported"));
}

#[test]
fn unchanged_appliance_native_workload_reaches_the_next_unsupported_command() {
    let mut config = launch::config();
    config.protocol = ProtocolSource::Bytes(FIXTURE.to_vec());
    let (endpoint, navigation) = Endpoint::start_browser(
        SocketAddr::from(([127, 0, 0, 1], 0)), config,
        launch::registry(Box::new(SequenceIds::new())),
    ).expect("the browser endpoint starts");
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let workload = std::process::Command::new("python3").arg("-B").arg(root.join("oracle/launch/contract/native.py"))
        .env("PYTHONPATH", root.join("oracle/launch"))
        .env("CDP_ENDPOINT", format!("http://{}", endpoint.local_addr()))
        .stderr(std::process::Stdio::piped()).spawn().unwrap();
    let request = smol::block_on(smol::future::or(next_navigation(&navigation), async {
        smol::Timer::after(Duration::from_secs(5)).await;
        None
    })).expect("the workload navigates");
    let frame_id = request.target_id().to_owned();
    assert!(request.commit_loader(request.url(), None, "loader"));
    assert!(request.respond(NavigationResult { frame_id, loader_id: Some("loader".into()), error_text: None, is_download: false }));
    let output = workload.wait_with_output().unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("Runtime.evaluate: 'Runtime.evaluate' wasn't found (-32601)"), "{error}");
}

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
    let mut frame = vec![0x81];
    if payload.len() < 126 { frame.push(0x80 | payload.len() as u8); }
    else if payload.len() <= u16::MAX as usize { frame.push(0x80 | 126); frame.extend_from_slice(&(payload.len() as u16).to_be_bytes()); }
    else { frame.push(0x80 | 127); frame.extend_from_slice(&(payload.len() as u64).to_be_bytes()); }
    frame.extend_from_slice(&key);
    frame.extend(payload.iter().enumerate().map(|(index, byte)| byte ^ key[index % 4]));
    frame
}

fn field(message: &str, name: &str) -> String {
    let prefix = format!("\"{name}\":");
    let (_, rest) = message.split_once(&prefix).expect("field exists");
    let value = rest.trim_start().strip_prefix('"').expect("string field");
    value.split_once('"').expect("closing quote").0.into()
}

fn send_command(stream: &mut TcpStream, command: &str) {
    stream.write_all(&masked_text(command.as_bytes())).unwrap();
}

fn next_message(stream: &mut TcpStream) -> String {
    String::from_utf8(read_frame(stream).expect("a frame").1).expect("UTF-8")
}

#[test]
fn stalled_fetches_are_bounded_and_release_their_own_slots() {
    use devtools_endpoint::endpoint::{DocumentDecision, FetchPriority, FetchRequest, FetchResource, MAX_ACTIVE_SUBRESOURCES};

    let (endpoint, _navigation) = Endpoint::start_browser(
        "127.0.0.1:0".parse().unwrap(), launch::embedded_config(), launch::random_registry(),
    ).unwrap();
    let mut page = websocket(&endpoint, &format!("/devtools/page/{}", launch::PAGE_ID), "");
    send_command(&mut page, r#"{"id":1,"method":"Fetch.enable"}"#);
    assert!(next_message(&mut page).contains(r#""result":{}"#));
    let publisher = endpoint.event_publisher();
    let start = |network_id: &'static str| {
        Box::pin(publisher.pause_request(launch::PAGE_ID, FetchRequest {
            frame: launch::PAGE_ID, network_id, resource: FetchResource::Xhr, priority: FetchPriority::High,
            url: "http://example.invalid/api", headers: &[(b"Cookie", b"private=value")],
        }))
    };
    let mut held = Vec::new();
    for _ in 0..=MAX_ACTIVE_SUBRESOURCES {
        let mut request = start("pending");
        assert!(smol::block_on(smol::future::poll_once(request.as_mut())).is_none());
        let event = next_message(&mut page);
        assert!(event.contains("Fetch.requestPaused") && !event.contains("private=value"), "{event}");
        held.push((field(&event, "requestId"), request));
    }
    let refused = smol::block_on(smol::future::poll_once(start("overflow")));
    assert!(matches!(refused, Some(DocumentDecision::Fail(-12))));
    let (removed, cancel) = held.swap_remove(1);
    drop(cancel);
    let mut next = start("replacement");
    assert!(smol::block_on(smol::future::poll_once(next.as_mut())).is_none());
    let event = next_message(&mut page);
    assert_ne!(field(&event, "requestId"), removed);
    send_command(&mut page, &format!(r#"{{"id":2,"method":"Fetch.continueRequest","params":{{"requestId":"{removed}"}}}}"#));
    assert!(next_message(&mut page).contains("Invalid InterceptionId."));
    send_command(&mut page, r#"{"id":3,"method":"Fetch.disable"}"#);
    assert!(next_message(&mut page).contains(r#""result":{}"#));
    for request in held.into_iter().map(|(_, request)| request).chain([next]) {
        assert!(matches!(smol::block_on(smol::future::poll_once(request)), Some(DocumentDecision::Continue(None))));
    }
}

#[test]
fn dispatch_agrees_with_the_method_inventory() {
    let (endpoint, navigation) = Endpoint::start_browser(
        "127.0.0.1:0".parse().unwrap(), launch::embedded_config(), launch::random_registry(),
    ).unwrap();
    let cookies = endpoint.register_cookie_owner().unwrap();
    let cache = endpoint.register_cache_owner().unwrap();
    let _cache_task = smol::spawn(cache.serve(|| Ok(())));
    let _storage = endpoint.register_local_storage().unwrap();
    let mut browser = websocket(&endpoint, &format!("/devtools/browser/{}", launch::BROWSER_ID), "");
    let mut page = websocket(&endpoint, &format!("/devtools/page/{}", launch::PAGE_ID), "");
    send_command(&mut page, r#"{"id":1,"method":"Page.navigate","params":{"url":"https://fixture.test/"}}"#);
    let request = smol::block_on(smol::future::or(next_navigation(&navigation), async {
        smol::Timer::after(Duration::from_secs(2)).await;
        None
    })).expect("navigation reached the owner");
    assert!(request.commit_loader(request.url(), None, "loader"));
    assert!(request.respond(NavigationResult {
        frame_id: launch::PAGE_ID.into(), loader_id: Some("loader".into()), error_text: None, is_download: false,
    }));
    assert!(next_message(&mut page).contains(r#""loaderId":"loader""#));
    let (renderer, commands) = smol::channel::bounded(1);
    assert!(endpoint.event_publisher().rendered(launch::PAGE_ID, "loader", renderer, [1.0, 2.0], String::new()));

    let inventory = include_str!("../method-inventory.tsv");
    for (id, line) in (10..).zip(inventory.lines().skip(1)) {
        let (method, fields) = line.split_once('\t').unwrap();
        let route = fields.split('\t').next().unwrap();
        if method == "Browser.close" { continue; }
        let stream = if method.starts_with("Target.") || method.starts_with("Browser.") || method.ends_with(".clearCookies") {
            &mut browser
        } else {
            &mut page
        };
        let params = if method == "Emulation.setDeviceMetricsOverride" {
            r#"{"width":800,"height":600,"deviceScaleFactor":1,"mobile":false}"#
        } else {
            "{}"
        };
        let request = format!(r#"{{"id":{id},"method":"{method}","params":{params}}}"#);
        send_command(stream, &request);
        if matches!(route, "renderer" | "inspector") {
            let received = smol::block_on(smol::future::or(async { commands.recv().await.ok() }, async {
                smol::Timer::after(Duration::from_secs(2)).await;
                None
            })).unwrap_or_else(|| panic!("{method} did not reach the renderer"));
            let devtools_endpoint::endpoint::RendererRequest::Protocol { method: routed, message } = &received.request else {
                panic!("{method} did not reach the renderer as a protocol command");
            };
            assert_eq!(routed, method);
            assert_eq!(message, request.as_bytes());
            received.respond(format!(r#"{{"id":{id},"result":{{}}}}"#).as_bytes());
        }
        if method == "Page.reload" {
            let reload = smol::block_on(smol::future::or(next_navigation(&navigation), async {
                smol::Timer::after(Duration::from_secs(2)).await;
                None
            })).expect("reload reached the navigation owner");
            assert_eq!(reload.url(), "https://fixture.test/");
            assert!(reload.respond(NavigationResult {
                frame_id: launch::PAGE_ID.into(), loader_id: Some("reload".into()),
                error_text: None, is_download: false,
            }));
        }
        if method == "Page.stopLoading" {
            let command = smol::block_on(smol::future::or(navigation.recv(), async {
                smol::Timer::after(Duration::from_secs(2)).await;
                None
            })).expect("the stop reached the navigation owner");
            let PageCommand::StopLoading(stop) = command else { panic!("expected a stop, not {command:?}"); };
            assert_eq!(stop.target_id(), launch::PAGE_ID);
            assert!(stop.respond());
        }
        if matches!(method, "Network.getAllCookies" | "Network.getCookies" | "Storage.getCookies" |
            "Network.clearBrowserCookies" | "Storage.clearCookies") {
            let query = smol::block_on(smol::future::or(cookies.recv(), async {
                smol::Timer::after(Duration::from_secs(2)).await;
                None
            })).unwrap_or_else(|| panic!("{method} did not reach the cookie owner"));
            use devtools_endpoint::cookie_access::CookieReply;
            query.complete(Ok(if method.contains(".get") { CookieReply::Cookies(Vec::new()) } else { CookieReply::Done }));
        }
        let reply = next_message(stream);
        assert!(reply.starts_with(&format!(r#"{{"id":{id},"#)), "{method}: {reply}");
        if route == "pending" {
            assert_eq!(reply, format!(r#"{{"id":{id},"error":{{"code":-32601,"message":"'{method}' wasn't found"}}}}"#));
        } else {
            assert!(!reply.contains(r#""code":-32601"#), "{method}: {reply}");
        }
    }

    send_command(&mut browser, &format!(r#"{{"id":200,"method":"Target.attachToTarget","params":{{"targetId":"{}","flatten":true}}}}"#, launch::PAGE_ID));
    let session = field(&next_message(&mut browser), "sessionId");
    assert_eq!(field(&next_message(&mut browser), "sessionId"), session);
    send_command(&mut browser, &format!(r#"{{"id":201,"method":"Network.getCertificate","sessionId":"{session}"}}"#));
    let invalid = next_message(&mut browser);
    assert!(invalid.contains(r#""code":-32602"#), "{invalid}");
    assert_eq!(field(&invalid, "sessionId"), session);
    send_command(&mut browser, &format!(r#"{{"id":202,"method":"Network.unknown","sessionId":"{session}"}}"#));
    assert_eq!(next_message(&mut browser), format!(r#"{{"id":202,"error":{{"code":-32601,"message":"'Network.unknown' wasn't found"}},"sessionId":"{session}"}}"#));
    send_command(&mut browser, r#"{"id":203,"method":"Browser.close"}"#);
    assert_eq!(next_message(&mut browser), r#"{"id":203,"result":{}}"#);
}

#[test]
fn target_info_defaults_to_the_current_page_session() {
    let endpoint = endpoint();
    let mut browser = websocket(&endpoint, &format!("/devtools/browser/{}", launch::BROWSER_ID), "");
    let mut page = websocket(&endpoint, &format!("/devtools/page/{}", launch::PAGE_ID), "");
    send_command(&mut browser, r#"{"id":1,"method":"Target.getTargetInfo"}"#);
    assert_eq!(field(&next_message(&mut browser), "targetId"), launch::BROWSER_ID);
    send_command(&mut page, r#"{"id":2,"method":"Target.getTargetInfo"}"#);
    assert_eq!(field(&next_message(&mut page), "targetId"), launch::PAGE_ID);
    send_command(&mut browser, &format!(r#"{{"id":3,"method":"Target.attachToTarget","params":{{"targetId":"{}","flatten":true}}}}"#, launch::PAGE_ID));
    let session = field(&next_message(&mut browser), "sessionId");
    assert_eq!(field(&next_message(&mut browser), "sessionId"), session);
    send_command(&mut browser, &format!(r#"{{"id":4,"method":"Target.getTargetInfo","sessionId":"{session}"}}"#));
    let reply = next_message(&mut browser);
    assert_eq!(field(&reply, "targetId"), launch::PAGE_ID);
    assert_eq!(field(&reply, "sessionId"), session);
    send_command(&mut browser, &format!(r#"{{"id":5,"method":"Target.getTargetInfo","params":{{"targetId":"{}"}},"sessionId":"{session}"}}"#, launch::OMNIBOX_ID));
    assert_eq!(field(&next_message(&mut browser), "targetId"), launch::OMNIBOX_ID);
    send_command(&mut page, r#"{"id":6,"method":"Target.getTargetInfo","params":{"targetId":"missing"}}"#);
    assert_eq!(next_message(&mut page), r#"{"id":6,"error":{"code":-32602,"message":"No target with given id found"}}"#);
}

#[test]
fn discovery_delivers_inventory_and_target_changes_per_browser_connection() {
    let endpoint = endpoint();
    let path = format!("/devtools/browser/{}", launch::BROWSER_ID);
    let mut first = websocket(&endpoint, &path, "");
    let mut second = websocket(&endpoint, &path, "");
    send_command(&mut first, r#"{"id":1,"method":"Target.setDiscoverTargets","params":{"discover":true,"filter":[{"type":"page"}]}}"#);
    let initial = next_message(&mut first);
    assert!(initial.contains(r#""method":"Target.targetCreated""#));
    assert_eq!(field(&initial, "targetId"), launch::PAGE_ID);
    assert_eq!(next_message(&mut first), r#"{"id":1,"result":{}}"#);
    send_command(&mut first, r#"{"id":2,"method":"Target.setDiscoverTargets","params":{"discover":true,"filter":[{"type":"page"}]}}"#);
    assert_eq!(next_message(&mut first), r#"{"id":2,"result":{}}"#);
    send_command(&mut second, r#"{"id":3,"method":"Target.setDiscoverTargets","params":{"discover":true,"filter":[{"type":"browser_ui"}]}}"#);
    for _ in 0..2 { assert!(next_message(&mut second).contains(r#""method":"Target.targetCreated""#)); }
    assert_eq!(next_message(&mut second), r#"{"id":3,"result":{}}"#);
    send_command(&mut first, r#"{"id":4,"method":"Target.createTarget","params":{"url":"about:blank"}}"#);
    let created = next_message(&mut first);
    assert!(created.contains(r#""method":"Target.targetCreated""#));
    let target = field(&created, "targetId");
    assert_eq!(field(&next_message(&mut first), "targetId"), target);
    expect_no_frame(&mut second);
    send_command(&mut first, &format!(r#"{{"id":5,"method":"Target.attachToTarget","params":{{"targetId":"{target}","flatten":true}}}}"#));
    let changed = next_message(&mut first);
    assert!(changed.contains(r#""method":"Target.targetInfoChanged""#) && changed.contains(r#""attached":true"#));
    let session = field(&next_message(&mut first), "sessionId");
    assert_eq!(field(&next_message(&mut first), "sessionId"), session);
    send_command(&mut first, &format!(r#"{{"id":6,"method":"Target.detachFromTarget","params":{{"sessionId":"{session}"}}}}"#));
    let changed = next_message(&mut first);
    assert!(changed.contains(r#""method":"Target.targetInfoChanged""#) && changed.contains(r#""attached":false"#));
    assert!(next_message(&mut first).contains(r#""method":"Target.detachedFromTarget""#));
    assert_eq!(next_message(&mut first), r#"{"id":6,"result":{}}"#);
    send_command(&mut first, &format!(r#"{{"id":7,"method":"Target.closeTarget","params":{{"targetId":"{target}"}}}}"#));
    let destroyed = next_message(&mut first);
    assert!(destroyed.contains(r#""method":"Target.targetDestroyed""#));
    assert_eq!(field(&destroyed, "targetId"), target);
    assert_eq!(next_message(&mut first), r#"{"id":7,"result":{"success":true}}"#);
    send_command(&mut first, r#"{"id":8,"method":"Target.setDiscoverTargets","params":{"discover":false}}"#);
    assert_eq!(next_message(&mut first), r#"{"id":8,"result":{}}"#);
    send_command(&mut second, r#"{"id":9,"method":"Target.createTarget","params":{"url":"about:blank"}}"#);
    assert!(next_message(&mut second).contains(r#""id":9,"result""#));
    expect_no_frame(&mut first);
}

#[test]
fn discovery_closing_an_attached_target_reports_detach_before_destruction() {
    let endpoint = endpoint();
    let mut browser = websocket(&endpoint, &format!("/devtools/browser/{}", launch::BROWSER_ID), "");
    send_command(&mut browser, r#"{"id":1,"method":"Target.setDiscoverTargets","params":{"discover":true,"filter":[{"type":"page"}]}}"#);
    next_message(&mut browser);
    next_message(&mut browser);
    send_command(&mut browser, r#"{"id":2,"method":"Target.createTarget","params":{"url":"about:blank"}}"#);
    let target = field(&next_message(&mut browser), "targetId");
    next_message(&mut browser);
    send_command(&mut browser, &format!(r#"{{"id":3,"method":"Target.attachToTarget","params":{{"targetId":"{target}","flatten":true}}}}"#));
    assert!(next_message(&mut browser).contains(r#""method":"Target.targetInfoChanged""#));
    next_message(&mut browser);
    next_message(&mut browser);
    send_command(&mut browser, &format!(r#"{{"id":4,"method":"Target.closeTarget","params":{{"targetId":"{target}"}}}}"#));
    assert!(next_message(&mut browser).contains(r#""method":"Inspector.detached""#));
    let changed = next_message(&mut browser);
    assert!(changed.contains(r#""method":"Target.targetInfoChanged""#) && changed.contains(r#""attached":false"#));
    assert!(next_message(&mut browser).contains(r#""method":"Target.detachedFromTarget""#));
    assert!(next_message(&mut browser).contains(r#""method":"Target.targetDestroyed""#));
    assert!(next_message(&mut browser).contains(r#""id":4,"result""#));
}

#[test]
fn discovery_validates_filters_and_uses_ordered_first_match() {
    let endpoint = endpoint();
    let mut browser = websocket(&endpoint, &format!("/devtools/browser/{}", launch::BROWSER_ID), "");
    send_command(&mut browser, r#"{"id":1,"method":"Target.setDiscoverTargets","params":{"discover":true,"filter":[{"type":"page","exclude":true},{}]}}"#);
    for _ in 0..2 { assert!(next_message(&mut browser).contains(r#""type":"browser_ui""#)); }
    assert_eq!(next_message(&mut browser), r#"{"id":1,"result":{}}"#);
    send_command(&mut browser, r#"{"id":2,"method":"Target.setDiscoverTargets","params":{"discover":false,"filter":[]}}"#);
    assert!(next_message(&mut browser).contains("Filter should not be present"));
    send_command(&mut browser, r#"{"id":3,"method":"Target.setDiscoverTargets","params":{"discover":true,"filter":[{"type":"page","exclude":"bad"}]}}"#);
    assert!(next_message(&mut browser).contains("Invalid parameters"));
    send_command(&mut browser, r#"{"id":4,"method":"Target.setDiscoverTargets","params":{"discover":true,"filter":[{"type":"page"}]}}"#);
    let initial = next_message(&mut browser);
    assert_eq!(field(&initial, "targetId"), launch::PAGE_ID);
    assert_eq!(next_message(&mut browser), r#"{"id":4,"result":{}}"#);
    send_command(&mut browser, r#"{"id":5,"method":"Target.setDiscoverTargets","params":{"discover":false}}"#);
    assert_eq!(next_message(&mut browser), r#"{"id":5,"result":{}}"#);
    send_command(&mut browser, r#"{"id":6,"method":"Target.setDiscoverTargets","params":{"discover":true,"filter":[]}}"#);
    assert_eq!(next_message(&mut browser), r#"{"id":6,"result":{}}"#);
    send_command(&mut browser, r#"{"id":7,"method":"Target.createTarget","params":{"url":"about:blank"}}"#);
    assert!(next_message(&mut browser).contains(r#""id":7,"result""#));
    expect_no_frame(&mut browser);
}

#[test]
fn flattened_sessions_route_navigation_events_and_detach_per_connection() {
    let (endpoint, receiver) = Endpoint::start_with_navigation(
        SocketAddr::from(([127, 0, 0, 1], 0)), launch::config(), launch::registry(Box::new(SequenceIds::new())),
    ).unwrap();
    let path = format!("/devtools/browser/{}", launch::BROWSER_ID);
    let mut browser = websocket(&endpoint, &path, "");
    let mut other = websocket(&endpoint, &path, "");
    send_command(&mut browser, r#"{"id":1,"method":"Target.createTarget","params":{"url":"about:blank"}}"#);
    let target = field(&next_message(&mut browser), "targetId");
    let mut sessions = Vec::new();
    for id in [2, 3] {
        send_command(&mut browser, &format!(r#"{{"id":{id},"method":"Target.attachToTarget","params":{{"targetId":"{target}","flatten":true}}}}"#));
        let event = next_message(&mut browser);
        assert!(event.contains(r#""method":"Target.attachedToTarget""#));
        assert!(event.contains(r#""attached":true"#));
        let session = field(&event, "sessionId");
        assert_eq!(field(&next_message(&mut browser), "sessionId"), session);
        sessions.push(session);
    }
    assert_ne!(sessions[0], sessions[1]);
    send_command(&mut browser, &format!(r#"{{"id":30,"method":"Target.detachFromTarget","params":{{"targetId":"{target}"}}}}"#));
    assert_eq!(next_message(&mut browser), r#"{"id":30,"error":{"code":-32000,"message":"Multiple sessions attached, specify id."}}"#);
    send_command(&mut other, &format!(r#"{{"id":4,"method":"Network.enable","sessionId":"{}"}}"#, sessions[0]));
    assert_eq!(next_message(&mut other), r#"{"id":4,"error":{"code":-32001,"message":"Session with given id not found."}}"#);
    send_command(&mut browser, &format!(r#"{{"id":5,"method":"Network.enable","sessionId":"{}"}}"#, sessions[0]));
    assert_eq!(next_message(&mut browser), format!(r#"{{"id":5,"result":{{}},"sessionId":"{}"}}"#, sessions[0]));
    assert_eq!(endpoint.publish(&Session::Page(target.clone()), EVENT), 1);
    assert_eq!(field(&next_message(&mut browser), "sessionId"), sessions[0]);
    send_command(&mut browser, &format!(r#"{{"id":6,"method":"Page.navigate","params":{{"url":"https://example.test/"}},"sessionId":"{}"}}"#, sessions[0]));
    let navigation = smol::block_on(smol::future::or(next_navigation(&receiver), async { smol::Timer::after(Duration::from_secs(2)).await; None })).unwrap_or_else(|| panic!("missing navigation; reply {:?}", read_frame(&mut browser)));
    assert_eq!(navigation.target_id(), target);
    assert_eq!(navigation.url(), "https://example.test/");
    assert!(navigation.respond(NavigationResult { frame_id: "frame".into(), loader_id: Some("loader".into()), error_text: None, is_download: false }));
    assert_eq!(next_message(&mut browser), format!(r#"{{"id":6,"result":{{"frameId":"frame","loaderId":"loader","isDownload":false}},"sessionId":"{}"}}"#, sessions[0]));
    send_command(&mut browser, &format!(r#"{{"id":60,"method":"Page.navigate","params":{{"url":"https://example.test/late"}},"sessionId":"{}"}}"#, sessions[0]));
    let late = smol::block_on(smol::future::or(next_navigation(&receiver), async { smol::Timer::after(Duration::from_secs(2)).await; None })).expect("a flattened navigation request");
    send_command(&mut browser, &format!(r#"{{"id":7,"method":"Target.detachFromTarget","params":{{"sessionId":"{}"}}}}"#, sessions[0]));
    assert_eq!(field(&next_message(&mut browser), "sessionId"), sessions[0]);
    assert_eq!(next_message(&mut browser), r#"{"id":7,"result":{}}"#);
    assert!(!late.respond(NavigationResult { frame_id: "late".into(), loader_id: None, error_text: None, is_download: false }));
    send_command(&mut browser, &format!(r#"{{"id":8,"method":"Network.enable","sessionId":"{}"}}"#, sessions[0]));
    assert_eq!(next_message(&mut browser), r#"{"id":8,"error":{"code":-32001,"message":"Session with given id not found."}}"#);
    send_command(&mut browser, &format!(r#"{{"id":9,"method":"Target.detachFromTarget","params":{{"sessionId":"{}"}}}}"#, sessions[0]));
    assert_eq!(next_message(&mut browser), r#"{"id":9,"error":{"code":-32602,"message":"No session with given id"}}"#);
    send_command(&mut browser, &format!(r#"{{"id":10,"method":"Network.enable","sessionId":"{}"}}"#, sessions[1]));
    assert_eq!(field(&next_message(&mut browser), "sessionId"), sessions[1]);
    assert_eq!(endpoint.publish(&Session::Page(target.clone()), EVENT), 1);
    assert_eq!(field(&next_message(&mut browser), "sessionId"), sessions[1]);
    send_command(&mut browser, &format!(r#"{{"id":101,"method":"Page.navigate","params":{{}},"sessionId":"{}"}}"#, sessions[1]));
    let invalid = next_message(&mut browser);
    assert!(invalid.contains("Invalid parameters"));
    assert_eq!(field(&invalid, "sessionId"), sessions[1]);
    send_command(&mut browser, &format!(r#"{{"id":11,"method":"Target.closeTarget","params":{{"targetId":"{target}"}}}}"#));
    let inspector = next_message(&mut browser);
    assert!(inspector.contains(r#""method":"Inspector.detached""#));
    assert_eq!(field(&inspector, "sessionId"), sessions[1]);
    assert!(next_message(&mut browser).contains(r#""method":"Target.detachedFromTarget""#));
    assert_eq!(next_message(&mut browser), r#"{"id":11,"result":{"success":true}}"#);
    send_command(&mut browser, &format!(r#"{{"id":12,"method":"Target.attachToTarget","params":{{"targetId":"{target}","flatten":true}}}}"#));
    assert_eq!(next_message(&mut browser), r#"{"id":12,"error":{"code":-32602,"message":"No target with given id found"}}"#);
}

#[test]
fn flattened_sessions_isolate_targets_and_close_across_connections() {
    let endpoint = endpoint();
    let path = format!("/devtools/browser/{}", launch::BROWSER_ID);
    let mut first = websocket(&endpoint, &path, "");
    let mut second = websocket(&endpoint, &path, "");
    let mut pages = Vec::new();
    for id in [1, 2] {
        send_command(&mut first, &format!(r#"{{"id":{id},"method":"Target.createTarget","params":{{"url":"about:blank"}}}}"#));
        pages.push(field(&next_message(&mut first), "targetId"));
    }
    let mut sessions = Vec::new();
    for (stream, page) in [(&mut first, &pages[0]), (&mut second, &pages[1])] {
        send_command(stream, &format!(r#"{{"id":3,"method":"Target.attachToTarget","params":{{"targetId":"{page}","flatten":true}}}}"#));
        let session = field(&next_message(stream), "sessionId");
        assert_eq!(field(&next_message(stream), "sessionId"), session);
        send_command(stream, &format!(r#"{{"id":4,"method":"Network.enable","sessionId":"{session}"}}"#));
        assert_eq!(field(&next_message(stream), "sessionId"), session);
        sessions.push(session);
    }
    assert_eq!(endpoint.publish(&Session::Page(pages[0].clone()), EVENT), 1);
    assert_eq!(field(&next_message(&mut first), "sessionId"), sessions[0]);
    expect_no_frame(&mut second);
    assert_eq!(endpoint.publish(&Session::Page(pages[1].clone()), EVENT), 1);
    assert_eq!(field(&next_message(&mut second), "sessionId"), sessions[1]);
    send_command(&mut first, &format!(r#"{{"id":5,"method":"Target.closeTarget","params":{{"targetId":"{}"}}}}"#, pages[1]));
    assert_eq!(next_message(&mut first), r#"{"id":5,"result":{"success":true}}"#);
    let event = next_message(&mut second);
    assert!(event.contains(r#""method":"Inspector.detached""#));
    assert_eq!(field(&event, "sessionId"), sessions[1]);
    assert!(next_message(&mut second).contains(r#""method":"Target.detachedFromTarget""#));
    assert_eq!(endpoint.publish(&Session::Page(pages[1].clone()), EVENT), 0);
    send_command(&mut second, &format!(r#"{{"id":6,"method":"Network.enable","sessionId":"{}"}}"#, sessions[1]));
    assert_eq!(next_message(&mut second), r#"{"id":6,"error":{"code":-32001,"message":"Session with given id not found."}}"#);
}

#[test]
fn legacy_attachment_rejects_flattened_commands_and_detaches_by_target() {
    let endpoint = endpoint();
    let mut browser = websocket(&endpoint, &format!("/devtools/browser/{}", launch::BROWSER_ID), "");
    for (id, flatten) in [(1, ""), (5, r#", "flatten":false"#)] {
        send_command(&mut browser, &format!(r#"{{"id":{id},"method":"Target.attachToTarget","params":{{"targetId":"{}"{flatten}}}}}"#, launch::PAGE_ID));
        let session = field(&next_message(&mut browser), "sessionId");
        assert_eq!(field(&next_message(&mut browser), "sessionId"), session);
        send_command(&mut browser, &format!(r#"{{"id":{},"method":"Network.enable","sessionId":"{session}"}}"#, id + 1));
        assert_eq!(next_message(&mut browser), format!(r#"{{"id":{},"error":{{"code":-32001,"message":"Session with given id not found."}}}}"#, id + 1));
        send_command(&mut browser, &format!(r#"{{"id":{},"method":"Target.detachFromTarget","params":{{}}}}"#, id + 2));
        assert_eq!(next_message(&mut browser), format!(r#"{{"id":{},"error":{{"code":-32602,"message":"Session id must be specified"}}}}"#, id + 2));
        send_command(&mut browser, &format!(r#"{{"id":{},"method":"Target.detachFromTarget","params":{{"targetId":"{}"}}}}"#, id + 3, launch::PAGE_ID));
        assert_eq!(field(&next_message(&mut browser), "sessionId"), session);
        assert_eq!(next_message(&mut browser), format!(r#"{{"id":{},"result":{{}}}}"#, id + 3));
    }
}

#[test]
fn socket_close_detaches_owned_sessions_and_updates_target_info() {
    let endpoint = endpoint();
    let path = format!("/devtools/browser/{}", launch::BROWSER_ID);
    let mut owner = websocket(&endpoint, &path, "");
    let mut observer = websocket(&endpoint, &path, "");
    send_command(&mut owner, &format!(r#"{{"id":1,"method":"Target.attachToTarget","params":{{"targetId":"{}","flatten":true}}}}"#, launch::PAGE_ID));
    let session = field(&next_message(&mut owner), "sessionId");
    assert_eq!(field(&next_message(&mut owner), "sessionId"), session);
    send_command(&mut owner, &format!(r#"{{"id":2,"method":"Network.enable","sessionId":"{session}"}}"#));
    assert_eq!(field(&next_message(&mut owner), "sessionId"), session);
    owner.write_all(&[0x88, 0x80, 1, 2, 3, 4]).unwrap();
    assert_eq!(read_frame(&mut owner).unwrap().0, 0x88);
    drop(owner);
    send_command(&mut observer, &format!(r#"{{"id":3,"method":"Target.getTargetInfo","params":{{"targetId":"{}"}}}}"#, launch::PAGE_ID));
    assert!(next_message(&mut observer).contains(r#""attached":false"#));
    assert_eq!(endpoint.publish(&Session::Page(launch::PAGE_ID.into()), EVENT), 0);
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
    let command = smol::block_on(next_navigation(&receiver)).expect("a navigation request");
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
    let command = smol::block_on(next_navigation(&receiver)).expect("the navigation request");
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
    let first = smol::block_on(next_navigation(&receiver)).unwrap();
    let second = smol::block_on(next_navigation(&receiver)).unwrap();
    assert!(second.respond(NavigationResult { frame_id: "frame".into(), loader_id: None, error_text: Some("net error".into()), is_download: false }));
    drop(first);
    assert_eq!(read_frame(&mut page).unwrap().1, br#"{"id":32,"result":{"frameId":"frame","errorText":"net error","isDownload":false}}"#);
    assert!(String::from_utf8(read_frame(&mut page).unwrap().1).unwrap().contains(r#""id":31,"error""#));
    drop(endpoint);
    assert!(smol::block_on(next_navigation(&receiver)).is_none());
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

#[test]
fn extra_headers_follow_page_sessions_and_are_snapshotted() {
    let (endpoint, receiver) = Endpoint::start_with_navigation(
        "127.0.0.1:0".parse().unwrap(), launch::config(), launch::registry(Box::new(SequenceIds::new())),
    ).unwrap();
    let mut browser = websocket(&endpoint, &format!("/devtools/browser/{}", launch::BROWSER_ID), "");
    let mut sessions = Vec::new();
    for id in [1, 2] {
        send_command(&mut browser, &format!(r#"{{"id":{id},"method":"Target.attachToTarget","params":{{"targetId":"{}","flatten":true}}}}"#, launch::PAGE_ID));
        let session = field(&next_message(&mut browser), "sessionId");
        assert_eq!(field(&next_message(&mut browser), "sessionId"), session);
        sessions.push(session);
    }
    let send = |browser: &mut TcpStream, id, session: &str, method: &str, params: &str| {
        send_command(browser, &format!(r#"{{"id":{id},"method":"{method}","params":{params},"sessionId":"{session}"}}"#));
    };
    send(&mut browser, 3, &sessions[0], "Network.setExtraHTTPHeaders", r#"{"headers":{"X-Test":"first","Accept":"old"}}"#);
    assert!(next_message(&mut browser).contains(r#""id":3,"result":{}"#));
    send(&mut browser, 4, &sessions[1], "Network.setExtraHTTPHeaders", r#"{"headers":{"accept":"new"}}"#);
    assert!(next_message(&mut browser).contains(r#""id":4,"result":{}"#));
    send_command(&mut browser, r#"{"id":14,"method":"Target.createTarget","params":{"url":"about:blank"}}"#);
    let other_target = field(&next_message(&mut browser), "targetId");
    send_command(&mut browser, &format!(r#"{{"id":15,"method":"Target.attachToTarget","params":{{"targetId":"{other_target}","flatten":true}}}}"#));
    let other_session = field(&next_message(&mut browser), "sessionId");
    next_message(&mut browser);
    send(&mut browser, 16, &other_session, "Page.navigate", r#"{"url":"http://example.test/"}"#);
    let other = smol::block_on(next_navigation(&receiver)).unwrap();
    assert!(other.extra_headers().is_empty());
    assert!(other.respond(NavigationResult { frame_id: other_target, loader_id: None, error_text: None, is_download: false }));
    next_message(&mut browser);
    for (id, params, error) in [
        (5, r#"{"headers":{"X-Test":1}}"#, "Invalid header value, string expected"),
        (6, r#"{"headers":{"bad name":"value"}}"#, "Invalid header name"),
        (7, r#"{"headers":{"X-Test":"a\nb"}}"#, "Invalid header value"),
    ] {
        send(&mut browser, id, &sessions[0], "Network.setExtraHTTPHeaders", params);
        let reply = next_message(&mut browser);
        assert!(reply.contains("\"code\":-32602") && reply.contains(error), "{reply}");
    }
    send(&mut browser, 8, &sessions[0], "Page.navigate", r#"{"url":"http://example.test/"}"#);
    let navigation = smol::block_on(next_navigation(&receiver)).unwrap();
    assert_eq!(navigation.extra_headers(), &[(b"X-Test".to_vec(), b"first".to_vec()), (b"accept".to_vec(), b"new".to_vec())]);
    send(&mut browser, 9, &sessions[0], "Network.enable", "{}");
    assert!(next_message(&mut browser).contains(r#""id":9,"result":{}"#));
    send(&mut browser, 10, &sessions[0], "Network.disable", "{}");
    assert!(next_message(&mut browser).contains(r#""id":10,"result":{}"#));
    assert_eq!(navigation.extra_headers().len(), 2);
    assert!(navigation.respond(NavigationResult { frame_id: launch::PAGE_ID.into(), loader_id: None, error_text: None, is_download: false }));
    assert!(next_message(&mut browser).contains(r#""id":8,"result"#));
    send(&mut browser, 11, &sessions[1], "Page.navigate", r#"{"url":"http://example.test/"}"#);
    let navigation = smol::block_on(next_navigation(&receiver)).unwrap();
    assert_eq!(navigation.extra_headers(), &[(b"accept".to_vec(), b"new".to_vec())]);
    assert!(navigation.respond(NavigationResult { frame_id: launch::PAGE_ID.into(), loader_id: None, error_text: None, is_download: false }));
    next_message(&mut browser);
    send_command(&mut browser, &format!(r#"{{"id":12,"method":"Target.detachFromTarget","params":{{"sessionId":"{}"}}}}"#, sessions[1]));
    next_message(&mut browser);
    next_message(&mut browser);
    send(&mut browser, 13, &sessions[0], "Page.navigate", r#"{"url":"http://example.test/"}"#);
    let navigation = smol::block_on(next_navigation(&receiver)).unwrap();
    assert!(navigation.extra_headers().is_empty());
    assert!(navigation.respond(NavigationResult { frame_id: launch::PAGE_ID.into(), loader_id: None, error_text: None, is_download: false }));
    next_message(&mut browser);
}

#[test]
fn flattened_cache_overrides_combine_and_detach_with_their_session() {
    use devtools_endpoint::endpoint::CachePolicy;
    let (endpoint, receiver) = Endpoint::start_with_navigation(
        "127.0.0.1:0".parse().unwrap(), launch::config(), launch::registry(Box::new(SequenceIds::new())),
    ).unwrap();
    let mut browser = websocket(&endpoint, &format!("/devtools/browser/{}", launch::BROWSER_ID), "");
    let mut sessions = Vec::new();
    for id in [1, 2] {
        send_command(&mut browser, &format!(r#"{{"id":{id},"method":"Target.attachToTarget","params":{{"targetId":"{}","flatten":true}}}}"#, launch::PAGE_ID));
        let session = field(&next_message(&mut browser), "sessionId");
        assert_eq!(field(&next_message(&mut browser), "sessionId"), session);
        sessions.push(session);
    }
    for (id, session, disabled) in [(3, &sessions[0], true), (4, &sessions[1], false)] {
        send_command(&mut browser, &format!(r#"{{"id":{id},"method":"Network.setCacheDisabled","params":{{"cacheDisabled":{disabled}}},"sessionId":"{session}"}}"#));
        let reply = next_message(&mut browser);
        assert!(reply.contains(&format!("\"id\":{id},\"result\":{{}}")), "{reply}");
        assert_eq!(field(&reply, "sessionId"), *session);
    }
    for (id, expected) in [(5, CachePolicy::Bypass), (7, CachePolicy::Default)] {
        if id == 7 {
            send_command(&mut browser, &format!(r#"{{"id":6,"method":"Target.detachFromTarget","params":{{"sessionId":"{}"}}}}"#, sessions[0]));
            assert!(next_message(&mut browser).contains(r#""method":"Target.detachedFromTarget""#));
            assert_eq!(next_message(&mut browser), r#"{"id":6,"result":{}}"#);
        }
        send_command(&mut browser, &format!(r#"{{"id":{id},"method":"Page.navigate","params":{{"url":"http://cache.test/"}},"sessionId":"{}"}}"#, sessions[1]));
        let navigation = smol::block_on(next_navigation(&receiver)).expect("the navigation reaches its consumer");
        assert_eq!(navigation.cache_policy(), expected);
        assert!(navigation.respond(NavigationResult { frame_id: launch::PAGE_ID.into(), loader_id: None, error_text: None, is_download: false }));
        let reply = next_message(&mut browser);
        assert_eq!(field(&reply, "sessionId"), sessions[1]);
        assert!(reply.contains(&format!("\"id\":{id},\"result\":")), "{reply}");
    }
}

#[test]
fn endpoint_rejects_non_loopback_addresses() {
    for address in ["0.0.0.0:0", "[::]:0", "192.0.2.1:0"] {
        let result = Endpoint::start(address.parse().unwrap(), launch::config(), launch::random_registry());
        assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::InvalidInput);
    }
}

#[test]
fn concurrent_clients_survive_disconnects_and_large_messages() {
    let endpoint = endpoint();
    let path = format!("/devtools/page/{}", launch::PAGE_ID);
    let mut clients: Vec<_> = (0..24).map(|_| websocket(&endpoint, &path, "")).collect();
    for (index, client) in clients.iter_mut().enumerate() {
        send_command(client, &format!(r#"{{"id":{index},"method":"Target.getTargetInfo"}}"#));
    }
    for (index, client) in clients.iter_mut().enumerate() {
        assert!(next_message(client).contains(&format!(r#""id":{index},"result""#)));
    }
    clients.truncate(12);
    for _ in 0..24 {
        let mut replacement = websocket(&endpoint, &path, "");
        send_command(&mut replacement, r#"{"id":42,"method":"Target.getTargetInfo"}"#);
        assert!(next_message(&mut replacement).contains(r#""id":42,"result""#));
    }
    clients[0].set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let command = format!(r#"{{"id":99,"method":"Target.getTargetInfo","params":{{"padding":"{}"}}}}"#, "x".repeat(32 * 1024 * 1024 - 64));
    send_command(&mut clients[0], &command);
    let reply = next_message(&mut clients[0]);
    assert!(reply.contains(r#""id":99,"result""#), "{reply}");
    send_command(&mut clients[0], r#"{"id":101,"method":"Network.enable"}"#);
    assert!(next_message(&mut clients[0]).contains(r#""id":101,"result""#));
    let event = format!(r#"{{"method":"Network.dataReceived","params":{{"data":"{}"}}}}"#, "x".repeat(32 * 1024 * 1024 - 64));
    assert_eq!(endpoint.publish(&Session::Page(launch::PAGE_ID.into()), &event), 1);
    assert_eq!(next_message(&mut clients[0]), event);
    send_command(&mut clients[1], r#"{"id":100,"method":"Target.getTargetInfo"}"#);
    assert!(next_message(&mut clients[1]).contains(r#""id":100,"result""#));
}

#[test]
fn connection_admission_is_bounded_without_disrupting_existing_clients() {
    let endpoint = endpoint();
    let path = format!("/devtools/page/{}", launch::PAGE_ID);
    let mut clients: Vec<_> = (0..128).map(|_| websocket(&endpoint, &path, "")).collect();
    let mut excess = connect(&endpoint);
    let _ = excess.write_all(b"GET /json/version HTTP/1.1\r\nHost: localhost\r\n\r\n");
    let mut byte = [0];
    match excess.read(&mut byte) {
        Ok(0) => {},
        Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {},
        result => panic!("excess connection remained open: {result:?}"),
    }
    send_command(&mut clients[0], r#"{"id":1,"method":"Target.getTargetInfo"}"#);
    assert!(next_message(&mut clients[0]).contains(r#""id":1,"result""#));
}

#[test]
fn overflowing_a_stalled_client_does_not_block_another() {
    let endpoint = endpoint();
    let mut slow = websocket(&endpoint, &format!("/devtools/page/{}", launch::PAGE_ID), "");
    let mut healthy = websocket(&endpoint, &format!("/devtools/browser/{}", launch::BROWSER_ID), "");
    healthy.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let _occupants: Vec<_> = (0..126).map(|_| websocket(&endpoint, &format!("/devtools/page/{}", launch::PAGE_ID), "")).collect();
    send_command(&mut slow, r#"{"id":1,"method":"Network.enable"}"#);
    assert!(next_message(&mut slow).contains(r#""id":1,"result""#));
    let target = Session::Page(launch::PAGE_ID.into());
    let event = format!(r#"{{"method":"Network.dataReceived","params":{{"data":"{}"}}}}"#, "x".repeat(8 * 1024 * 1024));
    let mut overflowed = false;
    for _ in 0..32 {
        if endpoint.publish(&target, &event) == 0 { overflowed = true; break; }
    }
    assert!(overflowed);
    send_command(&mut healthy, r#"{"id":2,"method":"Target.getTargetInfo"}"#);
    assert!(next_message(&mut healthy).contains(r#""id":2,"result""#));
    let mut buffer = [0; 65536];
    loop {
        match slow.read(&mut buffer) {
            Ok(0) => break,
            Ok(_) => {},
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => break,
            Err(error) => panic!("stalled connection did not close: {error}"),
        }
    }
    assert_eq!(endpoint.publish(&target, EVENT), 0);
    let mut replacement = websocket(&endpoint, &format!("/devtools/browser/{}", launch::BROWSER_ID), "");
    send_command(&mut replacement, r#"{"id":3,"method":"Target.getTargetInfo"}"#);
    assert!(next_message(&mut replacement).contains(r#""id":3,"result""#));
}

#[test]
fn browser_close_stops_the_endpoint_after_the_requester_disconnects() {
    let (endpoint, navigation) = Endpoint::start_browser(
        "127.0.0.1:0".parse().unwrap(), launch::config(), launch::random_registry(),
    ).unwrap();
    let mut browser = websocket(&endpoint, &format!("/devtools/browser/{}", launch::BROWSER_ID), "");
    send_command(&mut browser, r#"{"id":1,"method":"Browser.close"}"#);
    browser.shutdown(std::net::Shutdown::Both).unwrap();
    drop(browser);
    let stopped = smol::block_on(smol::future::or(
        async { next_navigation(&navigation).await.is_none() },
        async { smol::Timer::after(Duration::from_secs(5)).await; false },
    ));
    assert!(stopped, "browser did not stop after the requester disconnected");
}

#[test]
fn streams_document_progress_per_network_session() {
    let endpoint = endpoint();
    let mut first = websocket(&endpoint, &format!("/devtools/page/{}", launch::PAGE_ID), "");
    let mut second = websocket(&endpoint, &format!("/devtools/page/{}", launch::PAGE_ID), "");
    for page in [&mut first, &mut second] {
        send_command(page, r#"{"id":1,"method":"Network.enable"}"#);
        assert!(next_message(page).contains(r#""id":1,"result""#));
    }
    send_command(&mut first, r#"{"id":2,"method":"Network.streamResourceContent","params":{"requestId":"absent"}}"#);
    assert!(next_message(&mut first).contains("Request with the provided ID does not exists"));
    let capture = endpoint.event_publisher().observe_document(launch::PAGE_ID, "request");
    capture.receive_chunk(b"prefix", 1.0);
    assert!(!next_message(&mut first).contains("\"data\":"));
    assert!(!next_message(&mut second).contains("\"data\":"));
    for id in [3, 4] {
        send_command(&mut first, &format!(r#"{{"id":{id},"method":"Network.streamResourceContent","params":{{"requestId":"request"}}}}"#));
        assert!(next_message(&mut first).contains(r#""bufferedData":"cHJlZml4""#));
    }
    capture.receive_chunk(b"tail", 2.0);
    let event = next_message(&mut first);
    assert!(event.contains(r#""dataLength":4,"encodedDataLength":0,"data":"dGFpbA==""#), "{event}");
    let event = next_message(&mut second);
    assert!(!event.contains("\"data\":"), "{event}");
    send_command(&mut second, r#"{"id":5,"method":"Network.streamResourceContent","params":{"requestId":"request"}}"#);
    assert!(next_message(&mut second).contains(r#""bufferedData":"cHJlZml4dGFpbA==""#));
    capture.fail();
    send_command(&mut first, r#"{"id":6,"method":"Network.streamResourceContent","params":{"requestId":"request"}}"#);
    assert!(next_message(&mut first).contains(r#""bufferedData":"cHJlZml4dGFpbA==""#));
    let complete = endpoint.event_publisher().observe_document(launch::PAGE_ID, "complete");
    complete.receive_chunk(b"done", 3.0);
    next_message(&mut first);
    next_message(&mut second);
    complete.finish(b"text/plain", b"done");
    send_command(&mut first, r#"{"id":7,"method":"Network.streamResourceContent","params":{"requestId":"complete"}}"#);
    assert!(next_message(&mut first).contains("Request with the provided ID has already finished loading"));
    send_command(&mut first, r#"{"id":8,"method":"Network.getResponseBody","params":{"requestId":"complete"}}"#);
    assert!(next_message(&mut first).contains(r#""body":"done","base64Encoded":false"#));
}

#[test]
fn stream_buffer_eviction_and_network_disable_are_explicit() {
    let endpoint = endpoint();
    let mut page = websocket(&endpoint, &format!("/devtools/page/{}", launch::PAGE_ID), "");
    send_command(&mut page, r#"{"id":1,"method":"Network.enable","params":{"maxResourceBufferSize":3}}"#);
    next_message(&mut page);
    let capture = endpoint.event_publisher().observe_document(launch::PAGE_ID, "limited");
    capture.receive_chunk(b"four", 1.0);
    next_message(&mut page);
    send_command(&mut page, r#"{"id":2,"method":"Network.streamResourceContent","params":{"requestId":"limited"}}"#);
    assert!(next_message(&mut page).contains("Request content was evicted from inspector cache"));
    send_command(&mut page, r#"{"id":3,"method":"Network.enable"}"#);
    next_message(&mut page);
    send_command(&mut page, r#"{"id":4,"method":"Network.streamResourceContent","params":{"requestId":"limited"}}"#);
    assert!(next_message(&mut page).contains("Request content was evicted from inspector cache"));
    send_command(&mut page, r#"{"id":5,"method":"Network.disable"}"#);
    next_message(&mut page);
    send_command(&mut page, r#"{"id":6,"method":"Network.enable"}"#);
    next_message(&mut page);
    capture.receive_chunk(b"ignored", 2.0);
    send_command(&mut page, r#"{"id":7,"method":"Network.streamResourceContent","params":{"requestId":"limited"}}"#);
    assert!(next_message(&mut page).contains("Request with the provided ID does not exists"));
}

#[test]
fn local_storage_commands_are_correlated_and_published_after_reply() {
    use devtools_endpoint::local_storage::{LocalStorageEvent, LocalStorageOperation, LocalStorageOutcome};
    let (endpoint, navigation) = Endpoint::start_with_navigation(
        SocketAddr::from(([127, 0, 0, 1], 0)), launch::config(), launch::registry(Box::new(SequenceIds::new())),
    ).unwrap();
    let path = format!("/devtools/page/{}", launch::PAGE_ID);
    let mut first = websocket(&endpoint, &path, "");
    let key_request = format!(r#"{{"id":20,"method":"Storage.getStorageKeyForFrame","params":{{"frameId":"{}"}}}}"#, launch::PAGE_ID);
    send_command(&mut first, &key_request);
    assert!(next_message(&mut first).contains(r#""code":-32601"#));
    let storage = endpoint.register_local_storage().unwrap();
    assert!(endpoint.register_local_storage().is_err());
    let mut second = websocket(&endpoint, &path, "");
    send_command(&mut first, r#"{"id":1,"method":"Page.navigate","params":{"url":"http://a.test/"}}"#);
    let navigation = smol::block_on(next_navigation(&navigation)).unwrap();
    assert!(navigation.commit_loader("http://a.test/", None, "loader"));
    navigation.respond(NavigationResult { frame_id: launch::PAGE_ID.into(), loader_id: Some("loader".into()), error_text: None, is_download: false });
    assert!(next_message(&mut first).contains(r#""id":1,"result""#));
    send_command(&mut first, &key_request);
    assert_eq!(next_message(&mut first), r#"{"id":20,"result":{"storageKey":"http://a.test/"}}"#);
    let mut browser = websocket(&endpoint, &format!("/devtools/browser/{}", launch::BROWSER_ID), "");
    send_command(&mut browser, &format!(r#"{{"id":21,"method":"Target.attachToTarget","params":{{"targetId":"{}","flatten":true}}}}"#, launch::PAGE_ID));
    let session = field(&next_message(&mut browser), "sessionId");
    assert_eq!(field(&next_message(&mut browser), "sessionId"), session);
    send_command(&mut browser, &format!(r#"{{"id":22,"method":"Storage.getStorageKeyForFrame","params":{{"frameId":"{}"}},"sessionId":"{session}"}}"#, launch::PAGE_ID));
    assert_eq!(next_message(&mut browser), format!(r#"{{"id":22,"result":{{"storageKey":"http://a.test/"}},"sessionId":"{session}"}}"#));
    for page in [&mut first, &mut second] {
        send_command(page, r#"{"id":2,"method":"DOMStorage.enable"}"#);
        assert_eq!(next_message(page), r#"{"id":2,"result":{}}"#);
    }
    send_command(&mut first, r#"{"id":3,"method":"DOMStorage.setDOMStorageItem","params":{"storageId":{"storageKey":"http://a.test/","isLocalStorage":true},"key":"\ud800","value":"\udfff"}}"#);
    let command = smol::block_on(storage.recv()).unwrap();
    assert_eq!(command.operation(), &LocalStorageOperation::Set { name: vec![0xd800], value: vec![0xdfff] });
    command.complete(Ok(LocalStorageOutcome::Mutation(Some(LocalStorageEvent::Added { name: vec![0xd800], value: vec![0xdfff] }))));
    assert_eq!(next_message(&mut first), r#"{"id":3,"result":{}}"#);
    let event = next_message(&mut first);
    assert!(event.contains(r#""key":"\ud800","newValue":"\udfff""#), "{event}");
    assert_eq!(next_message(&mut second), event);
}

#[test]
fn bodies_share_a_loader_and_survive_a_failed_replacement_until_commit() {
    let endpoint = endpoint();
    let mut page = websocket(&endpoint, &format!("/devtools/page/{}", launch::PAGE_ID), "");
    send_command(&mut page, r#"{"id":1,"method":"Network.enable","params":{"maxTotalBufferSize":10}}"#);
    next_message(&mut page);
    let publisher = endpoint.event_publisher();
    let first = publisher.observe_document(launch::PAGE_ID, "one");
    first.finish(b"text/plain", b"doc");
    first.commit();

    let data = publisher.observe_resource(launch::PAGE_ID, "one", "stock").unwrap();
    let failed = publisher.observe_document(launch::PAGE_ID, "bad");
    data.receive_chunk(b"tea", 1.0);
    assert!(next_message(&mut page).contains(r#""requestId":"stock""#));
    failed.discard();
    data.finish(b"text/plain", b"tea");

    let response = |socket: &mut TcpStream, request: &str| {
        send_command(socket, &format!(r#"{{"id":2,"method":"Network.getResponseBody","params":{{"requestId":"{request}"}}}}"#));
        next_message(socket)
    };
    for (id, text) in [("one", "doc"), ("stock", "tea")] {
        assert_eq!(response(&mut page, id), format!(r#"{{"id":2,"result":{{"body":"{text}","base64Encoded":false}}}}"#));
    }
    assert!(response(&mut page, "bad").contains("No resource with given identifier found"));

    let larger = publisher.observe_resource(launch::PAGE_ID, "one", "count").unwrap();
    larger.finish(b"text/plain", b"enough");
    assert!(response(&mut page, "one").contains("Request content was evicted from inspector cache"));
    assert!(response(&mut page, "stock").contains(r#""body":"tea""#));
    send_command(&mut page, r#"{"id":3,"method":"Network.enable","params":{"maxTotalBufferSize":7}}"#);
    next_message(&mut page);
    assert!(response(&mut page, "stock").contains("Request content was evicted from inspector cache"));
    assert!(response(&mut page, "count").contains(r#""body":"enough""#));

    let stale = publisher.observe_resource(launch::PAGE_ID, "one", "late").unwrap();
    let next = publisher.observe_document(launch::PAGE_ID, "two");
    first.commit();
    assert_eq!(publisher.observe_resource(launch::PAGE_ID, "two", "two").unwrap_err().kind(),
        std::io::ErrorKind::InvalidInput);
    next.commit();
    next.finish(b"text/plain", b"next");
    stale.finish(b"text/plain", b"oops");
    for id in ["one", "stock", "count", "late"] {
        assert!(response(&mut page, id).contains("No resource with given identifier found"));
    }
    assert!(response(&mut page, "two").contains(r#""body":"next""#));
}

#[test]
fn renderer_headers_follow_acknowledgement_and_survive_rejection_or_drop() {
    let (endpoint, navigation) = Endpoint::start_browser(
        "127.0.0.1:0".parse().unwrap(), launch::embedded_config(), launch::random_registry(),
    ).unwrap();
    let events = endpoint.event_publisher();
    let mut page = websocket(&endpoint, &format!("/devtools/page/{}", launch::PAGE_ID), "");
    send_command(&mut page, r#"{"id":1,"method":"Page.navigate","params":{"url":"https://fixture.test/"}}"#);
    let request = smol::block_on(smol::future::or(next_navigation(&navigation), async {
        smol::Timer::after(Duration::from_secs(2)).await;
        None
    })).expect("navigation reached the owner");
    let (_live, commands) = request.commit_rendered(request.url(), None, "loader", String::new()).unwrap();
    assert!(request.respond(NavigationResult {
        frame_id: launch::PAGE_ID.into(), loader_id: Some("loader".into()), error_text: None, is_download: false,
    }));
    assert!(next_message(&mut page).contains(r#""loaderId":"loader""#));
    let current = || events.renderer_resource_headers(launch::PAGE_ID);
    let accepted = vec![(b"User-Agent".to_vec(), b"accepted".to_vec())];
    for (id, agent) in [(2, "accepted"), (3, "rejected"), (4, "abandoned")] {
        let domain = if id == 3 { "Emulation" } else { "Network" };
        send_command(&mut page, &format!(
            r#"{{"id":{id},"method":"{domain}.setUserAgentOverride","params":{{"userAgent":"{agent}","platform":"platform-{id}"}}}}"#
        ));
        let received = smol::block_on(smol::future::or(async { commands.recv().await.ok() }, async {
            smol::Timer::after(Duration::from_secs(2)).await;
            None
        })).expect("user agent reached the renderer");
        assert_eq!(received.id, id);
        let proposed = received.user_agent_override().unwrap();
        assert_eq!(proposed.agent, agent);
        assert_eq!(proposed.platform.as_ref().unwrap(), &format!("platform-{id}"));
        assert!(!proposed.has_metadata);
        if id == 2 {
            assert!(current().is_empty());
            received.respond(br#"{"id":2,"result":{}}"#);
        } else {
            assert_eq!(current(), accepted);
            if id == 3 { received.reject(br#"{"id":3,"error":{"code":-32000,"message":"unsupported"}}"#); }
            else { drop(received); }
        }
        assert!(next_message(&mut page).contains(&format!(r#""id":{id}"#)));
        assert_eq!(current(), accepted);
        let overrides = events.renderer_overrides(launch::PAGE_ID);
        assert_eq!(overrides.len(), 1);
        assert!(str::from_utf8(&overrides[0].1).unwrap().contains(r#""userAgent":"accepted""#));
    }
    send_command(&mut page, r#"{"id":5,"method":"Page.navigate","params":{"url":"https://fixture.test/next"}}"#);
    let request = smol::block_on(smol::future::or(next_navigation(&navigation), async {
        smol::Timer::after(Duration::from_secs(2)).await;
        None
    })).expect("navigation requested");
    assert_eq!(request.extra_headers(), accepted);
    let selected = request.user_agent_override().unwrap();
    assert_eq!(selected.agent, "accepted");
    assert_eq!(selected.platform.as_deref(), Some("platform-2"));
}
