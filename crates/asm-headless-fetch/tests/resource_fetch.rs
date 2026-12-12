use std::cell::RefCell;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use asm_headless_fetch::{ConnectionCounter, CorsRequest, CorsResourceError, ResourceCookieAccess, fetch_cors_resource};
use asm_headless_fetch::test_support::{Closing, HTTPS_URL, HttpsOrigin, OriginScript, RelayMode, fixture_tls, spawn_relay};
use cookies::{CookieJar, ResourceCookieContext, ResourceSameSite};
use http::{HeaderMap, HeaderValue, Method};
use net_policy::cors::{CorsError, CredentialsMode};
use runtime::Deadline;

struct Probe(Child);

impl Drop for Probe {
    fn drop(&mut self) {
        if let Err(error) = self.0.wait() { eprintln!("could not reap the CORS origin fixture: {error}"); }
    }
}

#[test]
fn cors_resource_uses_the_frozen_preflight_sequence() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/devtools-endpoint/document_cors_frozen.py");
    let mut peer = Probe(Command::new("python3").arg("-B").arg(script).arg("--candidate").arg(root)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("the CORS origin starts"));
    let mut input = peer.0.stdin.take().unwrap();
    let mut replies = BufReader::new(peer.0.stdout.take().unwrap()).lines();
    let relay = replies.next().expect("the origin reports its relay address").unwrap().parse().unwrap();
    let counter = Arc::new(ConnectionCounter::default());
    let tls = fixture_tls();
    let mut headers = HeaderMap::new();
    for (path, method, header, credentials) in [
        ("simple-omit", Method::GET, None, CredentialsMode::Omit),
        ("simple-include", Method::GET, None, CredentialsMode::Include),
        ("allow", Method::PATCH, Some(("x-allowed", "fixture")), CredentialsMode::SameOrigin),
        ("deny", Method::PATCH, Some(("x-allowed", "fixture")), CredentialsMode::SameOrigin),
        ("authorization", Method::PATCH, Some(("authorization", "Bearer fixture")), CredentialsMode::SameOrigin),
    ] {
        headers.clear();
        if let Some((name, value)) = header { headers.insert(name, HeaderValue::from_static(value)); }
        let url = format!("http://frame.test/cors/{path}");
        let request = CorsRequest { document_url: "http://forms.test/", url: &url, method, headers: &headers,
            body: Vec::new(), credentials, cookies: None };
        let result = smol::block_on(fetch_cors_resource(relay, Arc::clone(&counter), &tls, request, Deadline::after(Duration::from_secs(5)).unwrap()));
        match path {
            "simple-include" => assert!(matches!(result, Err(CorsResourceError::Access(CorsError::WildcardOrigin))), "{result:?}"),
            "deny" => assert!(matches!(result, Err(CorsResourceError::Preflight(CorsError::HeaderDisallowed(ref name))) if name == "x-allowed"), "{result:?}"),
            _ => assert_eq!(result.unwrap().body, b"fixture"),
        }
        assert_eq!(counter.active(), 0);
    }
    writeln!(input, "done").unwrap();
    assert!(peer.0.wait().unwrap().success(), "the relay must see the frozen browser's request sequence");
}

#[test]
fn cors_resource_uses_the_negotiated_http2_connection() {
    let mut origin = HttpsOrigin::new(OriginScript::H2Respond { body: b"resource".to_vec(), closing: Closing::CloseNotify });
    origin.alpn = vec![b"h2".to_vec()];
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let headers = HeaderMap::new();
    let request = CorsRequest { document_url: HTTPS_URL, url: HTTPS_URL, method: Method::GET, headers: &headers,
        body: Vec::new(), credentials: CredentialsMode::SameOrigin, cookies: None };
    let result = smol::block_on(fetch_cors_resource(relay.address(), Arc::clone(relay.counter()), &fixture_tls(), request,
        Deadline::after(Duration::from_secs(5)).unwrap())).unwrap();
    assert_eq!(result.body, b"resource");
    assert_eq!(relay.counter().active(), 0);
    relay.stop_and_join();
}

#[test]
fn resource_credentials_gate_cookie_reads_and_writes() {
    let headers = HeaderMap::new();
    for mode in [CredentialsMode::Omit, CredentialsMode::SameOrigin, CredentialsMode::Include] {
        let jar = RefCell::new(CookieJar::in_memory());
        let url = "http://forms.test/resource";
        let context = ResourceCookieContext { same_site: ResourceSameSite::SameSite, partition: None, partitioned_only: false };
        jar.borrow_mut().set_from_resource(url, "ambient=one; Path=/; HttpOnly", &context).unwrap();
        let mut relay = spawn_relay(RelayMode::Capture {
            response: b"HTTP/1.1 200 Complete\r\nContent-Length: 2\r\nSet-Cookie: written=two; Path=/\r\nConnection: close\r\n\r\nok".to_vec(),
        });
        let request = CorsRequest { document_url: "http://forms.test/", url, method: Method::GET, headers: &headers,
            body: Vec::new(), credentials: mode, cookies: Some(ResourceCookieAccess { jar: &jar, context: context.clone() }) };
        let result = smol::block_on(fetch_cors_resource(relay.address(), Arc::clone(relay.counter()), &fixture_tls(), request,
            Deadline::after(Duration::from_secs(5)).unwrap())).unwrap();
        assert_eq!(result.body, b"ok");
        let bytes = relay.observations().request_bytes.lock().unwrap();
        let wire = std::str::from_utf8(&bytes).unwrap();
        assert_eq!(wire.contains("\r\nCookie: ambient=one\r\n"), mode != CredentialsMode::Omit);
        assert_eq!(jar.borrow_mut().resource_header(url, &context).contains("written=two"), mode != CredentialsMode::Omit);
        drop(bytes);
        relay.stop_and_join();
    }
}

