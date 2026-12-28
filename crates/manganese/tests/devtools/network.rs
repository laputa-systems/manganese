#[path = "network/cache.rs"]
mod cache;

#[path = "network/cookies.rs"]
mod cookies;

#[path = "network/identity.rs"]
mod identity;

#[path = "network/storage.rs"]
mod storage;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

use serde_json::json;

use super::Client;

fn server() -> TcpListener { TcpListener::bind("127.0.0.1:0").unwrap() }

fn with_peer(serve: impl FnOnce() + Send, browse: impl FnOnce()) {
    std::thread::scope(|scope| {
        scope.spawn(serve);
        browse();
    });
}

#[test]
fn response_mutations_reach_the_observer_before_another_command() {
    let listener = server();
    let mut client = Client::open();
    let tab = &client.initial();
    local_page(&mut client, tab, &listener, "<!doctype html><body><p id=out>old</p>");
    let root = client.call(tab, "DOM.getDocument", json!({"depth":-1}));
    let text = &root["root"]["children"][1]["children"][1]["children"][0]["children"][0];
    assert_eq!(text["nodeValue"], "old");
    client.eval(tab, "var xhr=new XMLHttpRequest(); xhr.open('GET','/text'); \
        xhr.onload=function(){document.getElementById('out').firstChild.data=xhr.responseText};xhr.send()");
    let (socket, line) = request(&listener);
    assert!(line.starts_with("GET /text HTTP/1.1"));
    reply(socket, "200 OK\r\nContent-Type: text/plain", "arrived");
    let event: serde_json::Value = serde_json::from_slice(&client.receive()).unwrap();
    assert_eq!(event["sessionId"], *tab);
    assert_eq!(event["method"], "DOM.characterDataModified");
    assert_eq!(event["params"], json!({"nodeId":text["nodeId"],"characterData":"arrived"}));
    client.close();
}

fn accept(listener: &TcpListener) -> TcpStream {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};

    let mut events = [PollFd::new(listener, PollFlags::IN)];
    let deadline = Timespec::try_from(Duration::from_secs(4)).unwrap();
    assert_eq!(poll(&mut events, Some(&deadline)).unwrap(), 1, "expected a connection");
    let socket = listener.accept().unwrap().0;
    socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    socket
}

#[cfg(target_os = "linux")]
#[test]
fn https_rejects_an_untrusted_chain_before_sending_http() {
    use std::sync::Arc;

    use rustls::crypto::{Credentials, Identity, SingleCredential};
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    use rustls::{Connection, ServerConfig, ServerSide, Tcp, VecInput};

    let listener = server();
    let url = format!("https://{}/", listener.local_addr().unwrap());
    with_peer(move || {
        let provider = Arc::new(rustls_graviola::default_provider());
        let key = include_bytes!("../../../asm-headless-fetch/data/leaf.key.der");
        let cert = include_bytes!("../../../asm-headless-fetch/data/leaf.der");
        let key = provider.key_provider.load_private_key(PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.to_vec()))).unwrap();
        let identity = Identity::from_cert_chain(vec![CertificateDer::from(cert.to_vec())]).unwrap();
        let credentials = Credentials::new_unchecked(Arc::new(identity), key);
        let config = ServerConfig::builder(provider).with_no_client_auth()
            .with_server_credential_resolver(Arc::new(SingleCredential::from(credentials))).unwrap();
        let mut connection: Connection<ServerSide, Tcp> = Connection::new(Arc::new(config)).unwrap();
        let mut socket = accept(&listener);
        let mut input = VecInput::default();
        let mut plaintext = Vec::new();
        let mut sent_certificate = false;
        loop {
            let mut buffer = [0; 4096];
            let count = match socket.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => break,
                Err(e) => panic!("TLS peer: {e}"),
            };
            let mut bytes = &buffer[..count];
            while !bytes.is_empty() { input.read(&mut bytes).unwrap(); }
            let mut output = Vec::new();
            if connection.read_tls(&mut input, &mut output).handle_all(&mut plaintext).is_err() { break; }
            if !output.is_empty() {
                socket.write_all(&output).unwrap();
                sent_certificate = true;
            }
        }
        assert!(sent_certificate);
        assert!(plaintext.is_empty());
    }, || {
        let mut client = Client::open();
        let session = &client.initial();
        client.eval(session, "var intact = 31");
        let nav = client.call(session, "Page.navigate", json!({"url":url}));
        assert_eq!(nav["errorText"], "net::ERR_CERT_AUTHORITY_INVALID", "{nav}");
        assert_eq!(client.eval(session, "intact")["value"], 31);
        client.close();
    });
}

