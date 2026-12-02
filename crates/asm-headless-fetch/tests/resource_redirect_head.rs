use std::io::{BufRead, BufReader, Write};
use std::net::SocketAddr;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use asm_headless_fetch::{CorsRequest, CorsResourceError, DocumentResourceError, DocumentResourceRequest, NavigationService, FetchError, ResourceMode, ResourceRedirectMode, ResourceResponse, fetch_cors_resource};
use asm_headless_fetch::test_support::{Closing, HttpsOrigin, OriginScript, RelayMode, fixture_tls, spawn_relay};
use asm_headless_fetch::network_role::NetworkRole;
use net_policy::cors::CredentialsMode;
use runtime::Deadline;

struct Probe(Child);

impl Drop for Probe {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(Some(_))) { return; }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn exercise(process: bool, mode: ResourceRedirectMode, held: bool, h2: bool, location: &str, hsts: bool) {
    let final_response = b"HTTP/1.1 200 OK\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: 5\r\nConnection: close\r\n\r\nfinal".to_vec();
    let redirect = if hsts {
        let response = b"HTTP/1.1 302 Found\r\nLocation: http://verified.https.test/final\r\nAccess-Control-Allow-Origin: *\r\nStrict-Transport-Security: max-age=600\r\nContent-Length: 100\r\nConnection: close\r\n\r\nold".to_vec();
        RelayMode::Https(HttpsOrigin::new(OriginScript::Respond { response, closing: Closing::CloseNotify }))
    } else if h2 {
        let mut block = Vec::new();
        for (name, value) in [(b":status".as_slice(), b"302".as_slice()), (b"location", b"http://forms.test/final"),
            (b"access-control-allow-origin", b"*"), (b"content-length", b"100")] {
            block.extend([0, name.len() as u8]);
            block.extend_from_slice(name);
            block.push(value.len() as u8);
            block.extend_from_slice(value);
        }
        let mut wire = vec![0, 0, block.len() as u8, 1, 4, 0, 0, 0, 1];
        wire.extend(block);
        if !held { wire.extend([0, 0, 3, 0, 1, 0, 0, 0, 1, b'o', b'l', b'd']); }
        let mut origin = HttpsOrigin::new(OriginScript::H2WireResponse(wire));
        origin.alpn = vec![b"h2".to_vec()];
        RelayMode::Https(origin)
    } else {
        let location = match location {
            "valid" | "cors-denied" => "Location: /final\r\n", "missing" => "", "empty" => "Location: \r\n",
            "malformed" => "Location: http://[::1\r\n", "duplicate" => "Location: /first\r\nLocation: /second\r\n",
            _ => unreachable!(),
        };
        let length = if !held && location.trim().is_empty() || !held && location == "Location: \r\n" { 3 } else { 100 };
        let response = format!("HTTP/1.1 302 Found\r\n{location}Set-Cookie: redirected=seen; Path=/\r\nReferrer-Policy: no-referrer\r\nContent-Length: {length}\r\nConnection: close\r\n\r\nold").into_bytes();
        RelayMode::Replay { response, hold_open: held }
    };
    let final_origin = if hsts {
        RelayMode::Https(HttpsOrigin::new(OriginScript::Respond { response: final_response, closing: Closing::CloseNotify }))
    } else { RelayMode::Capture { response: final_response } };
    let mut relay = spawn_relay(RelayMode::Concurrent(vec![RelayMode::Complete(b"document".to_vec()), redirect, final_origin]));
    let endpoint = SocketAddr::from(([127, 0, 0, 1], 0));
    let service = if process {
        let mut command = Command::new(env!("CARGO_BIN_EXE_network-role-witness"));
        command.args(["--network-role", &relay.address().to_string()]);
        NavigationService::start_with_network_role(endpoint, NetworkRole::spawn(command).unwrap()).unwrap()
    } else { NavigationService::start(endpoint, relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap() };
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/devtools-endpoint/initial_navigation.py");
    let address = format!("http://{}", service.endpoint().local_addr());
    let child = Command::new("python3").arg("-B").arg(script).args([&address, "http://forms.test/document", "attach"])
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut probe = Probe(child);
    let mut frame = String::new();
    BufReader::new(probe.0.stdout.take().unwrap()).read_line(&mut frame).unwrap();
    let frame = frame.trim();
    let until = Instant::now() + Duration::from_secs(5);
    let navigation = loop {
        if let Some(navigation) = service.take_completion(frame) { break navigation; }
        assert!(Instant::now() < until, "document did not finish");
        std::thread::yield_now();
    };
    assert!(navigation.outcome.is_ok());
    let request = DocumentResourceRequest { frame_id: frame.into(), loader_id: navigation.loader_id,
        url: if h2 || hsts { "https://verified.https.test/redirect" } else if location == "cors-denied" { "http://frame.test/redirect" } else { "http://forms.test/redirect" }.into(),
        method: http::Method::GET, headers: http::HeaderMap::new(), body: Vec::new(), credentials: CredentialsMode::SameOrigin,
        mode: ResourceMode::Cors, redirect: mode };
    let result = smol::block_on(service.fetch_document_resource(request, Deadline::after(Duration::from_secs(2)).unwrap()));
    if location == "cors-denied" {
        assert!(matches!(&result, Err(DocumentResourceError::Fetch(CorsResourceError::Access(net_policy::cors::CorsError::MissingOrigin)))), "redirect skipped CORS: {result:?}");
    } else if location == "malformed" {
        assert!(matches!(&result, Err(DocumentResourceError::Fetch(CorsResourceError::Network(FetchError::Redirect(_))))), "{process} {location}: {result:?}");
    } else if location == "duplicate" {
        assert!(matches!(&result, Err(DocumentResourceError::Fetch(CorsResourceError::Network(_)))), "{process} {location}: {result:?}");
    } else if matches!(location, "missing" | "empty") && !matches!(mode, ResourceRedirectMode::Manual) {
        assert!(matches!(result, Ok(ResourceResponse::Readable(response)) if response.status == 302 && response.body == b"old"), "missing Location did not preserve the response");
    } else {
        match mode {
            ResourceRedirectMode::Follow => assert!(matches!(result, Ok(ResourceResponse::Readable(response)) if response.body == b"final"), "follow did not reach the final resource"),
            ResourceRedirectMode::Manual => assert!(matches!(result, Ok(ResourceResponse::OpaqueRedirect)), "manual did not return an opaque redirect"),
            ResourceRedirectMode::Error => assert!(matches!(result, Err(DocumentResourceError::Fetch(CorsResourceError::RedirectDisallowed))), "error mode did not reject the redirect"),
        }
    }
    if h2 && held {
        let until = Instant::now() + Duration::from_secs(2);
        while relay.observations().h2.reset.lock().unwrap().is_none() && Instant::now() < until { std::thread::yield_now(); }
        assert!(relay.observations().h2.reset.lock().unwrap().is_some(), "the abandoned H2 stream was not reset");
    }
    if !h2 && !hsts && location == "valid" && matches!(mode, ResourceRedirectMode::Follow) {
        let bytes = relay.observations().request_bytes.lock().unwrap();
        let wire = std::str::from_utf8(&bytes).unwrap();
        assert!(wire.contains("Cookie: redirected=seen"), "{wire}");
        assert!(!wire.contains("Referer:"), "{wire}");
    }
    writeln!(probe.0.stdin.take().unwrap(), "close").unwrap();
    assert!(probe.0.wait().unwrap().success());
    drop(service);
    relay.stop_and_join();
}

#[test]
fn unfinished_redirect_bodies_do_not_block_document_resource_decisions() {
    for process in [false, true] {
        for held in [true, false] {
            for h2 in [false, true] {
                for mode in [ResourceRedirectMode::Follow, ResourceRedirectMode::Manual, ResourceRedirectMode::Error] {
                    exercise(process, mode, held, h2, "valid", false);
                }
            }
        }
    }
}

#[test]
fn missing_empty_and_invalid_locations_follow_native_modes() {
    for process in [false, true] {
        for location in ["missing", "empty", "malformed", "duplicate"] {
            for mode in [ResourceRedirectMode::Follow, ResourceRedirectMode::Manual, ResourceRedirectMode::Error] {
                let held = matches!(mode, ResourceRedirectMode::Manual) || matches!(location, "malformed" | "duplicate");
                exercise(process, mode, held, false, location, false);
            }
        }
    }
}

#[test]
fn standalone_single_hop_fetch_keeps_a_redirect_body() {
    let mut relay = spawn_relay(RelayMode::Capture {
        response: b"HTTP/1.1 302 Found\r\nLocation: /next\r\nContent-Length: 3\r\nConnection: close\r\n\r\nold".to_vec(),
    });
    let headers = http::HeaderMap::new();
    let request = CorsRequest { document_url: "http://forms.test/", url: "http://forms.test/redirect", method: http::Method::GET,
        headers: &headers, body: Vec::new(), credentials: CredentialsMode::SameOrigin, cookies: None };
    let result = smol::block_on(fetch_cors_resource(relay.address(), Arc::clone(relay.counter()), &fixture_tls(), request,
        Deadline::after(Duration::from_secs(2)).unwrap())).unwrap();
    assert_eq!((result.status, result.body), (302, b"old".to_vec()));
    relay.stop_and_join();
}

#[test]
fn redirect_resets_only_its_h2_stream_and_reuses_the_live_connection() {
    for process in [false, true] {
        let (head_sent, head) = smol::channel::bounded(1);
        let mut origin = HttpsOrigin::new(OriginScript::H2ParallelRedirect { head_sent });
        origin.alpn = vec![b"h2".to_vec()];
        let mut relay = spawn_relay(RelayMode::Concurrent(vec![RelayMode::Complete(b"document".to_vec()), RelayMode::Https(origin)]));
        let endpoint = SocketAddr::from(([127, 0, 0, 1], 0));
        let service = if process {
            let mut command = Command::new(env!("CARGO_BIN_EXE_network-role-witness"));
            command.args(["--network-role", &relay.address().to_string()]);
            NavigationService::start_with_network_role(endpoint, NetworkRole::spawn(command).unwrap()).unwrap()
        } else { NavigationService::start(endpoint, relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap() };
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/devtools-endpoint/initial_navigation.py");
        let address = format!("http://{}", service.endpoint().local_addr());
        let child = Command::new("python3").arg("-B").arg(script).args([&address, "http://forms.test/document", "attach"])
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut probe = Probe(child);
        let mut frame = String::new();
        BufReader::new(probe.0.stdout.take().unwrap()).read_line(&mut frame).unwrap();
        let frame = frame.trim();
        let until = Instant::now() + Duration::from_secs(5);
        let navigation = loop {
            if let Some(navigation) = service.take_completion(frame) { break navigation; }
            assert!(Instant::now() < until, "document did not finish");
            std::thread::yield_now();
        };
        assert!(navigation.outcome.is_ok());
        let request = |path: &str| DocumentResourceRequest { frame_id: frame.into(), loader_id: navigation.loader_id.clone(),
            url: format!("https://verified.https.test/{path}"), method: http::Method::GET, headers: http::HeaderMap::new(),
            body: Vec::new(), credentials: CredentialsMode::Omit, mode: ResourceMode::Cors, redirect: ResourceRedirectMode::Follow };
        let first = service.fetch_document_resource(request("held"), Deadline::after(Duration::from_secs(10)).unwrap());
        let redirected = async {
            head.recv().await.expect("the unrelated stream started");
            service.fetch_document_resource(request("redirect"), Deadline::after(Duration::from_secs(10)).unwrap()).await
        };
        let (first, redirected) = smol::block_on(smol::future::zip(first, redirected));
        assert!(matches!(first, Ok(ResourceResponse::Readable(response)) if response.body == b"beforeafter"));
        assert!(matches!(redirected, Ok(ResourceResponse::Readable(response)) if response.body == b"final"));
        let streams = relay.observations().h2.request_streams.lock().unwrap().clone();
        assert_eq!(streams, [1, 3, 5], "all requests must use one H2 connection");
        assert_eq!(*relay.observations().h2.reset.lock().unwrap(), Some((3, 8)));
        writeln!(probe.0.stdin.take().unwrap(), "close").unwrap();
        assert!(probe.0.wait().unwrap().success());
        drop(service);
        relay.stop_and_join();
    }
}

#[test]
fn redirect_head_applies_hsts_before_following() {
    for process in [false, true] { exercise(process, ResourceRedirectMode::Follow, false, false, "valid", true); }
}

#[test]
fn redirect_head_checks_cors_before_following() {
    for process in [false, true] { exercise(process, ResourceRedirectMode::Follow, true, false, "cors-denied", false); }
}
