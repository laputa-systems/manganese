use std::sync::Arc;

use asm_headless_fetch::{Cdp, NetLog, fetch_through_traced, https_fetch_through_traced, https_navigate_through_traced};
use asm_headless_fetch::test_support::{Closing, HTTPS_URL, HttpsOrigin, OriginScript, Phase, Presented, RelayMode, cancel_https_traced, fixture_tls, spawn_relay};

const CAPTURE: &str = include_str!("../data/cdp/browser-https.json");
const PAGE: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 20\r\nConnection: close\r\n\r\n<!doctype html>ok!!!";
const HTTP1_RESPONSE: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello";

fn capture() -> Vec<String> {
    CAPTURE
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

#[test]
fn the_pinned_https_navigation_publishes_the_frozen_browser_events() {
    let origin = HttpsOrigin::new(OriginScript::Respond { response: PAGE.to_vec(), closing: Closing::CloseNotify });
    let mut relay = spawn_relay(RelayMode::Https(origin));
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

    let captured = capture();
    assert_eq!(captured.len(), 3, "the frozen browser records the request, the response head and body completion");
    assert_eq!(cdp.render(), captured, "the assembly publishes the frozen browser's Network events");
}

#[test]
fn a_plain_http_success_publishes_the_request_response_and_completion() {
    let mut relay = spawn_relay(RelayMode::Replay { response: HTTP1_RESPONSE.to_vec(), hold_open: false });
    let cdp = Cdp::enabled();
    let fetched = fetch_through_traced(
        relay.address(),
        Arc::clone(relay.counter()),
        "http://c01.http1.test/",
        &NetLog::disabled(),
        &cdp,
    )
    .expect("the plain HTTP fetch completes");
    relay.stop_and_join();
    assert_eq!(fetched.status, 200);
    assert_eq!(fetched.body, b"hello".to_vec());
    assert_eq!(
        cdp.render(),
        [
            r#"{"kind":"Network.requestWillBeSent","method":"GET","url":"http://c01.http1.test/","type":"Document"}"#,
            r#"{"kind":"Network.responseReceived","method":"GET","url":"http://c01.http1.test/","type":"Document","status":200,"mimeType":"text/plain","protocol":"http/1.1","fromDiskCache":false}"#,
            r#"{"kind":"Network.loadingFinished","method":"GET","url":"http://c01.http1.test/","type":"Document","encodedDataLength":88}"#,
        ]
    );
}

#[test]
fn an_https_handshake_failure_publishes_loading_failed_with_the_net_error() {
    let mut origin = HttpsOrigin::new(OriginScript::Respond { response: PAGE.to_vec(), closing: Closing::CloseNotify });
    origin.presented = Presented::Expired;
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let cdp = Cdp::enabled();
    let fetched = https_fetch_through_traced(relay.address(), Arc::clone(relay.counter()), HTTPS_URL, &fixture_tls(), &NetLog::disabled(), &cdp);
    relay.stop_and_join();
    assert!(fetched.outcome.is_err(), "the expired chain fails the navigation");
    assert_eq!(
        cdp.render(),
        [
            r#"{"kind":"Network.requestWillBeSent","method":"GET","url":"https://verified.https.test/witness","type":"Document"}"#,
            r#"{"kind":"Network.loadingFailed","method":"GET","url":"https://verified.https.test/witness","type":"Document","errorText":"net::ERR_CERT_DATE_INVALID","canceled":false}"#,
        ]
    );
}

#[test]
fn an_h2_navigation_publishes_the_frozen_browser_transfer_size() {
    let capture = include_str!("../data/cdp/browser-h2-transfer.txt");
    assert_eq!(capture.lines().count(), 3, "plain, padded and continued responses");
    for record in capture.lines() {
        let mut fields = record.split('|');
        let name = fields.next().expect("the case name");
        let expected: usize = fields.next().expect("the encodedDataLength").parse().expect("a valid byte count");
        let encoded = fields.next().expect("the response frames");
        let frames = (0..encoded.len()).step_by(2)
            .map(|index| u8::from_str_radix(&encoded[index..index + 2], 16).expect("a frame byte"))
            .collect();
        let mut origin = HttpsOrigin::new(OriginScript::H2WireResponse(frames));
        origin.alpn = vec![b"h2".to_vec()];
        let mut relay = spawn_relay(RelayMode::Https(origin));
        let cdp = Cdp::enabled();
        let fetched = https_navigate_through_traced(relay.address(), Arc::clone(relay.counter()), HTTPS_URL, &fixture_tls(), &NetLog::disabled(), &cdp);
        relay.stop_and_join();

        assert_eq!(fetched.outcome.expect("the H2 navigation completes"), br#"<link rel="icon" href="data:,"><p>ok</p>"#);
        assert_eq!(
            cdp.render().last(),
            Some(&format!(r#"{{"kind":"Network.loadingFinished","method":"GET","url":"{HTTPS_URL}","type":"Document","encodedDataLength":{expected}}}"#)),
            "{name}",
        );
    }
}

fn assert_h2_loading_failed(script: OriginScript, code: i32, text: &str) {
    let mut origin = HttpsOrigin::new(script);
    origin.alpn = vec![b"h2".to_vec()];
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let cdp = Cdp::enabled();
    let fetched = https_navigate_through_traced(relay.address(), Arc::clone(relay.counter()), HTTPS_URL, &fixture_tls(), &NetLog::disabled(), &cdp);
    relay.stop_and_join();
    assert_eq!(fetched.negotiated, Some(Some(tls_client::NextProto::Http2)));
    let error = fetched.outcome.expect_err("the H2 navigation fails");
    assert_eq!(error.net_error(), Some(code), "{error:?}");
    assert_eq!(
        cdp.render(),
        [
            format!(r#"{{"kind":"Network.requestWillBeSent","method":"GET","url":"{HTTPS_URL}","type":"Document"}}"#),
            format!(r#"{{"kind":"Network.loadingFailed","method":"GET","url":"{HTTPS_URL}","type":"Document","errorText":"{text}","canceled":false}}"#),
        ]
    );
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn a_peer_h2_cancel_publishes_a_protocol_error() {
    assert_h2_loading_failed(OriginScript::H2Reset { code: h2::Reason::CANCEL.into() }, -337, "net::ERR_HTTP2_PROTOCOL_ERROR");
}

#[test]
fn accepted_h2_responses_finish_or_fail_as_in_the_frozen_browser() {
    let capture = include_str!("../data/cdp/browser-h2-body-errors.txt");
    let partial = br#"<link rel="icon" href="data:,">"#;
    for record in capture.lines() {
        let [name, result, body_size, encoded_size, wire]: [&str; 5] =
            record.split('|').collect::<Vec<_>>().try_into().expect("five captured fields");
        let frames = wire.as_bytes().chunks(2).map(|pair| {
            let pair = std::str::from_utf8(pair).expect("an ASCII hex pair");
            u8::from_str_radix(pair, 16).expect("a frame byte")
        }).collect();
        let mut origin = HttpsOrigin::new(OriginScript::H2WireResponse(frames));
        origin.alpn = vec![b"h2".to_vec()];
        let mut relay = spawn_relay(RelayMode::Https(origin));
        let cdp = Cdp::enabled();
        let fetched = https_navigate_through_traced(
            relay.address(), Arc::clone(relay.counter()), HTTPS_URL, &fixture_tls(), &NetLog::disabled(), &cdp,
        );
        relay.stop_and_join();

        assert_eq!(fetched.negotiated, Some(Some(tls_client::NextProto::Http2)), "{name}");
        let terminal = if result == "OK" {
            let mut expected = partial.to_vec();
            if name == "long-body" {
                expected.extend_from_slice(b"++");
            }
            assert_eq!(expected.len(), body_size.parse::<usize>().expect("a byte count"));
            assert_eq!(fetched.outcome.unwrap_or_else(|error| panic!("{name}: {error}")), expected, "{name}");
            format!(r#"{{"kind":"Network.loadingFinished","method":"GET","url":"{HTTPS_URL}","type":"Document","encodedDataLength":{encoded_size}}}"#)
        } else {
            let error = fetched.outcome.expect_err("the accepted response fails while reading its body");
            let code = match result {
                "net::ERR_HTTP2_PROTOCOL_ERROR" => -337,
                "net::ERR_HTTP2_SERVER_REFUSED_STREAM" => -351,
                _ => panic!("{name}: unrecognized capture result {result}"),
            };
            assert_eq!(error.net_error(), Some(code), "{name}: {error:?}");
            format!(r#"{{"kind":"Network.loadingFailed","method":"GET","url":"{HTTPS_URL}","type":"Document","errorText":"{result}","canceled":false}}"#)
        };
        assert_eq!(
            cdp.render(),
            [
                format!(r#"{{"kind":"Network.requestWillBeSent","method":"GET","url":"{HTTPS_URL}","type":"Document"}}"#),
                format!(r#"{{"kind":"Network.responseReceived","method":"GET","url":"{HTTPS_URL}","type":"Document","status":200,"mimeType":"text/html","protocol":"h2","fromDiskCache":false}}"#),
                terminal,
            ],
            "{name}",
        );
        assert_eq!(relay.counter().active(), 0, "{name}");
    }
}

#[test]
fn h2_no_error_reset_before_headers_publishes_a_protocol_error() {
    assert_h2_loading_failed(
        OriginScript::H2Reset { code: h2::Reason::NO_ERROR.into() },
        -337,
        "net::ERR_HTTP2_PROTOCOL_ERROR",
    );
}

#[test]
fn h2_protocol_goaway_before_headers_publishes_a_protocol_error() {
    assert_h2_loading_failed(
        OriginScript::H2GoAway { prior_refusals: 0, code: h2::Reason::PROTOCOL_ERROR.into() },
        -337,
        "net::ERR_HTTP2_PROTOCOL_ERROR",
    );
}

#[test]
fn h2_eof_before_headers_publishes_connection_closed() {
    assert_h2_loading_failed(OriginScript::H2Eof, -100, "net::ERR_CONNECTION_CLOSED");
}

#[test]
fn h2_refused_stream_retries_twice_on_the_same_connection() {
    for count in [2, 3] {
        let mut origin = HttpsOrigin::new(OriginScript::H2Refuse { count, body: b"replayed".to_vec() });
        origin.alpn = vec![b"h2".to_vec()];
        let mut relay = spawn_relay(RelayMode::Https(origin));
        let cdp = Cdp::enabled();
        let log = NetLog::enabled();
        let fetched = https_navigate_through_traced(relay.address(), Arc::clone(relay.counter()), HTTPS_URL, &fixture_tls(), &log, &cdp);
        relay.stop_and_join();
        assert_eq!(fetched.negotiated, Some(Some(tls_client::NextProto::Http2)));
        assert_eq!(*relay.observations().h2.request_streams.lock().expect("stream ids lock"), [1, 3, 5]);
        let log = log.render();
        let attempts: Vec<_> = log.iter().filter(|line| line.starts_with("HTTP2_SESSION_SEND_HEADERS|")).collect();
        assert_eq!(attempts.len(), 3);
        for (attempt, stream_id) in attempts.into_iter().zip([1, 3, 5]) {
            assert!(attempt.contains(&format!("stream_id={stream_id}")));
        }
        let events = cdp.render();
        assert_eq!(events.iter().filter(|line| line.contains("Network.requestWillBeSent")).count(), 1);
        if count == 2 {
            assert_eq!(fetched.outcome.expect("the third stream succeeds"), b"replayed");
            assert_eq!(events.len(), 3);
            assert!(events[1].contains(r#""status":200"#));
            assert!(events[2].contains("Network.loadingFinished"));
        } else {
            assert_eq!(fetched.outcome.expect_err("a third refusal is terminal").net_error(), Some(-351));
            assert_eq!(events.len(), 2);
            assert!(events[1].contains(r#""errorText":"net::ERR_HTTP2_SERVER_REFUSED_STREAM""#));
        }
        assert_eq!(relay.counter().active(), 0);
    }
}

#[test]
fn h2_http1_required_reconnects_with_http1_alpn() {
    let code = h2::Reason::HTTP_1_1_REQUIRED.into();
    for script in [OriginScript::H2Reset { code }, OriginScript::H2GoAway { prior_refusals: 0, code }] {
        let mut first = HttpsOrigin::new(script);
        first.alpn = vec![b"h2".to_vec()];
        let mut fallback = HttpsOrigin::new(OriginScript::Respond { response: PAGE.to_vec(), closing: Closing::CloseNotify });
        fallback.alpn = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        let mut relay = spawn_relay(RelayMode::HttpsSequence(vec![first, fallback]));
        let cdp = Cdp::enabled();
        let fetched = https_navigate_through_traced(relay.address(), Arc::clone(relay.counter()), HTTPS_URL, &fixture_tls(), &NetLog::disabled(), &cdp);
        relay.stop_and_join();

        assert_eq!(fetched.outcome.expect("the replacement connection serves the request"), b"<!doctype html>ok!!!");
        assert_eq!(fetched.negotiated, Some(Some(tls_client::NextProto::Http11)));
        let observations = relay.observations();
        assert!(observations.h2.headers.lock().unwrap().is_some(), "the first request was H2");
        assert!(observations.request.lock().unwrap().starts_with("GET /witness HTTP/1.1\r\n"));
        let events = cdp.render();
        assert_eq!(events.len(), 3);
        assert!(events[0].contains("Network.requestWillBeSent"));
        assert!(events[1].contains(r#""protocol":"http/1.1""#));
        assert!(events[2].contains("Network.loadingFinished"));
        assert_eq!(relay.counter().active(), 0);
    }
}

#[test]
fn h2_goaway_reconnects_with_a_budget_shared_with_refused_stream() {
    for (goaways, prior_refusals, streams, succeeds) in [
        (2, 0, [1, 1, 1], true),
        (3, 0, [1, 1, 1], false),
        (2, 1, [1, 3, 1], false),
    ] {
        let mut origins: Vec<_> = (0..goaways).map(|index| {
            let mut origin = HttpsOrigin::new(OriginScript::H2GoAway {
                prior_refusals: if index == 0 { prior_refusals } else { 0 },
                code: h2::Reason::NO_ERROR.into(),
            });
            origin.alpn = vec![b"h2".to_vec()];
            origin
        }).collect();
        let mut success = HttpsOrigin::new(OriginScript::H2Respond { body: b"replayed".to_vec(), closing: Closing::CloseNotify });
        success.alpn = vec![b"h2".to_vec()];
        origins.push(success);

        let mut relay = spawn_relay(RelayMode::HttpsSequence(origins));
        let cdp = Cdp::enabled();
        let log = NetLog::enabled();
        let fetched = https_navigate_through_traced(
            relay.address(), Arc::clone(relay.counter()), HTTPS_URL, &fixture_tls(), &log, &cdp,
        );
        relay.stop_and_join();
        assert_eq!(fetched.negotiated, Some(Some(tls_client::NextProto::Http2)));
        assert_eq!(*relay.observations().h2.request_streams.lock().expect("stream ids lock"), streams, "{:?}", fetched.outcome);
        let log = log.render();
        let session_ids = |phase| log.iter().filter_map(|line| {
            let mut fields = line.split('|');
            if fields.next() == Some("HTTP2_SESSION") && fields.next() == Some(phase) && fields.next() == Some("HTTP2_SESSION") {
                return fields.next().and_then(|id| id.parse::<u8>().ok());
            }
            None
        }).collect::<Vec<_>>();
        let sessions: Vec<_> = (1..=goaways + u8::from(succeeds)).collect();
        assert_eq!(session_ids("PHASE_BEGIN"), sessions);
        assert_eq!(session_ids("PHASE_END"), sessions);
        let events = cdp.render();
        assert_eq!(events.iter().filter(|line| line.contains("Network.requestWillBeSent")).count(), 1);
        if succeeds {
            assert_eq!(fetched.outcome.expect("the third connection succeeds"), b"replayed");
            assert_eq!(events.len(), 3);
            assert!(events[2].contains("Network.loadingFinished"));
        } else {
            assert_eq!(fetched.outcome.expect_err("the third unprocessed attempt is terminal").net_error(), Some(-351));
            assert_eq!(events.len(), 2);
            assert!(events[1].contains(r#""errorText":"net::ERR_HTTP2_SERVER_REFUSED_STREAM""#));
        }
        assert_eq!(relay.counter().active(), 0);
    }
}

#[test]
fn a_cancelled_https_navigation_publishes_loading_failed_as_cancelled() {
    let cdp = Cdp::enabled();
    let cancellation = cancel_https_traced(Phase::TlsHandshake, &cdp);
    assert_eq!(cancellation.outcome, "canceled");
    assert_eq!(
        cdp.render(),
        [
            r#"{"kind":"Network.requestWillBeSent","method":"GET","url":"https://verified.https.test/witness","type":"Document"}"#,
            r#"{"kind":"Network.loadingFailed","method":"GET","url":"https://verified.https.test/witness","type":"Document","errorText":"net::ERR_ABORTED","canceled":true}"#,
        ]
    );
}