#[test]
fn redirects_and_unsupported_policy_cannot_cross_the_document_boundary() {
    let listener = server();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let other = server();
    let cross = format!("http://{}/outside.js", other.local_addr().unwrap());
    with_peer(move || {
        let html = "200 OK\r\nContent-Type: text/html";
        let (socket, _) = request(&listener);
        reply(socket, html, &format!("<script src='{cross}'></script>"));
        let (socket, _) = request(&listener);
        reply(socket, html, "<script src='/jump'></script>");
        let (socket, headers) = request(&listener);
        assert!(headers.starts_with("GET /jump HTTP/1.1"));
        reply(socket, &format!("302 Found\r\nLocation: {cross}"), "");
        let (socket, _) = request(&listener);
        reply(socket, &format!("{html}\r\nContent-Security-Policy: script-src 'none'"), "<script>var leak=1</script>");
        let (socket, _) = request(&listener);
        reply(socket, &format!("{html}\r\nContent-Type: image/png"), "<script>var leak=2</script>");
        let (socket, _) = request(&listener);
        reply(socket, "302 Found\r\nLocation: file:///etc/passwd", "");
    }, || {
        let mut client = Client::open();
        let session = &client.initial();
        client.eval(session, "var retained=11");
        for path in ["direct", "redirect", "restricted", "ambiguous", "scheme"] {
            let failed = client.call(session, "Page.navigate", json!({"url":format!("{origin}/{path}")}));
            assert!(failed["errorText"].is_string(), "{path} {failed}");
            assert_eq!(client.eval(session, "retained")["value"], 11);
        }
        other.set_nonblocking(true).unwrap();
        assert_eq!(other.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
        client.close();
    });
}

#[test]
fn browser_close_aborts_a_stalled_response_and_reaps_the_network_worker() {
    let listener = server();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let mut client = Client::open();
    let session = client.initial();
    client.send(&serde_json::to_vec(&json!({
        "id":client.next, "sessionId":session, "method":"Page.navigate", "params":{"url":url}
    })).unwrap());
    let (mut socket, _) = request(&listener);
    let browser = client.browser.0.id();
    let ids = std::fs::read_to_string(format!("/proc/{browser}/task/{browser}/children")).unwrap();
    let worker = ids.split_whitespace().find(|id| {
        std::fs::read(format!("/proc/{id}/cmdline")).unwrap().ends_with(b"--network\0")
    }).expect("a separate network worker");
    let status = std::fs::read_to_string(format!("/proc/{worker}/status")).unwrap();
    assert!(status.contains("Seccomp:\t2\n"));
    assert!(status.contains("NoNewPrivs:\t1\n"));
    let control = Client::connect(&client.address);
    let _busy_connection = std::mem::replace(&mut client.socket, control);
    client.close();
    assert_eq!(socket.read(&mut [0]).unwrap(), 0);
    assert_eq!(std::fs::metadata(format!("/proc/{worker}")).unwrap_err().kind(), std::io::ErrorKind::NotFound);
}

fn request(listener: &TcpListener) -> (TcpStream, String) {
    let mut socket = accept(listener);
    let mut reader = BufReader::new(&mut socket);
    let mut headers = String::new();
    while !headers.ends_with("\r\n\r\n") {
        assert_ne!(reader.read_line(&mut headers).unwrap(), 0, "incomplete request {headers}");
        assert!(headers.len() < 64 << 10);
    }
    (socket, headers)
}

fn reply(mut socket: TcpStream, head: &str, body: &str) {
    write!(socket, "HTTP/1.1 {head}\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
}

#[test]
fn redirects_commit_final_origin_and_load_classic_script_and_style() {
    let listener = server();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let expected = origin.clone();
    with_peer(move || {
        let (socket, first) = request(&listener);
        assert!(first.starts_with("GET /entry?q=1 HTTP/1.1\r\n"), "{first}");
        assert!(first.contains("\r\nSec-Fetch-Dest: document\r\n"), "{first}");
        assert!(first.contains("\r\nAccept-Language: en-US,en;q=0.9\r\n"), "{first}");
        reply(socket, "302 Found\r\nLocation: /a/index?ok", "");
        let (socket, next) = request(&listener);
        assert!(next.starts_with("GET /a/index?ok HTTP/1.1\r\n"), "{next}");
        reply(socket, "200 OK\r\nContent-Type: text/html; charset=UTF-8",
            "<!doctype html><link rel=stylesheet href=theme.css><body><script>var result='a',inline=document.URL</script>\
             <script src=script.js></script><script>result+='c'</script></body>");
        for (path, dest, mime, body) in [
            ("theme.css", "style", "text/css", "body{background:lime}"),
            ("script.js", "script", "text/javascript", "result+='b';var externalHref=location.href"),
        ] {
            let (socket, sub) = request(&listener);
            assert!(sub.starts_with(&format!("GET /a/{path} HTTP/1.1\r\n")), "{sub}");
            assert!(sub.contains(&format!("\r\nReferer: {expected}/a/index?ok\r\n")), "{sub}");
            assert!(sub.contains(&format!("\r\nSec-Fetch-Dest: {dest}\r\n")), "{sub}");
            reply(socket, &format!("200 OK\r\nContent-Type: {mime}"), body);
        }
    }, || {
        let mut client = Client::open();
        let session = &client.initial();
        client.call(session, "Runtime.enable", json!({}));
        assert_eq!(client.eval(session, "document.URL")["value"], "about:blank");
        client.call(session, super::ADD, json!({"source":"var held=window.location,early=held.href"}));
        let result = client.call(session, "Page.navigate", json!({"url":format!("{origin}/entry?q=1#here")}));
        assert!(result["loaderId"].is_string(), "{result}");
        let frame = &client.call(session, "Page.getFrameTree", json!({}))["frameTree"]["frame"];
        assert_eq!(frame["url"], format!("{origin}/a/index?ok"));
        assert_eq!(frame["urlFragment"], "#here");
        assert_eq!(frame["securityOrigin"], origin);
        assert_eq!(frame["securityOriginDetails"]["isLocalhost"], true);
        assert_eq!(frame["secureContextType"], "SecureLocalhost");
        assert!(client.events.iter().any(|event| event["method"] == "Runtime.executionContextCreated"
            && event["params"]["context"]["origin"] == origin));
        assert_eq!(client.eval(session, "result")["value"], "abc");
        client.call(session, "HeapProfiler.collectGarbage", json!({}));
        let address = format!("{origin}/a/index?ok#here");
        for expression in ["early", "inline", "externalHref", "String(document.location)", "location.href", "document.documentURI"] {
            assert_eq!(client.eval(session, expression)["value"], address, "{expression}");
        }
        assert_eq!(client.eval(session, "held===location && location===document.location")["value"], true);
        let next = "data:text/html,<title>Next</title>#data";
        let result = client.call(session, "Page.navigate", json!({"url":next}));
        assert!(result["loaderId"].is_string(), "{result}");
        assert_eq!(client.eval(session, "early")["value"], next);
        assert_eq!(client.eval(session, "document.URL===early && typeof externalHref==='undefined'")["value"], true);
        client.close();
    });
}

fn intercept(client: &mut Client, session: &str, url: &str, method: &str, params: serde_json::Value) -> serde_json::Value {
    intercept_with(client, session, url, method, params, |_| {})
}

fn intercept_with(client: &mut Client, session: &str, url: &str, method: &str, mut params: serde_json::Value,
    on_pause: impl Fn(&mut Client)) -> serde_json::Value {
    let start = client.next;
    client.next += 2;
    client.send(&serde_json::to_vec(&json!({
        "id":start, "sessionId":session, "method":"Page.navigate", "params":{"url":url}
    })).unwrap());
    let mut loader = None;
    let mut navigation = None;
    let mut resolved = false;
    while navigation.is_none() || !resolved {
        let event: serde_json::Value = serde_json::from_slice(&client.receive()).unwrap();
        assert_eq!(event["sessionId"], session);
        assert!(event.get("error").is_none(), "{event}");
        if event["id"] == start {
            navigation = Some(event["result"].clone());
        } else if event["id"] == start + 1 {
            resolved = true;
        } else if event["method"] == "Network.requestWillBeSent" {
            loader = Some(event["params"]["requestId"].clone());
        } else if event["method"] == "Fetch.requestPaused" {
            let paused = &event["params"];
            assert_eq!(paused["request"]["url"], url);
            assert_eq!(Some(&paused["networkId"]), loader.as_ref());
            if method.starts_with("Fetch.") { params["requestId"] = paused["requestId"].clone(); }
            client.events.push(event);
            on_pause(client);
            client.send(&serde_json::to_vec(&json!({
                "id":start+1, "sessionId":session, "method":method, "params":params
            })).unwrap());
        } else {
            assert!(event["method"].is_string(), "{event}");
            client.events.push(event);
        }
    }
    navigation.unwrap()
}

#[test]
fn fetch_can_fail_or_fulfill_without_dialing_and_network_retains_the_body() {
    use base64::Engine as _;
    let listener = server();
    let url = format!("http://{}/test", listener.local_addr().unwrap());
    let mut client = Client::open();
    let session = &client.initial();
    client.call(session, "Network.enable", json!({}));
    client.call(session, "Fetch.enable", json!({}));
    let denied = intercept(&mut client, session, &url, "Fetch.failRequest", json!({"errorReason":"BlockedByClient"}));
    assert_eq!(denied["errorText"], "net::ERR_BLOCKED_BY_CLIENT");
    assert!(client.events.iter().any(|e| e["method"] == "Network.loadingFailed"));
    let body = "<!doctype html><script>var fromDebugger=99</script>";
    let result = intercept(&mut client, session, &url, "Fetch.fulfillRequest", json!({
        "responseCode":200, "responseHeaders":[{"name":"Content-Type","value":"text/html; charset=utf-8"}],
        "body":base64::engine::general_purpose::STANDARD.encode(body)
    }));
    assert!(result["loaderId"].is_string(), "{result}");
    let id = &result["loaderId"];
    let events: Vec<_> = client.events.iter().filter(|e| e["params"]["requestId"] == *id)
        .map(|e| e["method"].as_str().unwrap()).collect();
    assert_eq!(events, ["Network.responseReceived", "Network.dataReceived", "Network.loadingFinished"]);
    assert_eq!(client.eval(session, "fromDebugger")["value"], 99);
    let captured = client.call(session, "Network.getResponseBody", json!({"requestId":id}));
    assert_eq!(captured, json!({"base64Encoded":false,"body":body}));
    listener.set_nonblocking(true).unwrap();
    assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    client.close();
}

fn compressed(input: &[u8], gzip: bool) -> Vec<u8> {
    use zlib_rs::{Deflate, DeflateFlush, Status};
    let mut codec = Deflate::new(6, true, if gzip { 31 } else { 15 });
    let mut bytes = vec![0; input.len() + 128];
    assert_eq!(codec.compress(input, &mut bytes, DeflateFlush::Finish).unwrap(), Status::StreamEnd);
    bytes.truncate(codec.total_out() as usize);
    bytes
}

fn encoded_reply(mut socket: TcpStream, content_type: &str, encoding: &str, body: &[u8]) {
    write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Encoding: {encoding}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
    socket.write_all(body).unwrap();
}

#[test]
fn compressed_documents_have_wire_lengths_and_decoded_response_bodies() {
    use base64::Engine as _;
    const HTML: &str = "<!doctype html><title>Decoded</title><body>ok</body>";
    let base64 = base64::engine::general_purpose::STANDARD;
    let gzip = compressed(HTML.as_bytes(), true);
    let listener = server();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let responses = [
        ("gzip", gzip.clone()),
        ("deflate", compressed(HTML.as_bytes(), false)),
        ("br", base64.decode("oZgBgGKcLPe7FCNUer+Qla1JHqI32IADlwKZt8mOkBbAEBnyZKSqgK89BA==").unwrap()),
        ("zstd", base64.decode("KLUv/SQ0oQEAPCFkb2N0eXBlIGh0bWw+PHRpdGxlPkRlY29kZWQ8L3RpdGxlPjxib2R5Pm9rPC9ib2R5PhegEV8=").unwrap()),
        ("x-gzip, deflate", compressed(&gzip, false)),
    ];
    let sizes = responses.each_ref().map(|(_, bytes)| bytes.len());
    with_peer(move || {
        for (encoding, bytes) in responses {
            let (socket, head) = request(&listener);
            assert!(head.contains("\r\nAccept-Encoding: gzip, deflate, br, zstd\r\n"), "{head}");
            encoded_reply(socket, "text/html", encoding, &bytes);
        }
    }, || {
        let mut client = Client::open();
        let session = &client.initial();
        client.call(session, "Network.enable", json!({}));
        for (n, size) in sizes.into_iter().enumerate() {
            client.events.clear();
            let result = client.call(session, "Page.navigate", json!({"url":format!("{origin}/decode/{n}")}));
            assert!(result["loaderId"].is_string(), "{n}: {result}");
            let id = &result["loaderId"];
            let body = client.call(session, "Network.getResponseBody", json!({"requestId":id}));
            assert_eq!(body, json!({"base64Encoded":false, "body":HTML}));
            assert_eq!(client.eval(session, "document.title")["value"], "Decoded");
            let params = |method| &client.events.iter().find(|e| e["method"] == method && e["params"]["requestId"] == *id)
                .unwrap()["params"];
            assert_eq!(params("Network.dataReceived")["dataLength"], HTML.len());
            assert_eq!(params("Network.loadingFinished")["encodedDataLength"], size);
        }
        client.close();
    });
}

#[test]
fn decoding_fails_closed_without_replacing_the_current_page() {
    let listener = server();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    with_peer(move || {
        let bomb = compressed(&vec![b'x'; web_protocol::MAX_HTML + 1], true);
        assert!(bomb.len() < 8192);
        for (encoding, bytes) in [
            ("gzip", b"malformed".as_slice()),
            ("custom", b"<title>untrusted</title>"),
            ("deflate, custom", b""),
            ("gzip, br, deflate, gzip, x-gzip", b""),
            ("gzip", &bomb),
        ] {
            let (socket, _) = request(&listener);
            encoded_reply(socket, "text/html", encoding, bytes);
        }
    }, || {
        let mut client = Client::open();
        let session = &client.initial();
        client.call(session, "Network.enable", json!({}));
        client.eval(session, "var retained = 42");
        for n in 0..5 {
            client.events.clear();
            let result = client.call(session, "Page.navigate", json!({"url":format!("{origin}/bad/{n}")}));
            let error = if n < 4 { "net::ERR_CONTENT_DECODING_FAILED" } else { "net::ERR_FILE_TOO_BIG" };
            assert_eq!(result["errorText"], error, "{n}: {result}");
            assert!(client.events.iter().any(|e| e["method"] == "Network.loadingFailed" && e["params"]["errorText"] == error));
            assert!(!client.events.iter().any(|e| e["method"] == "Network.loadingFinished"));
            assert_eq!(client.eval(session, "retained")["value"], 42);
        }
        client.close();
    });
}

#[test]
fn compressed_resources_keep_parser_order_and_apply_the_style_sheet() {
    let listener = server();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    with_peer(move || {
        let (socket, _) = request(&listener);
        let html = b"<!doctype html><link rel=stylesheet href=page.css><body><script>var sequence=1</script>\
            <script src=page.js></script><script>sequence=sequence*10+3</script>";
        encoded_reply(socket, "text/html", "gzip", &compressed(html, true));
        let (socket, head) = request(&listener);
        assert!(head.starts_with("GET /page.css "));
        encoded_reply(socket, "text/css", "deflate", &compressed(b"body{background:lime}", false));
        let (socket, head) = request(&listener);
        assert!(head.starts_with("GET /page.js "));
        encoded_reply(socket, "text/javascript", "gzip", &compressed(b"sequence=sequence*10+2", true));
    }, || {
        let mut client = Client::open();
        let session = &client.initial();
        let result = client.call(session, "Page.navigate", json!({"url":origin}));
        assert!(result["loaderId"].is_string(), "{result}");
        assert_eq!(client.eval(session, "sequence")["value"], 123);
        super::check_pixels(&mut client, session, (800, 600), |_, _| [0, 255, 0, 255]);
        client.close();
    });
}

#[test]
fn stop_loading_preempts_document_and_parser_io_but_keeps_the_current_page() {
    let listener = server();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let mut client = Client::open();
    let session = client.initial();
    client.call(&session, "Network.enable", json!({}));
    assert_eq!(client.eval(&session, "let held=42; held")["value"], 42);
    for subresource in [false, true] {
        let nav = client.next;
        client.next += 2;
        client.events.clear();
        client.send(&serde_json::to_vec(&json!({
            "id":nav, "sessionId":session, "method":"Page.navigate", "params":{"url":url}
        })).unwrap());
        let (document, _) = request(&listener);
        let mut stalled = if subresource {
            reply(document, "200 OK\r\nContent-Type: text/html", "<script src='/slow'></script>");
            let (socket, headers) = request(&listener);
            assert!(headers.starts_with("GET /slow HTTP/1.1"));
            socket
        } else { document };
        client.send(&serde_json::to_vec(&json!({
            "id":nav+1, "sessionId":session, "method":"Page.stopLoading", "params":{}
        })).unwrap());
        let mut aborted = false;
        let mut stopped = false;
        while !aborted || !stopped {
            let message: serde_json::Value = serde_json::from_slice(&client.receive()).unwrap();
            assert_eq!(message["sessionId"], session, "{message}");
            if message["id"] == nav {
                assert_eq!(message["result"]["errorText"], "net::ERR_ABORTED", "{message}");
                assert!(message["result"]["loaderId"].is_null());
                aborted = true;
            } else if message["id"] == nav + 1 {
                assert_eq!(message["result"], json!({}));
                stopped = true;
            } else {
                assert!(message["method"].is_string(), "{message}");
                client.events.push(message);
            }
        }
        assert_eq!(stalled.read(&mut [0]).unwrap(), 0);
        assert_eq!(client.eval(&session, "held")["value"], 42);
        let kind = if subresource { "Script" } else { "Document" };
        let sent = client.events.iter().find(|e| e["method"] == "Network.requestWillBeSent" && e["params"]["type"] == kind)
            .expect("the blocked request should be visible");
        let mut failures = client.events.iter().filter(|event| event["method"] == "Network.loadingFailed");
        let failure = failures.next().expect("cancellation should publish a failure");
        assert_eq!(failure["params"]["requestId"], sent["params"]["requestId"]);
        assert_eq!(failure["params"]["type"], kind);
        assert_eq!(failure["params"]["canceled"], true);
        assert_eq!(failure["params"]["errorText"], "net::ERR_ABORTED");
        assert!(failures.next().is_none(), "duplicate cancellation for {kind}");
    }
    let next = client.call(&session, "Page.navigate", json!({"url":"data:text/html,<title>Next</title>"}));
    assert!(next["loaderId"].is_string(), "{next}");
    client.call(&session, "Page.stopLoading", json!({}));
    assert_eq!(client.eval(&session, "document.title")["value"], "Next");
    let diagnostics = client.browser.0.stderr.take().unwrap();
    client.close();
    assert_eq!(std::io::read_to_string(diagnostics).unwrap(), "");
}

#[test]
fn stop_loading_invalidates_paused_requests_and_next_navigation_can_continue() {
    let listener = server();
    let url = format!("http://{}/next", listener.local_addr().unwrap());
    let mut client = Client::open();
    let session = client.initial();
    client.call(&session, "Network.enable", json!({}));
    client.call(&session, "Fetch.enable", json!({}));
    let aborted = intercept(&mut client, &session, &url, "Page.stopLoading", json!({}));
    assert_eq!(aborted["errorText"], "net::ERR_ABORTED");
    let paused = client.events.iter().find(|event| event["method"] == "Fetch.requestPaused").unwrap();
    let id = paused["params"]["requestId"].clone();
    assert!(id.is_string());
    let stale = client.request(&session, "Fetch.continueRequest", json!({"requestId":id}));
    assert_eq!(stale["error"]["message"], "Invalid InterceptionId.", "{stale}");
    listener.set_nonblocking(true).unwrap();
    assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    listener.set_nonblocking(false).unwrap();
    with_peer(move || {
        let (socket, headers) = request(&listener);
        assert!(headers.starts_with("GET /next HTTP/1.1"));
        reply(socket, "200 OK\r\nContent-Type: text/html", "<title>Continued</title>");
    }, || {
        let loaded = intercept(&mut client, &session, &url, "Fetch.continueRequest", json!({}));
        assert!(loaded["loaderId"].is_string(), "{loaded}");
        assert_eq!(client.eval(&session, "document.title")["value"], "Continued");
        client.close();
    });
}

fn local_page(client: &mut Client, session: &str, listener: &TcpListener, body: &str) -> serde_json::Value {
    let url = format!("http://{}/app", listener.local_addr().unwrap());
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let (socket, line) = request(listener);
            assert!(line.starts_with("GET /app HTTP/1.1"));
            reply(socket, "200 OK\r\nContent-Type: text/html", body);
        });
        let result = client.call(session, "Page.navigate", json!({"url":url}));
        assert!(result["loaderId"].is_string(), "{result}");
        result
    })
}

