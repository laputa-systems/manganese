use std::sync::atomic::Ordering;

use asm_headless_fetch::{FetchError, HttpsDialError, HttpsFetch, CancellableHttpsRequest, Cdp, FormSource, HttpsPost, HttpsStreamedRequest, NetLog, https_fetch_through, https_navigate_through_traced, https_post_through_traced, https_request_cancellable, https_streamed_request_through_traced};
use asm_headless_fetch::test_support::{Closing, HttpsOrigin, OriginScript, Phase, Presented, Relay, RelayMode, cancel_h2, cancel_https, fixture_tls, https_fetch, spawn_relay, Versions};
use h2::decode_headers;
use http1::client::SendError;
use rustls::error::AlertDescription;
use tls_client::{NetError, NextProto};

const SOCKS_DOMAIN_ADDRESS: u8 = 3;
const ERR_CERT_COMMON_NAME_INVALID: i32 = -200;
const ERR_CERT_DATE_INVALID: i32 = -201;
const ERR_CERT_AUTHORITY_INVALID: i32 = -202;
const ERR_CONTENT_LENGTH_MISMATCH: i64 = -354;
const CHROME_CIPHER_SUITES: [u16; 15] =
    [0x1301, 0x1302, 0x1303, 0xc02b, 0xc02f, 0xc02c, 0xc030, 0xcca9, 0xcca8, 0xc013, 0xc014, 0x009c, 0x009d, 0x002f, 0x0035];

fn response(body: &[u8]) -> Vec<u8> {
    let mut response = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).into_bytes();
    response.extend_from_slice(body);
    response
}

fn serving(body: &[u8], closing: Closing) -> HttpsOrigin {
    HttpsOrigin::new(OriginScript::Respond { response: response(body), closing })
}

fn fetch_from(origin: HttpsOrigin) -> (HttpsFetch, Relay) {
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let fetched = https_fetch(&relay, &fixture_tls());
    relay.stop_and_join();
    (fetched, relay)
}

fn dial_net_error(fetched: &HttpsFetch) -> i32 {
    match &fetched.outcome {
        Err(FetchError::Http1(SendError::Connect(error))) => error.net_error().expect("a connect failure has a net error"),
        other => panic!("the fetch must fail while connecting, got {other:?}"),
    }
}

fn u16_at(data: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([data[at], data[at + 1]])
}

fn hello_cipher_suites(record: &[u8]) -> Vec<u16> {
    let body = &record[9..];
    let mut at = 34;
    at += 1 + usize::from(body[at]);
    let size = usize::from(u16_at(body, at));
    body[at + 2..at + 2 + size].chunks(2).map(|pair| u16_at(pair, 0)).collect()
}

#[test]
fn verified_https_fetch_returns_the_body_through_the_relay() {
    let body = b"delivered-over-verified-tls".to_vec();
    let (fetched, relay) = fetch_from(serving(&body, Closing::CloseNotify));
    assert_eq!(fetched.outcome.expect("the verified fetch completes"), body);
    assert_eq!(fetched.negotiated, Some(Some(NextProto::Http11)), "ALPN selected HTTP/1.1");
    let details = relay.observations();
    assert_eq!(*details.connect_target.lock().expect("target lock"), "verified.https.test:443");
    assert_eq!(*details.connect_address_type.lock().expect("address type lock"), Some(SOCKS_DOMAIN_ADDRESS));
    assert_eq!(details.tls.server_name.lock().expect("server name lock").as_deref(), Some("verified.https.test"));
    assert_eq!(details.tls.alpn.lock().expect("alpn lock").as_deref(), Some(&b"http/1.1"[..]));
    let request = details.request.lock().expect("request lock").clone();
    assert!(request.starts_with("GET /witness HTTP/1.1\r\nHost: verified.https.test\r\n"), "{request}");
    let hello = details.tls.client_hello.lock().expect("hello lock").clone();
    assert_eq!(&hello[..3], &[0x16, 0x03, 0x01], "the initial ClientHello record carries TLS 1.0's version");
    let suites = hello_cipher_suites(&hello);
    assert_eq!(suites[0] & 0x0f0f, 0x0a0a, "a GREASE suite leads");
    assert_eq!(suites[1..], CHROME_CIPHER_SUITES);
}

#[test]
fn cancellable_requests_return_received_status_headers_and_body_on_both_protocols() {
    for h2 in [false, true] {
        let mut origin = if h2 {
            HttpsOrigin::new(OriginScript::H2Respond { body: b"received".to_vec(), closing: Closing::CloseNotify })
        } else {
            HttpsOrigin::new(OriginScript::Respond {
                response: b"HTTP/1.1 201 Created\r\nContent-Length: 8\r\nX-Result: first\r\nX-Result: second\r\n\r\nreceived".to_vec(),
                closing: Closing::CloseNotify,
            })
        };
        if h2 { origin.alpn = vec![b"h2".to_vec()]; }
        let mut relay = spawn_relay(RelayMode::Https(origin));
        let (_trigger, deadline) = runtime::Deadline::controlled();
        let response = smol::block_on(https_request_cancellable(
            relay.address(), relay.counter().clone(), CancellableHttpsRequest::Transaction(asm_headless_fetch::test_support::HTTPS_URL),
            &fixture_tls(), deadline, &NetLog::disabled(), &Cdp::disabled(),
        ));
        relay.stop_and_join();
        let response = response.outcome.expect("the verified response completes");
        assert_eq!(response.status, if h2 { 200 } else { 201 });
        assert_eq!(response.body, b"received");
        if h2 {
            assert!(response.headers.iter().any(|(name, value)| name == b"content-type" && value == b"text/plain"));
        } else {
            let values: Vec<_> = response.headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case(b"x-result"))
                .map(|(_, value)| value.as_slice()).collect();
            assert_eq!(values, [b"first".as_slice(), b"second".as_slice()]);
        }
        assert_eq!(relay.counter().active(), 0);
    }
}