#[test]
fn cancelling_a_resource_during_preflight_closes_the_socket_without_the_actual_request() {
    let (request_seen, seen) = smol::channel::bounded(1);
    let (observed, _observation) = smol::channel::bounded(1);
    let mut relay = spawn_relay(RelayMode::Https(HttpsOrigin::new(OriginScript::StallResponse { request_seen, observed })));
    let mut headers = HeaderMap::new();
    headers.insert("x-needs-preflight", HeaderValue::from_static("fixture"));
    let request = CorsRequest { document_url: "https://initiator.test/", url: HTTPS_URL, method: Method::PATCH, headers: &headers,
        body: Vec::new(), credentials: CredentialsMode::Omit, cookies: None };
    let (cancel, deadline) = Deadline::controlled();
    let tls = fixture_tls();
    let fetch = fetch_cors_resource(relay.address(), Arc::clone(relay.counter()), &tls, request, deadline);
    let interrupt = async {
        let observed = smol::future::or(async { seen.recv().await.is_ok() }, async {
            smol::Timer::after(Duration::from_secs(5)).await;
            false
        }).await;
        assert!(observed, "the resource sends its preflight before cancellation");
        cancel.fire(Duration::ZERO).unwrap();
    };
    let (result, ()) = smol::block_on(smol::future::zip(fetch, interrupt));
    assert!(matches!(result, Err(CorsResourceError::Network(asm_headless_fetch::FetchError::Cancelled))));
    assert_eq!(relay.counter().active(), 0);
    assert!(relay.observations().request.lock().unwrap().starts_with("OPTIONS /witness "));
    relay.stop_and_join();
}

#[test]
fn a_resource_caller_cannot_replace_the_browser_origin() {
    let mut relay = spawn_relay(RelayMode::RejectConnect);
    let mut headers = HeaderMap::new();
    headers.insert("origin", HeaderValue::from_static("http://frame.test"));
    let request = CorsRequest { document_url: "http://forms.test/", url: "http://frame.test/cross", method: Method::GET, headers: &headers,
        body: Vec::new(), credentials: CredentialsMode::Include, cookies: None };
    let result = smol::block_on(fetch_cors_resource(relay.address(), Arc::clone(relay.counter()), &fixture_tls(), request,
        Deadline::after(Duration::from_secs(5)).unwrap()));
    assert!(matches!(result, Err(CorsResourceError::InvalidRequest)));
    relay.stop_and_join();
    assert!(!relay.observations().handshake.load(std::sync::atomic::Ordering::Relaxed));
}

#[test]
fn cors_rejects_a_response_before_waiting_for_its_body() {
    let mut relay = spawn_relay(RelayMode::Replay {
        response: b"HTTP/1.1 200 OK\r\nContent-Length: 200\r\nConnection: close\r\n\r\n".to_vec(),
        hold_open: true,
    });
    let headers = HeaderMap::new();
    let request = CorsRequest { document_url: "http://forms.test/", url: "http://frame.test/resource", method: Method::GET,
        headers: &headers, body: Vec::new(), credentials: CredentialsMode::Omit, cookies: None };
    let outcome = smol::block_on(fetch_cors_resource(relay.address(), Arc::clone(relay.counter()), &fixture_tls(), request,
        Deadline::after(Duration::from_secs(2)).unwrap()));
    assert!(matches!(outcome, Err(CorsResourceError::Access(CorsError::MissingOrigin))), "{outcome:?}");
    assert_eq!(relay.counter().active(), 0);
    relay.stop_and_join();
}

#[test]
fn cors_rejects_an_http2_response_with_an_unfinished_stream() {
    let (request_seen, _seen) = smol::channel::bounded(1);
    let (observed, _closed) = smol::channel::bounded(1);
    let (_release, release) = std::sync::mpsc::sync_channel(1);
    let mut origin = HttpsOrigin::new(OriginScript::H2Stall { body: b"partial".to_vec(), request_seen, release, observed });
    origin.alpn = vec![b"h2".to_vec()];
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let headers = HeaderMap::new();
    let request = CorsRequest { document_url: "https://initiator.test/", url: HTTPS_URL, method: Method::GET,
        headers: &headers, body: Vec::new(), credentials: CredentialsMode::Omit, cookies: None };
    let outcome = smol::block_on(fetch_cors_resource(relay.address(), Arc::clone(relay.counter()), &fixture_tls(), request,
        Deadline::after(Duration::from_secs(2)).unwrap()));
    assert!(matches!(outcome, Err(CorsResourceError::Access(CorsError::MissingOrigin))), "{outcome:?}");
    assert_eq!(relay.counter().active(), 0);
    relay.stop_and_join();
}