fn wait_for_state(client: &mut Client, session: &str, expected: &str) {
    let until = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let state = client.eval(session, "state");
        if state["value"] == expected { break; }
        assert!(std::time::Instant::now() < until, "waiting for {expected:?}, got {state}");
        std::thread::yield_now();
    }
}

#[test]
fn process_info_matches_live_page_and_in_flight_network_children() {
    use std::collections::BTreeSet;

    enum Network { InFlight, Closed }

    fn cpu_seconds(pid: u32) -> f64 {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
        let fields: Vec<_> = stat.rsplit_once(')').unwrap().1.split_ascii_whitespace().collect();
        let user: u64 = fields[11].parse().unwrap();
        let system: u64 = fields[12].parse().unwrap();
        (user + system) as f64 / 100.0
    }

    let listener = server();
    let mut client = Client::open();
    let session = &client.initial();
    let pid = client.browser.0.id();
    let processes = |client: &mut Client, network: Network| {
        let os = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).unwrap();
        let mut expected: BTreeSet<_> = os.split_ascii_whitespace().map(|s| s.parse::<u32>().unwrap()).collect();
        assert_eq!(expected.len(), match network { Network::InFlight => 2, Network::Closed => 1 }, "{expected:?}");
        expected.insert(pid);
        let before: std::collections::BTreeMap<_, _> = expected.iter().map(|&id| (id, cpu_seconds(id))).collect();
        let snapshot = client.call("", "SystemInfo.getProcessInfo", json!({}));
        let mut renderer = None;
        let mut service = None;
        for entry in snapshot["processInfo"].as_array().unwrap() {
            let id = u32::try_from(entry["id"].as_u64().unwrap()).unwrap();
            assert!(expected.remove(&id), "{snapshot}");
            let seconds = entry["cpuTime"].as_f64().unwrap();
            assert!((before[&id]..=cpu_seconds(id)).contains(&seconds), "{entry}");
            match entry["type"].as_str().unwrap() {
                "browser" => assert_eq!(id, pid),
                "renderer" => assert!(renderer.replace(id).is_none()),
                "network.mojom.NetworkService" => assert!(service.replace(id).is_none()),
                _ => panic!("unexpected process {entry}"),
            }
        }
        assert!(expected.is_empty(), "missing {expected:?} in {snapshot}");
        assert_eq!(service.is_some(), matches!(network, Network::InFlight));
        (renderer.unwrap(), service)
    };
    let body = "<script>var state='pending',x=new XMLHttpRequest();x.open('GET','/held');\
        x.onload=function(){state=this.responseText};x.send()</script>";
    local_page(&mut client, session, &listener, body);
    let (socket, headers) = request(&listener);
    assert!(headers.starts_with("GET /held HTTP/1.1"));
    let (page, service) = processes(&mut client, Network::InFlight);
    let service = super::process_fd(service.unwrap());
    reply(socket, "200 OK\r\nContent-Type: text/plain", "done");
    wait_for_state(&mut client, session, "done");
    assert!(super::ready(&service, Duration::from_secs(3)));
    assert_eq!(processes(&mut client, Network::Closed), (page, None));
    client.close();
}