#[test]
fn cancellable_form_uses_the_existing_buffered_upload_path() {
    let mut relay = spawn_relay(RelayMode::Https(serving(b"posted", Closing::CloseNotify)));
    let (_trigger, deadline) = runtime::Deadline::controlled();
    let response = smol::block_on(https_request_cancellable(
        relay.address(), relay.counter().clone(),
        CancellableHttpsRequest::Form(HttpsPost {
            url: asm_headless_fetch::test_support::HTTPS_URL, source: FormSource::Opaque,
            content_type: "application/x-www-form-urlencoded", body: b"note=sent",
        }),
        &fixture_tls(), deadline, &NetLog::disabled(), &Cdp::disabled(),
    ));
    relay.stop_and_join();
    let response = response.outcome.expect("the form completes");
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"posted");
    let request = relay.observations().request.lock().expect("request lock").clone();
    assert!(request.starts_with("POST /witness HTTP/1.1\r\n"));
    assert!(request.ends_with("\r\n\r\nnote=sent"));
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn caller_deadline_cancels_the_normal_response_path_and_closes_the_tunnel() {
    for h2 in [false, true] {
        let (sent, seen) = smol::channel::bounded(1);
        let (observed, closed) = smol::channel::bounded(1);
        let (release, released) = std::sync::mpsc::sync_channel(1);
        let script = if h2 {
            OriginScript::H2Stall { body: b"partial".to_vec(), request_seen: sent, release: released, observed }
        } else {
            OriginScript::StallBody { partial: b"HTTP/1.1 200 OK\r\nContent-Length: 64\r\n\r\npartial".to_vec(), request_seen: sent, release: released, observed }
        };
        let mut origin = HttpsOrigin::new(script);
        if h2 { origin.alpn = vec![b"h2".to_vec()]; }
        let mut relay = spawn_relay(RelayMode::Https(origin));
        let (trigger, deadline) = runtime::Deadline::controlled();
        std::thread::scope(|scope| {
            let arm = scope.spawn(move || {
                let received = smol::block_on(smol::future::or(async { seen.recv().await.is_ok() }, async {
                    smol::Timer::after(std::time::Duration::from_secs(5)).await;
                    false
                }));
                trigger.fire(std::time::Duration::ZERO).expect("the request still owns the deadline");
                let _ = release.try_send(());
                received
            });
            let cdp = Cdp::enabled();
            let result = smol::block_on(https_request_cancellable(
                relay.address(), relay.counter().clone(), CancellableHttpsRequest::Navigation(asm_headless_fetch::test_support::HTTPS_URL),
                &fixture_tls(), deadline, &NetLog::disabled(), &cdp,
            ));
            assert!(arm.join().expect("the deadline trigger finished"), "the origin received the request and sent a partial response");
            let observed = smol::block_on(smol::future::or(async { closed.recv().await.is_ok() }, async {
                smol::Timer::after(std::time::Duration::from_secs(5)).await;
                false
            }));
            relay.stop_and_join();
            assert!(observed, "the origin observed the closed tunnel");
            assert!(matches!(result.outcome, Err(FetchError::Cancelled)));
            let events = cdp.render();
            assert_eq!(events.iter().filter(|event| event.contains("Network.loadingFailed")).count(), 1);
            assert!(events.last().expect("a terminal event").contains("\"canceled\":true"));
            assert!(!events.iter().any(|event| event.contains("Network.loadingFinished")));
            assert!(relay.observations().peer_closed.load(Ordering::SeqCst), "h2={h2}, timed_out={}, active={}",
                relay.observations().timed_out.load(Ordering::SeqCst), relay.counter().active());
            assert_eq!(relay.counter().active(), 0);
        });
    }
}

#[test]
fn fired_and_closed_deadlines_finish_before_opening_a_tunnel() {
    for fire in [false, true] {
        let mut relay = spawn_relay(RelayMode::Https(serving(b"unused", Closing::CloseNotify)));
        let (trigger, deadline) = runtime::Deadline::controlled();
        if fire { trigger.fire(std::time::Duration::ZERO).expect("the deadline is live"); } else { drop(trigger); }
        let cdp = Cdp::enabled();
        let result = smol::block_on(https_request_cancellable(
            relay.address(), relay.counter().clone(), CancellableHttpsRequest::Transaction(asm_headless_fetch::test_support::HTTPS_URL),
            &fixture_tls(), deadline, &NetLog::disabled(), &cdp,
        ));
        relay.stop_and_join();
        assert!(if fire { matches!(result.outcome, Err(FetchError::Cancelled)) } else { matches!(result.outcome, Err(FetchError::CancellationSourceClosed)) });
        assert_eq!(result.negotiated, None);
        let events = cdp.render();
        assert_eq!(events.len(), 2);
        assert!(events[1].contains(if fire { "\"canceled\":true" } else { "\"canceled\":false" }));
        assert_eq!(relay.counter().active(), 0);
    }
}

#[test]
fn caller_deadline_interrupts_a_stalled_streamed_upload() {
    struct StalledUpload(Option<std::sync::mpsc::SyncSender<()>>);
    impl futures_io::AsyncRead for StalledUpload {
        fn poll_read(mut self: std::pin::Pin<&mut Self>, _: &mut std::task::Context<'_>, _: &mut [u8]) -> std::task::Poll<std::io::Result<usize>> {
            if let Some(signal) = self.0.take() {
                signal.send(()).expect("the deadline trigger is waiting");
            }
            std::task::Poll::Pending
        }
    }
    let (signal, polled) = std::sync::mpsc::sync_channel(1);
    let mut reader = StalledUpload(Some(signal));
    let mut origin = HttpsOrigin::new(OriginScript::H2ReadUpload(b"unused".to_vec()));
    origin.alpn = vec![b"h2".to_vec()];
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let (trigger, deadline) = runtime::Deadline::controlled();
    std::thread::scope(|scope| {
        let arm = scope.spawn(move || {
            let was_polled = polled.recv_timeout(std::time::Duration::from_secs(5)).is_ok();
            trigger.fire(std::time::Duration::ZERO).expect("the request still owns the deadline");
            was_polled
        });
        let cdp = Cdp::enabled();
        let head = http::Request::builder().method("POST").uri(asm_headless_fetch::test_support::HTTPS_URL)
            .body(()).expect("a valid streamed request");
        let result = smol::block_on(https_request_cancellable(
            relay.address(), relay.counter().clone(), CancellableHttpsRequest::Streamed(HttpsStreamedRequest { head, body: &mut reader }),
            &fixture_tls(), deadline, &NetLog::disabled(), &cdp,
        ));
        assert!(arm.join().expect("the deadline trigger finished"), "the upload reader was polled");
        relay.stop_and_join();
        assert!(matches!(result.outcome, Err(FetchError::Cancelled)));
        let events = cdp.render();
        assert_eq!(events.iter().filter(|event| event.contains("Network.loadingFailed")).count(), 1);
        assert!(events.last().expect("a terminal event").contains("\"canceled\":true"));
        assert_eq!(relay.counter().active(), 0);
    });
}