#[test]
fn delayed_xhr_keeps_inspection_live_and_captures_both_bodies() {
    let listener = server();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let mut client = Client::open();
    let session = client.initial();
    client.call(&session, "Network.enable", json!({}));
    let body = concat!("<!doctype html><body><div id=tea>Tea</div><script>",
        "var state='starting', xhr=new XMLHttpRequest(); xhr.open('GET', 'stock?item=tea');",
        "xhr.onload=function(){document.body.id='done';state=this.status+':'+this.responseText;",
        "queueMicrotask(()=>state+='!')}; xhr.send();state='pending'</script>");
    let nav = local_page(&mut client, &session, &listener, body);
    let (socket, start) = request(&listener);
    assert!(start.starts_with("GET /stock?item=tea HTTP/1.1\r\n"), "{start}");
    for header in ["Sec-Fetch-Mode: cors", "Sec-Fetch-Dest: empty", "Sec-Fetch-Site: same-origin", "Accept: */*"] {
        assert!(start.contains(&format!("\r\n{header}\r\n")), "{start}");
    }
    assert!(start.contains(&format!("\r\nReferer: {origin}/app\r\n")), "{start}");
    assert_eq!(client.eval(&session, "state")["value"], "pending");
    assert_eq!(client.eval(&session, "xhr.readyState")["value"], 1);
    let sent = client.events.iter().find(|event|
        event["method"] == "Network.requestWillBeSent" && event["params"]["type"] == "XHR").unwrap();
    let id = sent["params"]["requestId"].clone();
    assert_ne!(id, nav["loaderId"]);
    assert_eq!(sent["params"]["loaderId"], nav["loaderId"]);
    assert_eq!(sent["params"]["documentURL"], format!("{origin}/app"));
    assert_eq!(sent["params"]["request"]["url"], format!("{origin}/stock?item=tea"));
    reply(socket, "302 Found\r\nLocation: /answer", "");
    let (socket, redirected) = request(&listener);
    assert!(redirected.starts_with("GET /answer HTTP/1.1"));
    let text = "ready 🍵";
    reply(socket, "404 Not Found\r\nContent-Type: text/plain; charset=utf-8", text);
    wait_for_state(&mut client, &session, &format!("404:{text}!"));
    assert_eq!(client.eval(&session, "document.body.id")["value"], "done");
    let events: Vec<_> = client.events.iter().filter(|event| event["params"]["requestId"] == id).collect();
    let methods: Vec<_> = events.iter().map(|event| event["method"].as_str().unwrap()).collect();
    assert_eq!(methods, ["Network.requestWillBeSent", "Network.requestWillBeSent", "Network.responseReceived",
        "Network.dataReceived", "Network.loadingFinished"]);
    assert_eq!(events[1]["params"]["redirectResponse"]["status"], 302);
    assert_eq!(events[2]["params"]["response"]["status"], 404);
    assert_eq!(events[2]["params"]["type"], "XHR");
    for (request, content) in [(&nav["loaderId"], body), (&id, text)] {
        let got = client.call(&session, "Network.getResponseBody", json!({"requestId":request}));
        assert_eq!(got, json!({"body":content, "base64Encoded":false}));
    }
    client.close();
}