#[test]
fn caller_deadline_interrupts_the_verified_tls_handshake() {
    let (sent, seen) = smol::channel::bounded(1);
    let (observed, closed) = smol::channel::bounded(1);
    let mut relay = spawn_relay(RelayMode::Https(HttpsOrigin::new(OriginScript::StallHandshake {
        hello_seen: sent, observed,
    })));
    let (trigger, deadline) = runtime::Deadline::controlled();
    let log = NetLog::enabled();
    std::thread::scope(|scope| {
        let arm = scope.spawn(move || {
            let hello = smol::block_on(smol::future::or(async { seen.recv().await.is_ok() }, async {
                smol::Timer::after(std::time::Duration::from_secs(5)).await;
                false
            }));
            trigger.fire(std::time::Duration::ZERO).expect("the request still owns the deadline");
            hello
        });
        let cdp = Cdp::enabled();
        let result = smol::block_on(https_request_cancellable(
            relay.address(), relay.counter().clone(), CancellableHttpsRequest::Navigation(asm_headless_fetch::test_support::HTTPS_URL),
            &fixture_tls(), deadline, &log, &cdp,
        ));
        assert!(arm.join().expect("the deadline trigger finished"), "the origin saw the TLS ClientHello");
        let observed = smol::block_on(smol::future::or(async { closed.recv().await.is_ok() }, async {
            smol::Timer::after(std::time::Duration::from_secs(5)).await;
            false
        }));
        relay.stop_and_join();
        assert!(observed && relay.observations().peer_closed.load(Ordering::SeqCst));
        assert!(matches!(result.outcome, Err(FetchError::Cancelled)));
        assert_eq!(relay.counter().active(), 0);
        let events = cdp.render();
        assert_eq!(events.iter().filter(|event| event.contains("Network.loadingFailed")).count(), 1);
        assert!(events.last().expect("a terminal event").contains("\"canceled\":true"));
        let lines = log.render();
        assert!(lines.iter().any(|line| line == "SSL_CONNECT_JOB_CONNECT|PHASE_END|SSL_CONNECT_JOB|1|net_error=-3"));
        assert!(lines.iter().any(|line| line == "CONNECT_JOB|PHASE_END|SSL_CONNECT_JOB|1|"));
        assert!(!lines.iter().any(|line| line.starts_with("SSL_CONNECT|PHASE_END|")));
    });
}

#[test]
fn dropping_during_tls_handshake_ends_the_connect_job() {
    let (sent, seen) = smol::channel::bounded(1);
    let (observed, closed) = smol::channel::bounded(1);
    let mut relay = spawn_relay(RelayMode::Https(HttpsOrigin::new(OriginScript::StallHandshake { hello_seen: sent, observed })));
    let (_trigger, deadline) = runtime::Deadline::controlled();
    let log = NetLog::enabled();
    let cdp = Cdp::enabled();
    let tls = fixture_tls();
    let reached = smol::block_on(smol::future::or(
        async {
            let _ = https_request_cancellable(relay.address(), relay.counter().clone(),
                CancellableHttpsRequest::Navigation(asm_headless_fetch::test_support::HTTPS_URL), &tls, deadline, &log, &cdp).await;
            false
        },
        async { smol::future::or(async { seen.recv().await.is_ok() }, async {
            smol::Timer::after(std::time::Duration::from_secs(5)).await;
            false
        }).await },
    ));
    let observed = smol::block_on(smol::future::or(async { closed.recv().await.is_ok() }, async {
        smol::Timer::after(std::time::Duration::from_secs(5)).await;
        false
    }));
    relay.stop_and_join();
    assert!(reached && observed);
    assert_eq!(relay.counter().active(), 0);
    let lines = log.render();
    assert!(lines.iter().any(|line| line == "SSL_CONNECT_JOB_CONNECT|PHASE_END|SSL_CONNECT_JOB|1|net_error=-3"));
    assert!(lines.iter().any(|line| line == "CONNECT_JOB|PHASE_END|SSL_CONNECT_JOB|1|"));
    assert!(!lines.iter().any(|line| line.starts_with("SSL_CONNECT|PHASE_END|")));
}