#[test]
fn xhr_after_evaluation_denies_cross_origin_and_opaque_pages_before_dialing() {
    let listener = server();
    let foreign = server();
    let forbidden = format!("http://{}/other", foreign.local_addr().unwrap());
    let mut client = Client::open();
    let session = client.initial();
    let send = |client: &mut Client, path: &str| {
        let source = format!("var state='waiting', x=new XMLHttpRequest();x.open('GET','{path}');\
            x.onload=function(){{state='leaked'}};x.onerror=function(){{state='blocked:'+x.status}};x.send()");
        client.eval(&session, &source);
    };
    send(&mut client, &forbidden);
    wait_for_state(&mut client, &session, "blocked:0");
    local_page(&mut client, &session, &listener, "<body>Current");
    send(&mut client, &forbidden);
    wait_for_state(&mut client, &session, "blocked:0");
    send(&mut client, "/hop");
    let (socket, start) = request(&listener);
    assert!(start.starts_with("GET /hop HTTP/1.1"));
    reply(socket, &format!("302 Found\r\nLocation: {forbidden}"), "");
    wait_for_state(&mut client, &session, "blocked:0");
    foreign.set_nonblocking(true).unwrap();
    assert_eq!(foreign.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    client.close();
}

#[test]
fn concurrent_pauses_match_network_ids_and_only_resume_the_selected_xhr() {
    let listener = server();
    let mut client = Client::open();
    let tab = &client.initial();
    client.call(tab, "Network.enable", json!({}));
    client.call(tab, "Fetch.enable", json!({"patterns":[
        {"resourceType":"XHR", "urlPattern":"*/held/*", "requestStage":"Request"},
        {"resourceType":"Image", "urlPattern":"*/app"}
    ]}));
    let navigation = local_page(&mut client, tab, &listener, "<script>var state=''</script>");
    client.eval(tab, "var a=new XMLHttpRequest(), b=new XMLHttpRequest(), c=new XMLHttpRequest();\
        a.open('GET','/held/first'); b.open('GET','/held/second'); c.open('GET','/held/third');\
        a.onload=function(){state+=a.responseText};b.onerror=function(){state+='blocked;'};\
        c.onabort=function(){state+='aborted;'};a.send();b.send();c.send()");
    while client.events.iter().filter(|event| event["method"] == "Fetch.requestPaused").count() < 3 {
        let message: serde_json::Value = serde_json::from_slice(&client.receive()).unwrap();
        assert!(message["method"].is_string(), "{message}");
        client.events.push(message);
    }
    let paused = |path: &str| {
        let url = format!("http://{}/held/{path}", listener.local_addr().unwrap());
        let sent = client.events.iter().find(|e| e["method"] == "Network.requestWillBeSent"
            && e["params"]["request"]["url"] == url).unwrap();
        let event = client.events.iter().find(|e| e["method"] == "Fetch.requestPaused"
            && e["params"]["request"]["url"] == url).unwrap();
        let params = &event["params"];
        assert_eq!(event["sessionId"], *tab);
        assert_eq!(params["frameId"], navigation["frameId"]);
        assert_eq!(params["resourceType"], "XHR");
        assert_eq!(params["networkId"], sent["params"]["requestId"]);
        assert_ne!(params["networkId"], navigation["loaderId"]);
        assert_eq!(params["request"]["initialPriority"], sent["params"]["request"]["initialPriority"]);
        params["requestId"].as_str().unwrap().to_owned()
    };
    let (first, second, third) = (paused("first"), paused("second"), paused("third"));
    assert!(first != second && third != first && third != second);
    client.call(tab, "Fetch.failRequest", json!({"requestId":second, "errorReason":"BlockedByClient"}));
    wait_for_state(&mut client, tab, "blocked;");
    client.eval(tab, "c.abort()");
    wait_for_state(&mut client, tab, "blocked;aborted;");
    for id in [second, third] {
        let stale = client.request(tab, "Fetch.continueRequest", json!({"requestId":id}));
        assert_eq!(stale["error"]["message"], "Invalid InterceptionId.", "{stale}");
    }
    listener.set_nonblocking(true).unwrap();
    assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    listener.set_nonblocking(false).unwrap();
    client.call(tab, "Fetch.continueRequest", json!({"requestId":first}));
    let (socket, line) = request(&listener);
    assert!(line.starts_with("GET /held/first HTTP/1.1"), "{line}");
    reply(socket, "200 OK\r\nContent-Type: text/plain", "continued");
    wait_for_state(&mut client, tab, "blocked;aborted;continued");
    client.close();
}

#[test]
fn replacement_reaps_an_outstanding_xhr_without_delivery_to_the_next_page() {
    let listener = server();
    let mut client = Client::open();
    let session = client.initial();
    client.call(&session, "Network.enable", json!({}));
    local_page(&mut client, &session, &listener,
        "<body><script>var state='old', x=new XMLHttpRequest();x.open('GET','/stall');\
        x.onload=x.onerror=function(){state='leaked'};x.send()</script>");
    let (mut stalled, _) = request(&listener);
    assert_eq!(client.eval(&session, "state")["value"], "old");
    let sent = client.events.iter().find(|e| e["method"] == "Network.requestWillBeSent" && e["params"]["type"] == "XHR").unwrap();
    let id = sent["params"]["requestId"].clone();
    let next = client.call(&session, "Page.navigate", json!({"url":"data:text/html,<script>var state='new'</script>"}));
    assert!(next["loaderId"].is_string(), "{next}");
    assert_eq!(stalled.read(&mut [0]).unwrap(), 0);
    assert_eq!(client.eval(&session, "state")["value"], "new");
    let event = client.events.iter().find(|e| e["method"] == "Network.loadingFailed" && e["params"]["requestId"] == id).unwrap();
    assert_eq!(event["params"]["canceled"], true);
    assert_eq!(event["params"]["errorText"], "net::ERR_ABORTED");
    client.close();
}

#[test]
fn xhr_abort_and_reopen_deliver_only_the_fresh_response() {
    let listener = server();
    let mut client = Client::open();
    let session = client.initial();
    client.call(&session, "Network.enable", json!({}));
    local_page(&mut client, &session, &listener,
        "<body><script>var state='', x=new XMLHttpRequest();x.open('GET','/first');\
        x.onabort=function(){state+='abort;'};x.onerror=function(){state+='error;'};\
        x.onload=function(){state+=x.responseText};x.send()</script>");
    let (mut stalled, first) = request(&listener);
    assert!(first.starts_with("GET /first HTTP/1.1"));
    assert_eq!(client.eval(&session, "state")["value"], "");
    let sent = client.events.iter().find(|e| e["method"] == "Network.requestWillBeSent" && e["params"]["type"] == "XHR").unwrap();
    let id = sent["params"]["requestId"].clone();
    let reopened = client.eval(&session, "x.abort();x.open('GET','/again');x.send();state");
    assert_eq!(reopened["value"], "abort;");
    assert_eq!(client.eval(&session, "x.readyState")["value"], 1);
    assert_eq!(stalled.read(&mut [0]).unwrap(), 0);
    let mut failures = client.events.iter().filter(|e| e["method"] == "Network.loadingFailed" && e["params"]["requestId"] == id);
    let failure = failures.next().unwrap();
    assert_eq!(failure["params"]["canceled"], true);
    assert_eq!(failure["params"]["errorText"], "net::ERR_ABORTED");
    assert!(failures.next().is_none());
    let body = client.request(&session, "Network.getResponseBody", json!({"requestId":id}));
    assert_eq!(body["error"]["code"], -32000, "{body}");
    let (socket, second) = request(&listener);
    assert!(second.starts_with("GET /again HTTP/1.1"));
    assert_eq!(client.eval(&session, "state")["value"], "abort;");
    encoded_reply(socket, "text/plain", "gzip", &compressed("fresh 🍵".as_bytes(), true));
    wait_for_state(&mut client, &session, "abort;fresh 🍵");
    client.eval(&session, "x.open('GET','/stall');x.send()");
    let (mut stalled, last) = request(&listener);
    assert!(last.starts_with("GET /stall HTTP/1.1"));
    client.close();
    assert_eq!(stalled.read(&mut [0]).unwrap(), 0);
}

#[test]
fn xhr_reopening_a_partial_transfer_discards_headers_and_body() {
    let listener = server();
    let mut client = Client::open();
    let tab = &client.initial();
    client.call(tab, "Network.enable", json!({}));
    local_page(&mut client, tab, &listener,
        "<script>var state='start', x=new XMLHttpRequest();x.open('GET','/same');\
        x.onabort=x.onerror=function(){state+='error;'};\
        x.onload=function(){state+=x.responseText};x.send()</script>");
    let (mut stalled, first) = request(&listener);
    assert!(first.starts_with("GET /same HTTP/1.1"));
    rustix::net::sockopt::set_socket_send_buffer_size(&stalled, 8192).unwrap();
    stalled.set_write_timeout(Some(Duration::from_secs(3))).unwrap();
    write!(stalled, "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 1048577\r\n\
        Cache-Control: max-age=300\r\nSet-Cookie: leaked=one; Path=/\r\n\r\n").unwrap();
    stalled.write_all(&vec![b'a'; 1 << 20]).unwrap();
    assert_eq!(client.call(tab, "Network.getCookies", json!({}))["cookies"], json!([]));
    assert_eq!(client.eval(tab, "x.open('GET','/same');x.send();state")["value"], "start");
    match stalled.read(&mut [0]) {
        Ok(0) => {}
        Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {}
        other => panic!("partial request did not close: {other:?}"),
    }
    let (socket, second) = request(&listener);
    assert!(second.starts_with("GET /same HTTP/1.1"));
    assert!(!second.to_ascii_lowercase().contains("cookie:"), "{second}");
    reply(socket, "200 OK\r\nContent-Type: text/plain", "fresh");
    wait_for_state(&mut client, tab, "startfresh");
    let jar = client.call(tab, "Network.getCookies", json!({}));
    assert_eq!(jar["cookies"], json!([]));
    assert!(!client.events.iter().any(|e| e["method"] == "Network.requestServedFromCache"));
    client.close();
}

#[test]
fn overlapping_xhr_completes_by_serial_and_cancels_only_aborted_transfers() {
    use std::collections::BTreeMap;

    let listener = server();
    let mut client = Client::open();
    let session = &client.initial();
    client.call(session, "Network.enable", json!({}));
    let body = concat!("<script>var state='', requests=[];",
        "function send(name){var x=new XMLHttpRequest();requests.push(x);x.open('GET','/'+name);",
        "x.onabort=function(){state+='abort'+name+';'};",
        "x.onload=function(){state+=name+':'+this.responseText+';';",
        "if(name==='b'){requests[0].abort();send('f')}};x.send()}",
        "send('a');send('b');send('c');send('d');send('e')</script>");
    local_page(&mut client, session, &listener, body);
    let mut sockets = BTreeMap::new();
    let accept_next = |sockets: &mut BTreeMap<String, TcpStream>| {
        let (socket, headers) = request(&listener);
        let path = headers.split_ascii_whitespace().nth(1).unwrap();
        assert!(sockets.insert(path.into(), socket).is_none(), "{headers}");
    };
    for _ in 0..4 { accept_next(&mut sockets); }
    assert_eq!(sockets.keys().map(String::as_str).collect::<Vec<_>>(), ["/a", "/b", "/c", "/d"]);
    assert_eq!(client.eval(session, "state")["value"], "");
    assert_eq!(client.events.iter().filter(|event|
        event["method"] == "Network.requestWillBeSent" && event["params"]["type"] == "XHR"
    ).count(), 4);
    let text = "200 OK\r\nContent-Type: text/plain";
    reply(sockets.remove("/b").unwrap(), text, "two");
    wait_for_state(&mut client, session, "b:two;aborta;");
    assert_eq!(sockets.remove("/a").unwrap().read(&mut [0]).unwrap(), 0);
    for _ in 0..2 { accept_next(&mut sockets); }
    let mut state = "b:two;aborta;".to_owned();
    for (name, body) in [("f", "six"), ("c", "three"), ("e", "five")] {
        reply(sockets.remove(&format!("/{name}")).unwrap(), text, body);
        state.push_str(&format!("{name}:{body};"));
        wait_for_state(&mut client, session, &state);
    }
    let sent: BTreeMap<_, _> = client.events.iter().filter(|event|
        event["method"] == "Network.requestWillBeSent" && event["params"]["type"] == "XHR"
    ).map(|event| {
        let path = event["params"]["request"]["url"].as_str().unwrap().rsplit('/').next().unwrap();
        (path.to_owned(), event["params"]["requestId"].clone())
    }).collect();
    assert_eq!(sent.len(), 6);
    for (name, expected) in [("b", "two"), ("f", "six"), ("e", "five"), ("c", "three")] {
        let result = client.call(session, "Network.getResponseBody", json!({"requestId":sent[name]}));
        assert_eq!(result["body"], expected);
    }
    assert!(client.events.iter().any(|event|
        event["method"] == "Network.loadingFailed" && event["params"]["requestId"] == sent["a"]
            && event["params"]["canceled"] == true
    ));
    let aborted = json!({"requestId":sent["a"]});
    let no_data = client.request(session, "Network.getResponseBody", aborted.clone());
    assert_eq!(no_data["error"], json!({"code":-32000,"message":"No data found for resource with given identifier"}));
    assert_eq!(client.call(session, "Network.streamResourceContent", aborted.clone()), json!({"bufferedData":""}));
    client.eval(session, "send('g')");
    accept_next(&mut sockets);
    client.call(session, "Page.navigate", json!({"url":"about:blank#fresh"}));
    for path in ["/d", "/g"] { assert_eq!(sockets.remove(path).unwrap().read(&mut [0]).unwrap(), 0); }
    let expired = client.request(session, "Network.getResponseBody", aborted.clone());
    assert_eq!(expired["error"]["message"], "No resource with given identifier found");
    assert_eq!(client.request(session, "Network.streamResourceContent", aborted)["error"]["code"], -32602);
    let old = client.request(session, "Network.getResponseBody", json!({"requestId":sent["f"]}));
    assert_eq!(old["error"]["message"], "No resource with given identifier found");
    assert_eq!(client.eval(session, "typeof requests")["value"], "undefined");
    client.close();
}

#[test]
fn parser_insertions_do_not_replay_blocking_stylesheets() {
    let listener = server();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let markup = concat!(
        "<!doctype html><table id=t><td><link rel=stylesheet href=a.css>",
        "<script>var held=document.getElementById('t'),first=held===document.body.firstElementChild</script>",
        "</td></tr><div id=badge><span>x</span></div><td>cell<link rel=stylesheet href=b.css>",
        "<script src=check.js></script><link rel=stylesheet href=final.css></table>",
    );
    with_peer(move || {
        for (path, mime, body) in [
            ("page", "text/html", markup),
            ("a.css", "text/css", "body{color:green}"),
            ("b.css", "text/css", "body{color:red}"),
            ("check.js", "text/javascript", "var badge=document.getElementById('badge'),moved=held.previousSibling===badge"),
            ("final.css", "text/css", "body{color:blue}"),
        ] {
            let (socket, fields) = request(&listener);
            assert!(fields.starts_with(&format!("GET /{path} ")), "{fields}");
            reply(socket, &format!("200 OK\r\nCache-Control: no-store\r\nContent-Type: {mime}"), body);
        }
    }, || {
        let mut client = Client::open();
        let tab = &client.initial();
        client.call(tab, "Network.enable", json!({}));
        let nav = client.call(tab, "Page.navigate", json!({"url":format!("{origin}/page")}));
        assert!(nav["loaderId"].is_string(), "{nav}");
        let proof = "first && moved && document.body.firstElementChild===badge && \
            badge.textContent==='x' && held===document.getElementById('t')";
        assert_eq!(client.eval(tab, proof)["value"], true);
        let requests = client.events.iter().filter(|event| event["method"] == "Network.requestWillBeSent")
            .map(|event| {
                let params = &event["params"];
                assert_eq!(params["loaderId"], nav["loaderId"]);
                params["request"]["url"].as_str().unwrap().strip_prefix(&origin).unwrap()
            }).collect::<Vec<_>>();
        assert_eq!(requests, ["/page", "/a.css", "/b.css", "/check.js", "/final.css"]);
        client.close();
    });
}

#[test]
fn parser_requests_retain_bodies_on_their_own_loader_across_redirects() {
    let listener = server();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let html = "<!doctype html><link rel=stylesheet href=theme.css><body><script src=app.js></script>";
    let css = "body{color:green}";
    let script = "var drink='tea'";
    with_peer(move || {
        let (socket, _) = request(&listener);
        reply(socket, "200 OK\r\nContent-Type: text/html\r\nSet-Cookie: state=hidden; HttpOnly", html);
        for (name, mime, body) in [
            ("theme.css", "text/css", css), ("app.js", "text/javascript", script),
        ] {
            let (socket, fields) = request(&listener);
            assert!(fields.starts_with(&format!("GET /app/{name} ")), "{fields}");
            assert!(fields.contains("\r\nCookie: state=hidden\r\n"), "{fields}");
            if name == "app.js" {
                reply(socket, "302 Found\r\nLocation: /app/main.js", "");
                let (next, fields) = request(&listener);
                assert!(fields.starts_with("GET /app/main.js "), "{fields}");
                reply(next, &format!("200 OK\r\nContent-Type: {mime}"), body);
            } else {
                reply(socket, &format!("200 OK\r\nContent-Type: {mime}"), body);
            }
        }
    }, || {
        let mut client = Client::open();
        let tab = &client.initial();
        client.call(tab, "Network.enable", json!({}));
        let document = format!("{origin}/app/page");
        let nav = client.call(tab, "Page.navigate", json!({"url":format!("{document}#menu")}));
        assert_eq!(client.eval(tab, "drink")["value"], "tea");
        let loader = &nav["loaderId"];
        assert!(loader.is_string(), "{nav}");
        let sent = client.events.iter().find(|e| e["method"] == "Network.requestWillBeSent"
            && e["params"]["requestId"] == *loader).expect("document request");
        assert_eq!(sent["params"]["request"]["url"], document);
        assert_eq!(sent["params"]["request"]["urlFragment"], "#menu");
        let mut ids = vec![loader.clone()];
        for (kind, name, priority, body) in [
            ("Stylesheet", "theme.css", "VeryHigh", css), ("Script", "app.js", "High", script),
        ] {
            let sent: Vec<_> = client.events.iter().filter(|e| e["method"] == "Network.requestWillBeSent"
                && e["params"]["type"] == kind).map(|e| &e["params"]).collect();
            assert_eq!(sent.len(), if kind == "Script" { 2 } else { 1 }, "{kind}: {sent:?}");
            let id = &sent[0]["requestId"];
            assert!(id.is_string() && !ids.contains(id), "{sent:?}");
            assert_eq!(sent[0]["request"]["url"], format!("{origin}/app/{name}"));
            for event in &sent {
                assert_eq!(event["loaderId"], *loader);
                assert_eq!(event["requestId"], *id);
                assert_eq!(event["frameId"], nav["frameId"]);
                assert_eq!(event["documentURL"], document);
                assert_eq!(event["request"]["initialPriority"], priority);
                assert_eq!(event["request"]["headers"]["Referer"], document);
                assert!(!event.to_string().contains("state=hidden"), "{event}");
                assert_eq!(event["initiator"]["type"], "parser");
                assert_eq!(event["initiator"]["url"], document);
            }
            if kind == "Script" {
                assert_eq!(sent[1]["redirectResponse"]["status"], 302);
                assert_eq!(sent[1]["request"]["url"], format!("{origin}/app/main.js"));
            }
            let events: Vec<_> = client.events.iter().filter(|e| e["params"]["requestId"] == *id).skip(sent.len()).collect();
            let methods: Vec<_> = events.iter().map(|e| e["method"].as_str().unwrap()).collect();
            assert_eq!(methods, ["Network.responseReceived", "Network.dataReceived", "Network.loadingFinished"]);
            assert_eq!(events[0]["params"]["type"], kind);
            assert_eq!(events[0]["params"]["loaderId"], *loader);
            ids.push(id.clone());
            let got = client.call(tab, "Network.getResponseBody", json!({"requestId":ids.last().unwrap()}));
            assert_eq!(got, json!({"body":body,"base64Encoded":false}));
        }
        assert_eq!(client.call(tab, "Network.getResponseBody", json!({"requestId":loader}))["body"], html);
        client.call(tab, "Page.navigate", json!({"url":"about:blank"}));
        for id in ids {
            let result = client.request(tab, "Network.getResponseBody", json!({"requestId":id}));
            assert_eq!(result["error"]["code"], -32000, "{id}: {result}");
        }
        client.close();
    });
}