#[test]
fn dropping_during_socks_handshake_ends_the_nested_connect_jobs() {
    let (sent, seen) = smol::channel::bounded(1);
    let (observed, closed) = smol::channel::bounded(1);
    let mut relay = spawn_relay(RelayMode::StallHandshake { greeting_seen: sent, observed });
    let (_trigger, deadline) = runtime::Deadline::controlled();
    let log = NetLog::enabled();
    let tls = fixture_tls();
    let cdp = Cdp::enabled();
    let reached = smol::block_on(smol::future::or(
        async {
            let _ = https_request_cancellable(relay.address(), relay.counter().clone(),
                CancellableHttpsRequest::Navigation(asm_headless_fetch::test_support::HTTPS_URL), &tls, deadline, &log, &cdp).await;
            false
        },
        async { smol::future::or(async { seen.recv().await.is_ok() }, async {
            smol::Timer::after(std::time::Duration::from_secs(5)).await;
            false
        }).await },
    ));
    let observed = smol::block_on(smol::future::or(async { closed.recv().await.is_ok() }, async {
        smol::Timer::after(std::time::Duration::from_secs(5)).await;
        false
    }));
    relay.stop_and_join();
    assert!(reached && observed);
    let lines = log.render();
    let expected = [
        "TCP_CONNECT_JOB_CONNECT|PHASE_END|SSL_CONNECT_JOB|1|",
        "SOCKS_CONNECT_JOB_CONNECT|PHASE_END|SSL_CONNECT_JOB|1|net_error=-3",
        "SSL_CONNECT_JOB_CONNECT|PHASE_END|SSL_CONNECT_JOB|1|net_error=-3",
        "CONNECT_JOB|PHASE_END|SSL_CONNECT_JOB|1|",
    ];
    let positions: Vec<_> = expected.iter().map(|line| lines.iter().position(|actual| actual == line).expect("connect job ended")).collect();
    assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn dropping_the_async_request_cancels_its_cdp_lifecycle_and_tunnel() {
    let (sent, seen) = smol::channel::bounded(1);
    let (observed, closed) = smol::channel::bounded(1);
    let mut relay = spawn_relay(RelayMode::Https(HttpsOrigin::new(OriginScript::StallResponse {
        request_seen: sent, observed,
    })));
    let (_trigger, deadline) = runtime::Deadline::controlled();
    let cdp = Cdp::enabled();
    let tls = fixture_tls();
    let log = NetLog::disabled();
    let reached = smol::block_on(smol::future::or(
        async {
            let _ = https_request_cancellable(
                relay.address(), relay.counter().clone(), CancellableHttpsRequest::Transaction(asm_headless_fetch::test_support::HTTPS_URL),
                &tls, deadline, &log, &cdp,
            ).await;
            false
        },
        async {
            smol::future::or(async { seen.recv().await.is_ok() }, async {
                smol::Timer::after(std::time::Duration::from_secs(5)).await;
                false
            }).await
        },
    ));
    let observed = smol::block_on(smol::future::or(async { closed.recv().await.is_ok() }, async {
        smol::Timer::after(std::time::Duration::from_secs(5)).await;
        false
    }));
    relay.stop_and_join();
    assert!(reached, "the request reached the origin before the future was dropped");
    assert!(observed && relay.observations().peer_closed.load(Ordering::SeqCst));
    assert_eq!(relay.counter().active(), 0);
    let events = cdp.render();
    assert_eq!(events.iter().filter(|event| event.contains("Network.loadingFailed")).count(), 1);
    assert!(events.last().expect("a terminal event").contains("\"canceled\":true"));
}

#[test]
fn verified_https_fetch_completes_over_tls12() {
    let body = b"tls12".to_vec();
    let mut origin = serving(&body, Closing::CloseNotify);
    origin.versions = Versions::Tls12Only;
    let (fetched, _) = fetch_from(origin);
    assert_eq!(fetched.outcome.expect("the TLS 1.2 fetch completes"), body);
}

#[test]
fn certificate_failures_map_to_chromium_net_errors() {
    for (presented, url, expected) in [
        (Presented::Expired, "https://verified.https.test/witness", ERR_CERT_DATE_INVALID),
        (Presented::Untrusted, "https://verified.https.test/witness", ERR_CERT_AUTHORITY_INVALID),
        (Presented::Verified, "https://wrong.https.test/witness", ERR_CERT_COMMON_NAME_INVALID),
    ] {
        let mut origin = serving(b"never-served", Closing::CloseNotify);
        origin.presented = presented;
        let mut relay = spawn_relay(RelayMode::Https(origin));
        let fetched = https_fetch_through(relay.address(), relay.counter().clone(), url, &fixture_tls());
        relay.stop_and_join();
        assert_eq!(dial_net_error(&fetched), expected, "{presented:?} for {url}");
        assert!(matches!(fetched.outcome, Err(FetchError::Http1(SendError::Connect(HttpsDialError::Tls(tls_client::TlsFailure::Certificate(_)))))));
        let details = relay.observations();
        assert!(!details.request_seen.load(Ordering::SeqCst), "no request crosses an unverified connection");
        assert_eq!(*details.tls.client_alert.lock().expect("alert lock"), Some(AlertDescription::CertificateUnknown), "the client rejects with certificate_unknown");
        assert_eq!(relay.counter().active(), 0, "the rejected connection is closed");
    }
}

#[test]
fn trust_comes_only_from_the_embedded_store_and_configured_entries() {
    let mut relay = spawn_relay(RelayMode::Https(serving(b"never-served", Closing::CloseNotify)));
    let untrusting = tls_client::BrowserTls::new(tls_client::CertificatePolicy::new(Vec::new()));
    let fetched = https_fetch(&relay, &untrusting);
    relay.stop_and_join();
    assert_eq!(dial_net_error(&fetched), ERR_CERT_AUTHORITY_INVALID, "the fixture root is trusted only when configured");
}

#[test]
fn an_ip_literal_host_is_sent_no_server_name() {
    let mut relay = spawn_relay(RelayMode::Https(serving(b"never-served", Closing::CloseNotify)));
    let fetched = https_fetch_through(relay.address(), relay.counter().clone(), "https://127.0.0.1/witness", &fixture_tls());
    relay.stop_and_join();
    assert_eq!(dial_net_error(&fetched), ERR_CERT_COMMON_NAME_INVALID, "the certificate names no IP address");
    let details = relay.observations();
    assert_eq!(*details.connect_target.lock().expect("target lock"), "127.0.0.1:443");
    assert_eq!(*details.connect_address_type.lock().expect("address type lock"), Some(SOCKS_DOMAIN_ADDRESS));
    assert_eq!(*details.tls.server_name.lock().expect("server name lock"), None, "no server_name for an IP literal");
}

fn tls12_server_hello_then_handshake_failure() -> Vec<u8> {
    let mut hello = vec![0x03, 0x03];
    hello.extend_from_slice(&[0x11; 32]);
    hello.extend_from_slice(&[0x00, 0xc0, 0x2f, 0x00, 0x00, 0x05, 0xff, 0x01, 0x00, 0x01, 0x00]);
    let mut message = vec![0x02, 0x00, 0x00, hello.len() as u8];
    message.extend_from_slice(&hello);
    let mut answer = vec![0x16, 0x03, 0x03, 0x00, message.len() as u8];
    answer.extend_from_slice(&message);
    answer.extend_from_slice(&[0x15, 0x03, 0x03, 0x00, 0x02, 0x02, 0x28]);
    answer
}

#[test]
fn handshake_failures_map_to_chromium_net_errors() {
    for (answer, expected) in [
        (tls12_server_hello_then_handshake_failure(), NetError::SslProtocolError),
        (vec![0x15, 0x03, 0x03, 0x00, 0x02, 0x02, 0x28], NetError::SslVersionOrCipherMismatch),
        (vec![0x15, 0x03, 0x03, 0x00, 0x02, 0x02, 0x46], NetError::SslVersionOrCipherMismatch),
        (vec![0x15, 0x03, 0x03, 0x00, 0x02, 0x02, 0x32], NetError::SslProtocolError),
        (b"HTTP/1.1 400 Bad Request\r\n\r\n".to_vec(), NetError::SslProtocolError),
        (Vec::new(), NetError::ConnectionClosed),
    ] {
        let (fetched, relay) = fetch_from(HttpsOrigin::new(OriginScript::Answer(answer.clone())));
        assert_eq!(dial_net_error(&fetched), expected.code(), "answer {answer:02x?}");
        assert!(relay.observations().peer_closed.load(Ordering::SeqCst), "the client closed the failed connection");
        assert_eq!(relay.counter().active(), 0);
    }
}

#[test]
fn an_origin_that_selects_h2_is_served_by_the_http2_client() {
    let body = b"h2-origin".to_vec();
    let mut origin = HttpsOrigin::new(OriginScript::H2Respond { body: body.clone(), closing: Closing::CloseNotify });
    origin.alpn = vec![b"h2".to_vec()];
    let (fetched, relay) = fetch_from(origin);
    assert_eq!(fetched.negotiated, Some(Some(NextProto::Http2)));
    assert_eq!(fetched.outcome.expect("the h2 fetch completes"), body);
    assert_eq!(relay.observations().tls.alpn.lock().expect("alpn lock").as_deref(), Some(&b"h2"[..]));
    let h2 = &relay.observations().h2;
    assert_eq!(&h2.preface.lock().expect("preface lock")[..], b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n");
    assert_eq!(*h2.settings.lock().expect("settings lock"), vec![(1, 65_536), (2, 0), (4, 6_291_456), (6, 262_144)]);
    assert_eq!(relay.counter().active(), 0, "the completed session closed its tunnel");
}

#[test]
fn a_verified_h2_post_sends_the_frozen_browser_upload() {
    let body = include_bytes!("../data/wire/browser-h2-post.body");
    let mut origin = HttpsOrigin::new(OriginScript::H2ReadUpload(b"posted".to_vec()));
    origin.alpn = vec![b"h2".to_vec()];
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let log = NetLog::enabled();
    let cdp = Cdp::enabled();
    let fetched = https_post_through_traced(
        relay.address(),
        relay.counter().clone(),
        HttpsPost { url: asm_headless_fetch::test_support::HTTPS_URL, source: FormSource::Opaque, content_type: "application/x-www-form-urlencoded", body },
        &fixture_tls(),
        &log,
        &cdp,
    );
    relay.stop_and_join();

    assert_eq!(fetched.negotiated, Some(Some(NextProto::Http2)));
    assert_eq!(fetched.outcome.expect("the origin reads the complete upload"), b"posted");
    let details = &relay.observations().h2;
    assert_eq!(*details.request_bodies.lock().expect("request bodies lock"), [body.to_vec()]);
    let headers = details.headers.lock().expect("header lock");
    let headers = headers.as_ref().expect("the verified client sent H2 HEADERS");
    let hex = include_str!("../data/wire/browser-h2-post.headers").trim();
    let frame: Vec<u8> = (0..hex.len()).step_by(2)
        .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).expect("a captured wire octet"))
        .collect();
    let oracle = decode_headers(&frame[9..], frame[4]).expect("the oracle POST headers decode");
    assert_eq!(headers.flags & 1, 0, "the upload is open after HEADERS");
    let decoded = decode_headers(&headers.payload, headers.flags).expect("the upload's headers decode");
    assert_eq!(decoded, oracle, "the form request fields in wire order");
    assert_eq!(headers.flags, frame[4], "the form HEADERS flags");
    assert_eq!(headers.payload, frame[9..], "the encoded form header block");
    for (name, value) in [
        (":method", "POST"),
        (":path", "/witness"),
        ("content-type", "application/x-www-form-urlencoded"),
        ("content-length", &body.len().to_string()),
    ] {
        assert!(decoded.iter().any(|(key, actual)| key == name && actual == value), "missing {name}: {value}");
    }
    assert!(log.render().iter().any(|line| line.starts_with("HTTP2_SESSION_SEND_HEADERS|") && line.contains("fin=false")));
    assert!(cdp.render()[0].contains(r#""method":"POST""#));
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn a_verified_http1_post_sends_the_same_fixed_length_body() {
    let body = include_bytes!("../data/wire/browser-h2-post.body");
    let fragmented = body.repeat(4_096);
    for body in [body.as_slice(), fragmented.as_slice()] {
        let mut relay = spawn_relay(RelayMode::Https(serving(b"posted", Closing::CloseNotify)));
        let fetched = https_post_through_traced(
            relay.address(),
            relay.counter().clone(),
            HttpsPost { url: asm_headless_fetch::test_support::HTTPS_URL, source: FormSource::Opaque, content_type: "application/x-www-form-urlencoded", body },
            &fixture_tls(),
            &NetLog::disabled(),
            &Cdp::disabled(),
        );
        relay.stop_and_join();

        assert_eq!(fetched.negotiated, Some(Some(NextProto::Http11)));
        assert_eq!(fetched.outcome.expect("the origin responds after the POST"), b"posted");
        let request = relay.observations().request.lock().expect("request lock");
        let (headers, uploaded) = request.split_once("\r\n\r\n").expect("the origin read the request");
        if body == include_bytes!("../data/wire/browser-h2-post.body") {
            let oracle = format!("{}\r\n\r\n", include_str!("../data/wire/browser-h1-post.headers").lines().collect::<Vec<_>>().join("\r\n"));
            assert_eq!(format!("{headers}\r\n\r\n"), oracle, "the form request head");
        }
        assert!(headers.starts_with("POST /witness HTTP/1.1\r\n"));
        assert!(headers.contains(&format!("\r\nContent-Length: {}\r\n", body.len())));
        assert_eq!(uploaded.len(), body.len(), "the origin captured the complete request body");
        assert!(uploaded.as_bytes() == body, "the origin captured the uploaded bytes verbatim");
        assert_eq!(relay.counter().active(), 0);
    }
}

#[test]
fn a_user_activated_same_origin_form_sends_the_browser_headers() {
    let body = include_bytes!("../data/wire/browser-h2-post.body");
    for h2 in [false, true] {
        let mut origin = if h2 {
            HttpsOrigin::new(OriginScript::H2ReadUpload(b"posted".to_vec()))
        } else {
            serving(b"posted", Closing::CloseNotify)
        };
        if h2 {
            origin.alpn = vec![b"h2".to_vec()];
        }
        let mut relay = spawn_relay(RelayMode::Https(origin));
        let fetched = https_post_through_traced(
            relay.address(), relay.counter().clone(),
            HttpsPost {
                url: asm_headless_fetch::test_support::HTTPS_URL,
                source: FormSource::SameOriginActivated { document_url: "https://verified.https.test/witness?bootstrap#fragment" },
                content_type: "application/x-www-form-urlencoded", body,
            },
            &fixture_tls(), &NetLog::disabled(), &Cdp::disabled(),
        );
        relay.stop_and_join();
        assert_eq!(fetched.outcome.expect("the form submission completes"), b"posted");
        let observed = relay.observations();
        if h2 {
            assert_eq!(fetched.negotiated, Some(Some(NextProto::Http2)));
            assert_eq!(*observed.h2.request_bodies.lock().expect("request bodies lock"), [body.to_vec()]);
            let headers = observed.h2.headers.lock().expect("headers lock");
            let headers = headers.as_ref().expect("the form sent H2 HEADERS");
            let fields = decode_headers(&headers.payload, headers.flags).expect("the form HEADERS decode");
            let actual: Vec<String> = fields.iter().map(|(name, value)| format!("{name}: {value}")).collect();
            let expected: Vec<&str> = include_str!("../data/wire/browser-h2-same-origin-form.headers").lines().collect();
            assert_eq!(actual, expected, "the H2 form fields and wire order");
        } else {
            assert_eq!(fetched.negotiated, Some(Some(NextProto::Http11)));
            let request = observed.request.lock().expect("request lock");
            let (head, uploaded) = request.split_once("\r\n\r\n").expect("the origin read the request");
            let oracle = include_str!("../data/wire/browser-h1-same-origin-form.headers").lines().collect::<Vec<_>>().join("\r\n");
            assert_eq!(head, oracle, "the H1 form request head");
            assert_eq!(uploaded.as_bytes(), body);
        }
        assert_eq!(relay.counter().active(), 0);
    }
}

#[test]
fn a_same_origin_form_rejects_a_different_source_origin() {
    let mut relay = spawn_relay(RelayMode::Https(serving(b"unused", Closing::CloseNotify)));
    let result = https_post_through_traced(
        relay.address(), relay.counter().clone(),
        HttpsPost {
            url: asm_headless_fetch::test_support::HTTPS_URL,
            source: FormSource::SameOriginActivated { document_url: "https://other.https.test/witness" },
            content_type: "application/x-www-form-urlencoded", body: b"note=x",
        },
        &fixture_tls(), &NetLog::disabled(), &Cdp::disabled(),
    );
    relay.stop_and_join();
    assert!(matches!(result.outcome, Err(FetchError::InvalidForm(asm_headless_fetch::InvalidForm::Source))));
    assert!(!relay.observations().handshake.load(Ordering::SeqCst));
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn a_verified_buffered_post_replays_only_after_the_pinned_h2_signals() {
    fn h2_origin(script: OriginScript) -> HttpsOrigin {
        let mut origin = HttpsOrigin::new(script);
        origin.alpn = vec![b"h2".to_vec()];
        origin
    }

    let body = include_bytes!("../data/wire/browser-h2-post.body");
    let response_body = b"posted";
    let mut http1 = serving(response_body, Closing::CloseNotify);
    http1.alpn = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    let cases = [
        (vec![h2_origin(OriginScript::H2Refuse { count: 1, body: response_body.to_vec() })], vec![1, 3], NextProto::Http2, None),
        (vec![
            h2_origin(OriginScript::H2GoAway { prior_refusals: 0, code: h2::Reason::NO_ERROR.into() }),
            h2_origin(OriginScript::H2ReadUpload(response_body.to_vec())),
        ], vec![1, 1], NextProto::Http2, None),
        (vec![h2_origin(OriginScript::H2Reset { code: h2::Reason::HTTP_1_1_REQUIRED.into() }), http1],
         vec![1], NextProto::Http11, None),
        (vec![
            h2_origin(OriginScript::H2Eof),
            h2_origin(OriginScript::H2ReadUpload(response_body.to_vec())),
        ], vec![1], NextProto::Http2, Some(-100)),
    ];

    for (origins, streams, protocol, expected_error) in cases {
        let mut relay = spawn_relay(RelayMode::HttpsSequence(origins));
        let cdp = Cdp::enabled();
        let fetched = https_post_through_traced(
            relay.address(), relay.counter().clone(),
            HttpsPost { url: asm_headless_fetch::test_support::HTTPS_URL, source: FormSource::Opaque, content_type: "application/x-www-form-urlencoded", body },
            &fixture_tls(), &NetLog::disabled(), &cdp,
        );
        relay.stop_and_join();

        let observed = relay.observations();
        assert_eq!(*observed.h2.request_streams.lock().expect("stream ids lock"), streams);
        assert_eq!(*observed.h2.request_bodies.lock().expect("request bodies lock"), vec![body.to_vec(); streams.len()]);
        assert_eq!(fetched.negotiated, Some(Some(protocol)));
        let events = cdp.render();
        assert_eq!(events.iter().filter(|line| line.contains("Network.requestWillBeSent")).count(), 1);
        if let Some(code) = expected_error {
            assert_eq!(fetched.outcome.expect_err("transport EOF is terminal").net_error(), Some(code));
            assert_eq!(events.len(), 2);
            assert!(events[1].contains("ERR_CONNECTION_CLOSED"));
        } else {
            assert_eq!(fetched.outcome.expect("the replay completes"), response_body);
            assert_eq!(events.len(), 3);
            assert!(events[2].contains("Network.loadingFinished"));
        }
        if protocol == NextProto::Http11 {
            let request = observed.request.lock().expect("HTTP/1 request lock");
            let (head, uploaded) = request.split_once("\r\n\r\n").expect("the HTTP/1 POST");
            assert!(head.starts_with("POST /witness HTTP/1.1\r\n"));
            assert_eq!(uploaded.as_bytes(), body);
        }
        assert_eq!(relay.counter().active(), 0);
    }
}

fn streamed_post_head() -> http::Request<()> {
    http::Request::post(asm_headless_fetch::test_support::HTTPS_URL)
        .version(http::Version::HTTP_2)
        .header("content-type", "application/octet-stream")
        .body(())
        .expect("a streamed POST head")
}

#[test]
fn invalid_streamed_posts_are_rejected_before_dialing() {
    use asm_headless_fetch::StreamingUploadFailure;

    let mut relative = streamed_post_head();
    *relative.uri_mut() = "/upload".parse().expect("a relative request target");
    let mut fixed_length = streamed_post_head();
    fixed_length.headers_mut().insert(http::header::CONTENT_LENGTH, "0".parse().expect("a header value"));
    for (head, invalid_target) in [(relative, true), (fixed_length, false)] {
        let mut source = smol::io::Cursor::new(b"upload".as_slice());
        let mut relay = spawn_relay(RelayMode::Https(serving(b"", Closing::CloseNotify)));
        let fetch = https_streamed_request_through_traced(
            relay.address(), relay.counter().clone(),
            HttpsStreamedRequest { head, body: &mut source },
            &fixture_tls(), &NetLog::disabled(), &Cdp::disabled(),
        );
        assert_eq!(fetch.negotiated, None);
        assert!(match fetch.outcome {
            Err(FetchError::StreamedUpload(StreamingUploadFailure::InvalidTarget)) => invalid_target,
            Err(FetchError::StreamedUpload(StreamingUploadFailure::ContentLength)) => !invalid_target,
            _ => false,
        });
        assert_eq!(source.position(), 0);
        relay.stop_and_join();
        assert!(!relay.observations().handshake.load(Ordering::SeqCst));
    }
}

#[test]
fn a_verified_h2_streamed_post_sends_the_frozen_browser_body() {
    let body = include_bytes!("../data/wire/browser-h2-stream-upload.body");
    let mut source = smol::io::Cursor::new(body.as_slice());
    let mut origin = HttpsOrigin::new(OriginScript::H2ReadUpload(b"streamed".to_vec()));
    origin.alpn = vec![b"h2".to_vec()];
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let cdp = Cdp::enabled();
    let log = NetLog::enabled();
    let fetched = https_streamed_request_through_traced(
        relay.address(), relay.counter().clone(),
        HttpsStreamedRequest { head: streamed_post_head(), body: &mut source },
        &fixture_tls(), &log, &cdp,
    );
    relay.stop_and_join();
    assert_eq!(fetched.negotiated, Some(Some(NextProto::Http2)));
    assert_eq!(fetched.outcome.expect("the H2 streamed POST completes"), b"streamed");
    let observed = &relay.observations().h2;
    assert_eq!(*observed.request_bodies.lock().expect("upload bodies lock"), [body.to_vec()]);
    let headers = observed.headers.lock().expect("header lock");
    let headers = headers.as_ref().expect("the relay observed HEADERS");
    assert_eq!(headers.flags & 1, 0);
    let decoded = decode_headers(&headers.payload, headers.flags).expect("streaming HEADERS decode");
    assert!(decoded.iter().all(|(name, _)| name != "content-length"));
    assert!(decoded.iter().any(|(name, value)| name == ":method" && value == "POST"));
    assert!(decoded.iter().any(|(name, value)| name == "content-type" && value == "application/octet-stream"));
    assert!(log.render().iter().any(|line| line.starts_with("HTTP2_SESSION_SEND_HEADERS|") && line.contains("fin=false")));
    let events = cdp.render();
    assert_eq!(events.len(), 3);
    assert!(events.iter().all(|line| line.contains(r#""type":"Fetch""#)));
    assert!(events[2].contains("Network.loadingFinished"));
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn a_streamed_post_without_h2_alpn_does_not_read_or_send_the_body() {
    struct Unread;
    impl futures_io::AsyncRead for Unread {
        fn poll_read(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
            _: &mut [u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            panic!("the body must not be read before H2 negotiation");
        }
    }

    let mut origin = serving(b"unexpected HTTP/1 request", Closing::CloseNotify);
    origin.alpn.clear();
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let cdp = Cdp::enabled();
    let fetched = https_streamed_request_through_traced(
        relay.address(), relay.counter().clone(),
        HttpsStreamedRequest { head: streamed_post_head(), body: &mut Unread },
        &fixture_tls(), &NetLog::disabled(), &cdp,
    );
    relay.stop_and_join();
    assert_eq!(fetched.negotiated, Some(None));
    assert_eq!(fetched.outcome.expect_err("H2 ALPN is required").net_error(), Some(-122));
    assert!(!relay.observations().request_seen.load(Ordering::SeqCst));
    let events = cdp.render();
    assert_eq!(events.len(), 2);
    assert!(events.iter().all(|line| line.contains(r#""type":"Fetch""#)));
    assert!(events[1].contains(r#""errorText":"net::ERR_ALPN_NEGOTIATION_FAILED""#));
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn a_completed_h2_exchange_closes_the_idle_socket_without_goaway() {
    let body = b"idle after this response".to_vec();
    let mut origin = HttpsOrigin::new(OriginScript::H2Idle(body.clone()));
    origin.alpn = vec![b"h2".to_vec()];
    let (fetched, relay) = fetch_from(origin);

    assert_eq!(fetched.outcome.expect("the H2 response completes"), body);
    assert_eq!(fetched.negotiated, Some(Some(NextProto::Http2)));
    let details = relay.observations();
    assert!(details.peer_closed.load(Ordering::SeqCst), "the peer sees EOF");
    assert!(!details.server_closed.load(Ordering::SeqCst), "the relay left the socket open");
    assert!(!details.timed_out.load(Ordering::SeqCst));
    assert_eq!(*details.h2.reset.lock().expect("reset lock"), None);
    assert_eq!(*details.h2.goaway.lock().expect("goaway lock"), None);
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn fragmented_records_and_segments_reassemble() {
    let body: Vec<u8> = (0..20_000u32).map(|index| (index % 251) as u8).collect();
    let mut origin = serving(&body, Closing::CloseNotify);
    origin.max_fragment_size = Some(64);
    origin.segment = Some(7);
    let (fetched, _) = fetch_from(origin);
    assert_eq!(fetched.outcome.expect("the fragmented fetch completes"), body);
}

#[test]
fn cancellation_during_each_tls_phase_closes_the_relay_socket() {
    for phase in [Phase::TlsHandshake, Phase::ResponseHeaders, Phase::ResponseBody] {
        let observation = cancel_https(phase);
        assert_eq!(observation.outcome, "canceled", "{phase:?}");
        assert_eq!(observation.retained_connections, 0, "{phase:?}");
        assert_eq!(observation.active_connections, 0, "{phase:?}: the canceled fetch dropped its tunnel");
        assert!(observation.peer_closed, "{phase:?}: the origin saw the client close");
        assert!(!observation.relay_timed_out, "{phase:?}: the origin did not wait out a leaked socket");
        assert_eq!(observation.request_seen, phase != Phase::TlsHandshake, "{phase:?}");
    }
}

#[test]
fn close_notify_ends_the_response_and_the_client_closes_without_one() {
    let body = b"closed-cleanly".to_vec();
    let (fetched, relay) = fetch_from(serving(&body, Closing::CloseNotify));
    assert_eq!(fetched.outcome.expect("the fetch completes"), body);
    let details = relay.observations();
    assert!(!details.tls.client_close_notify.load(Ordering::SeqCst), "Chromium disconnects without sending close_notify");
    assert_eq!(details.tls.client_bytes_after_response.load(Ordering::SeqCst), 0, "the client sent nothing after the response");
    assert_eq!(relay.counter().active(), 0, "the client closed its tunnel");
}

#[test]
fn an_origin_that_truncates_without_close_notify_ends_a_close_delimited_body() {
    let body = b"close-delimited-body".to_vec();
    let mut response = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_vec();
    response.extend_from_slice(&body);
    let (fetched, _) = fetch_from(HttpsOrigin::new(OriginScript::Respond { response, closing: Closing::Truncate }));
    assert_eq!(fetched.outcome.expect("Chromium reads an unclean shutdown as end of stream"), body);
}

#[test]
fn close_notify_before_the_declared_length_is_a_length_mismatch() {
    let response = b"HTTP/1.1 200 OK\r\nContent-Length: 64\r\nConnection: close\r\n\r\nshort".to_vec();
    let (fetched, _) = fetch_from(HttpsOrigin::new(OriginScript::Respond { response, closing: Closing::CloseNotify }));
    match fetched.outcome {
        Err(FetchError::Http1(SendError::Net(error))) => assert_eq!(error.code(), ERR_CONTENT_LENGTH_MISMATCH),
        other => panic!("a short body must fail, got {other:?}"),
    }
}

#[test]
fn cancellation_during_an_http2_response_resets_the_stream_and_closes_the_tunnel() {
    let observation = cancel_h2();
    assert_eq!(observation.outcome, "canceled");
    assert!(observation.request_seen, "the request reached the origin");
    assert_eq!(observation.reset, Some((1, 8)), "the client cancels stream 1 with RST_STREAM(CANCEL)");
    assert_eq!(observation.goaway, Some((0, 0)), "the empty session shuts down with GOAWAY(NO_ERROR)");
    assert!(observation.connection_completed, "the connection future finishes");
    assert_eq!(observation.active_connections, 0, "the canceled response dropped its tunnel");
    assert_eq!(observation.retained_connections, 0, "no connection handle is retained");
    assert!(observation.peer_closed, "the origin saw the client close");
    assert!(!observation.relay_timed_out, "the origin did not wait out a leaked socket");
}

fn h2_oracle_headers(oracle: &[u8]) -> (u8, Vec<u8>) {
    let text = std::str::from_utf8(oracle).expect("the oracle fixture is ASCII");
    let wire = text.lines().next().expect("the oracle wire line").strip_prefix("wire ").expect("a wire line");
    let bytes: Vec<u8> = (0..wire.len() / 2).map(|index| u8::from_str_radix(&wire[index * 2..index * 2 + 2], 16).expect("a hex byte")).collect();
    let mut at = 24;
    while at + 9 <= bytes.len() {
        let length = usize::from(bytes[at]) << 16 | usize::from(bytes[at + 1]) << 8 | usize::from(bytes[at + 2]);
        if bytes[at + 3] == 0x1 {
            return (bytes[at + 4], bytes[at + 9..at + 9 + length].to_vec());
        }
        at += 9 + length;
    }
    panic!("the oracle fixture records no HEADERS frame");
}

#[test]
fn the_h2_request_headers_carry_the_oracle_priority_and_field_order() {
    let body = b"h2-origin".to_vec();
    let mut origin = HttpsOrigin::new(OriginScript::H2Respond { body: body.clone(), closing: Closing::CloseNotify });
    origin.alpn = vec![b"h2".to_vec()];
    let (fetched, relay) = fetch_from(origin);
    assert_eq!(fetched.outcome.expect("the h2 fetch completes"), body);
    let h2 = &relay.observations().h2;
    let headers = h2.headers.lock().expect("headers lock").clone().expect("the client sent HEADERS");
    let (oracle_flags, oracle_payload) = h2_oracle_headers(include_bytes!("../data/wire/h2-witness.oracle"));
    assert_eq!(headers.flags & 0x25, oracle_flags & 0x25, "END_STREAM, END_HEADERS and PRIORITY");
    assert_eq!(&headers.payload[..5], &oracle_payload[..5], "the HEADERS priority payload");
    assert_eq!(headers.payload.len(), oracle_payload.len(), "the encoded header block length");

    let candidate = decode_headers(&headers.payload, headers.flags).expect("the candidate HEADERS block decodes");
    let oracle = decode_headers(&oracle_payload, oracle_flags).expect("the oracle HEADERS block decodes");
    let names: Vec<&str> = candidate.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, [":method", ":authority", ":scheme", ":path", "user-agent", "accept"], "Chromium's request field order");
    assert_eq!(candidate, oracle, "the request header fields in wire order");
    assert_eq!(headers.payload, oracle_payload, "the encoded header block");
}

#[test]
fn an_http1_misdirected_https_navigation_retries_over_negotiated_h2() {
    let first = HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 421 Misdirected Request\r\nContent-Length: 0\r\n\r\n".to_vec(),
        closing: Closing::CloseNotify,
    });
    let body = b"retried over h2".to_vec();
    let mut retry = HttpsOrigin::new(OriginScript::H2Respond { body: body.clone(), closing: Closing::CloseNotify });
    retry.alpn = vec![b"h2".to_vec()];
    let mut relay = spawn_relay(RelayMode::HttpsSequence(vec![first, retry]));

    let fetched = https_navigate_through_traced(
        relay.address(), relay.counter().clone(), asm_headless_fetch::test_support::HTTPS_URL, &fixture_tls(),
        &NetLog::disabled(), &Cdp::disabled(),
    );
    relay.stop_and_join();

    assert_eq!(fetched.outcome.expect("the retry follows ALPN"), body);
    assert_eq!(fetched.negotiated, Some(Some(NextProto::Http2)));
    let details = relay.observations();
    assert!(details.request.lock().unwrap().starts_with("GET /witness HTTP/1.1\r\n"));
    let headers = details.h2.headers.lock().unwrap();
    let headers = headers.as_ref().expect("the replay sent H2 HEADERS");
    let decoded = decode_headers(&headers.payload, headers.flags).expect("the replay sent a valid header block");
    assert!(decoded.iter().any(|(name, value)| name == ":path" && value == "/witness"));
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn h2_navigation_sends_the_frozen_browser_headers_and_priority() {
    let mut origin = HttpsOrigin::new(OriginScript::H2Respond { body: b"navigation".to_vec(), closing: Closing::CloseNotify });
    origin.alpn = vec![b"h2".to_vec()];
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let fetched = https_navigate_through_traced(
        relay.address(), relay.counter().clone(), "https://verified.https.test/", &fixture_tls(), &NetLog::disabled(), &Cdp::disabled(),
    );
    relay.stop_and_join();
    assert_eq!(fetched.outcome.expect("the navigation completes"), b"navigation");
    assert_eq!(fetched.negotiated, Some(Some(NextProto::Http2)));

    let hex = include_str!("../data/wire/browser-h2-navigation.headers").trim();
    let frame: Vec<u8> = (0..hex.len()).step_by(2)
        .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).expect("a captured wire octet"))
        .collect();
    assert_eq!(frame[3], 1, "the capture holds a HEADERS frame");
    let oracle_flags = frame[4];
    let oracle_payload = &frame[9..];
    let observations = relay.observations();
    let headers = observations.h2.headers.lock().expect("headers lock").clone().expect("the client sent HEADERS");
    assert_eq!(headers.flags, oracle_flags, "the HEADERS flags");
    assert_eq!(&headers.payload[..5], &oracle_payload[..5], "the HEADERS priority payload");
    let candidate = decode_headers(&headers.payload, headers.flags).expect("the candidate HEADERS block decodes");
    let oracle = decode_headers(oracle_payload, oracle_flags).expect("the oracle HEADERS block decodes");
    assert_eq!(candidate, oracle, "the navigation request fields in wire order");
    assert_eq!(headers.payload, oracle_payload, "the encoded navigation header block");
}
