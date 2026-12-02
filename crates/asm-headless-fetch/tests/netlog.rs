use asm_headless_fetch::{Cdp, NetLog, fetch_prepared_cancelled, fetch_prepared_logged, fetch_through_traced, https_fetch_through_logged, https_fetch_through_traced};
use asm_headless_fetch::test_support::{Closing, HTTPS_URL, HttpsOrigin, OriginScript, RelayMode, fixture_tls, spawn_relay};
use http1::client::PreparedRequest;
use http1::request::{CacheLoad, RequestInfo, UploadBody};
use http1::request_url::RequestUrl;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

struct Record {
    url: String,
    method: Vec<u8>,
    cache_load: CacheLoad,
    upload: UploadBody,
    headers: Vec<(Vec<u8>, Vec<u8>)>,
    referrer: String,
    user_agent: Vec<u8>,
    accept_language: Vec<u8>,
    cookie_line: Vec<u8>,
    segments: Vec<Vec<u8>>,
    end: u8,
}

struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take(&mut self, size: usize) -> &'a [u8] {
        assert!(self.0.len() >= size, "the record ends early");
        let (head, rest) = self.0.split_at(size);
        self.0 = rest;
        head
    }

    fn u8(&mut self) -> u8 {
        self.take(1)[0]
    }

    fn u16(&mut self) -> usize {
        usize::from(u16::from_be_bytes(self.take(2).try_into().expect("two bytes")))
    }

    fn u32(&mut self) -> usize {
        u32::from_be_bytes(self.take(4).try_into().expect("four bytes")) as usize
    }

    fn short(&mut self) -> Vec<u8> {
        let size = self.u16();
        self.take(size).to_vec()
    }

    fn long(&mut self) -> Vec<u8> {
        let size = self.u32();
        self.take(size).to_vec()
    }
}

fn decode(record: &[u8]) -> Record {
    let mut cursor = Cursor(record);
    assert_eq!(cursor.u8(), 1, "record version");
    let url = String::from_utf8(cursor.short()).expect("an ASCII URL");
    let method = cursor.short();
    let cache_load = match cursor.u8() {
        0 => CacheLoad::Normal,
        1 => CacheLoad::BypassCache,
        2 => CacheLoad::ValidateCache,
        other => panic!("unknown load flag {other}"),
    };
    let upload = match cursor.u8() {
        0 => UploadBody::None,
        1 => UploadBody::Bytes(cursor.long()),
        2 => {
            let count = cursor.u16();
            UploadBody::Chunked((0..count).map(|_| cursor.long()).collect())
        }
        other => panic!("unknown body kind {other}"),
    };
    let count = cursor.u16();
    let headers = (0..count).map(|_| (cursor.short(), cursor.short())).collect();
    let referrer = String::from_utf8(cursor.short()).expect("an ASCII referrer");
    let user_agent = cursor.short();
    let accept_language = cursor.short();
    let cookie_line = cursor.short();
    let count = cursor.u16();
    let segments = (0..count).map(|_| cursor.long()).collect();
    let end = cursor.u8();
    assert!(cursor.0.is_empty(), "the record has no trailing bytes");
    Record { url, method, cache_load, upload, headers, referrer, user_agent, accept_language, cookie_line, segments, end }
}

fn request_info(record: &Record) -> RequestInfo {
    RequestInfo {
        url: RequestUrl::parse(&record.url).expect("a canonical oracle URL"),
        method: record.method.clone(),
        cache_load: record.cache_load,
        upload: record.upload.clone(),
        caller_headers: record.headers.clone(),
        referrer: (!record.referrer.is_empty()).then(|| record.referrer.clone()),
        user_agent: record.user_agent.clone(),
        accept_language: record.accept_language.clone(),
        cookie_line: record.cookie_line.clone(),
    }
}

#[derive(Clone, Debug)]
struct Event {
    kind: String,
    phase: String,
    source: String,
    order: String,
    params: BTreeMap<String, String>,
}

impl Event {
    fn describe(&self) -> String {
        let params: Vec<String> = self.params.iter().map(|(key, value)| format!("{key}={value}")).collect();
        format!("{} {} {} {} {}", self.kind, self.phase, self.source, self.order, params.join(";"))
    }
}

fn unescape(text: &str) -> String {
    let mut value = String::with_capacity(text.len());
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        if character != '\\' {
            value.push(character);
            continue;
        }
        match characters.next() {
            Some('\\') => value.push('\\'),
            Some('p') => value.push('|'),
            Some('s') => value.push(';'),
            Some('e') => value.push('='),
            Some('r') => value.push('\r'),
            Some('n') => value.push('\n'),
            Some(other) => value.push(other),
            None => value.push('\\'),
        }
    }
    value
}

fn normalize_param(key: &str, value: &str) -> String {
    let Some(rest) = value.strip_prefix("[id:") else {
        return value.to_owned();
    };
    let Some((id, tail)) = rest.split_once(' ') else {
        return value.to_owned();
    };
    let Some((_, number)) = tail.rsplit_once("value:") else {
        return value.to_owned();
    };
    if key.starts_with("settings.") {
        return format!("{id}:{}", number.trim_end_matches(']'));
    }
    value.to_owned()
}

fn parse_event(line: &str) -> Event {
    let fields: Vec<&str> = line.splitn(5, '|').collect();
    assert_eq!(fields.len(), 5, "an event line has five fields: {line}");
    let mut params = BTreeMap::new();
    for param in fields[4].split(';').filter(|param| !param.is_empty()) {
        let (key, value) = param.split_once('=').unwrap_or_else(|| panic!("a parameter of {line}"));
        params.insert(key.to_owned(), normalize_param(key, &unescape(value)));
    }
    Event {
        kind: fields[0].to_owned(),
        phase: fields[1].to_owned(),
        source: fields[2].to_owned(),
        order: fields[3].to_owned(),
        params,
    }
}

fn parse_capture(capture: &str) -> Vec<Event> {
    capture
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(parse_event)
        .collect()
}

struct Comparison {
    matched: Vec<Event>,
    omitted: Vec<Event>,
    incomparable: Vec<Event>,
}

fn same_event(candidate: &Event, oracle: &Event, with_params: bool) -> bool {
    candidate.kind == oracle.kind
        && candidate.phase == oracle.phase
        && candidate.source == oracle.source
        && candidate.order == oracle.order
        && (!with_params || candidate.params.iter().all(|(key, value)| oracle.params.get(key) == Some(value)))
}

fn compare(oracle: &[Event], candidate: &[Event], with_params: bool) -> Comparison {
    let kinds: Vec<&str> = oracle.iter().map(|event| event.kind.as_str()).collect();
    let mut comparable = Vec::new();
    let mut incomparable = Vec::new();
    for event in candidate {
        if kinds.contains(&event.kind.as_str()) {
            comparable.push(event);
        } else {
            incomparable.push(event.clone());
        }
    }
    let mut matched = Vec::new();
    let mut omitted = Vec::new();
    let mut at = 0;
    for event in comparable {
        let found = oracle[at..].iter().position(|oracle_event| same_event(event, oracle_event, with_params));
        let Some(offset) = found else {
            panic!("the candidate emitted an event the oracle does not record in this position: {}", event.describe());
        };
        omitted.extend(oracle[at..at + offset].iter().cloned());
        matched.push(event.clone());
        at += offset + 1;
    }
    omitted.extend(oracle[at..].iter().cloned());
    Comparison { matched, omitted, incomparable }
}

fn report(name: &str, comparison: &Comparison, oracle: usize, candidate: usize) {
    let mut omitted: BTreeMap<&str, usize> = BTreeMap::new();
    for event in &comparison.omitted {
        *omitted.entry(event.kind.as_str()).or_default() += 1;
    }
    println!(
        "{name}: {oracle} oracle events, {candidate} emitted, {} matched, {} omitted {}, {} not comparable",
        comparison.matched.len(),
        comparison.omitted.len(),
        format!("{omitted:?}"),
        comparison.incomparable.len()
    );
    for event in &comparison.matched {
        println!("  matched {}", event.describe());
    }
    for event in &comparison.incomparable {
        println!("  not comparable {}", event.describe());
    }
}

fn assert_incomparable(name: &str, comparison: &Comparison, expected: &[&str]) {
    let mut kinds: Vec<&str> = comparison.incomparable.iter().map(|event| event.kind.as_str()).collect();
    kinds.sort_unstable();
    kinds.dedup();
    assert_eq!(kinds, expected, "{name}: the emitted events outside the oracle capture are the named seam gaps");
}

fn assert_case(name: &str, record: &[u8], capture: &str) {
    let decoded = decode(record);
    let request = PreparedRequest::new(&request_info(&decoded)).expect("the oracle request builds");
    let response = decoded.segments.concat();
    let mut relay = spawn_relay(RelayMode::Replay { response, hold_open: decoded.end == 2 });
    let log = NetLog::enabled();
    let fetched = fetch_prepared_logged(relay.address(), Arc::clone(relay.counter()), &request, &log).expect("the assembled fetch completes");
    relay.stop_and_join();
    assert_eq!(fetched.status, 200, "{name}: the replayed response head");

    let oracle = parse_capture(capture);
    let candidate = parse_capture(&log.render().join("\n"));
    let comparison = compare(&oracle, &candidate, true);
    report(name, &comparison, oracle.len(), candidate.len());
    assert_incomparable(name, &comparison, &[]);
    for required in [
        "HTTP_TRANSACTION_SEND_REQUEST_HEADERS",
        "HTTP_TRANSACTION_READ_RESPONSE_HEADERS",
        "HTTP_TRANSACTION_READ_BODY",
        "CONNECT_JOB",
        "SOCKS_CONNECT_JOB_CONNECT",
        "PROXY_RESOLUTION_SERVICE",
    ] {
        assert!(
            comparison.matched.iter().any(|event| event.kind == required),
            "{name}: the comparison reaches {required}"
        );
    }
    let sent = comparison
        .matched
        .iter()
        .find(|event| event.kind == "HTTP_TRANSACTION_SEND_REQUEST_HEADERS")
        .expect("the request head event");
    assert!(sent.params.contains_key("line"), "{name}: the compared request line");
    assert!(sent.params.contains_key("headers.0"), "{name}: the compared request headers");
}

#[test]
fn a_plain_get_publishes_the_oracle_transaction_events() {
    assert_case("seen-url-00", include_bytes!("../data/wire/seen-url-00.request"), include_str!("../data/netlog/seen-url-00.netlog"));
}

#[test]
fn a_body_with_a_cookie_publishes_the_oracle_transaction_events() {
    assert_case("seen-random-280", include_bytes!("../data/wire/seen-random-280.request"), include_str!("../data/netlog/seen-random-280.netlog"));
}

#[test]
fn a_chunked_upload_publishes_the_oracle_transaction_events() {
    assert_case("seen-upload-chunked-04", include_bytes!("../data/wire/seen-upload-chunked-04.request"), include_str!("../data/netlog/seen-upload-chunked-04.netlog"));
}

#[test]
fn an_empty_chunked_upload_publishes_the_oracle_transaction_events() {
    assert_case("seen-upload-chunked-00", include_bytes!("../data/wire/seen-upload-chunked-00.request"), include_str!("../data/netlog/seen-upload-chunked-00.netlog"));
}

#[test]
fn a_cancelled_body_read_leaves_the_oracle_pending_read() {
    let record = include_bytes!("../data/wire/seen-end-length-short-2.request");
    let decoded = decode(record);
    assert_eq!(decoded.end, 2, "{record:?}: the corpus case's server hangs");
    let request = PreparedRequest::new(&request_info(&decoded)).expect("the oracle request builds");
    let response = decoded.segments.concat();
    let mut relay = spawn_relay(RelayMode::Replay { response, hold_open: true });
    let log = NetLog::enabled();
    let cancelled = fetch_prepared_cancelled(relay.address(), Arc::clone(relay.counter()), &request, &log);
    relay.stop_and_join();
    assert_eq!(cancelled.outcome, "canceled", "the fetch is torn down at the declared point");
    assert_eq!(cancelled.body_seen, 5, "the first body chunk arrived before the cancellation");

    let oracle = parse_capture(include_str!("../data/netlog/seen-end-length-short-2.netlog"));
    let candidate = parse_capture(&log.render().join("\n"));
    let comparison = compare(&oracle, &candidate, true);
    report("seen-end-length-short-2", &comparison, oracle.len(), candidate.len());
    assert_incomparable("seen-end-length-short-2", &comparison, &[]);
    for required in [
        "HTTP_TRANSACTION_SEND_REQUEST_HEADERS",
        "HTTP_TRANSACTION_READ_RESPONSE_HEADERS",
        "HTTP_TRANSACTION_READ_BODY",
        "CONNECT_JOB",
        "SOCKS_CONNECT_JOB_CONNECT",
        "PROXY_RESOLUTION_SERVICE",
    ] {
        assert!(
            comparison.matched.iter().any(|event| event.kind == required),
            "the comparison reaches {required}"
        );
    }
    let oracle_last = oracle.last().expect("the oracle cancellation leaves a read outstanding");
    assert_eq!(
        (oracle_last.kind.as_str(), oracle_last.phase.as_str()),
        ("HTTP_TRANSACTION_READ_BODY", "PHASE_BEGIN"),
        "the oracle cancels with a read outstanding"
    );
    let candidate_last = candidate.last().expect("the candidate cancellation leaves a read outstanding");
    assert_eq!(
        (candidate_last.kind.as_str(), candidate_last.phase.as_str()),
        ("HTTP_TRANSACTION_READ_BODY", "PHASE_BEGIN"),
        "the candidate cancels with a read outstanding"
    );
}

const BROWSER_RESPONSE: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 5\r\n\r\nhello";

fn browser_navigation_request(oracle: &[Event]) -> Vec<u8> {
    let sent = oracle.iter().find(|event| event.kind == "HTTP_TRANSACTION_SEND_REQUEST_HEADERS").expect("the browser sends its request");
    let mut request = sent.params["line"].as_bytes().to_vec();
    for index in 0.. {
        let Some(header) = sent.params.get(&format!("headers.{index}")) else { break };
        if header == "Pragma: no-cache" || header == "Cache-Control: no-cache" {
            continue;
        }
        request.extend_from_slice(header.as_bytes());
        request.extend_from_slice(b"\r\n");
    }
    request.extend_from_slice(b"\r\n");
    request
}

#[test]
fn the_frozen_browser_navigation_publishes_the_same_lifecycle() {
    let mut relay = spawn_relay(RelayMode::Replay { response: BROWSER_RESPONSE.to_vec(), hold_open: true });
    let log = NetLog::enabled();
    let fetched = fetch_through_traced(
        relay.address(), Arc::clone(relay.counter()), "http://c01.http1.test/", &log, &Cdp::disabled(),
    ).expect("the assembled fetch completes");
    relay.stop_and_join();
    assert_eq!(fetched.body, b"hello".to_vec());

    let oracle = parse_capture(include_str!("../data/netlog/browser-http1.netlog"));
    assert_eq!(*relay.observations().request_bytes.lock().unwrap(), browser_navigation_request(&oracle));
    let candidate = parse_capture(&log.render().join("\n"));
    let comparison = compare(&oracle, &candidate, false);
    report("browser-http1", &comparison, oracle.len(), candidate.len());
    assert_incomparable("browser-http1", &comparison, &[]);
    for required in ["HTTP_TRANSACTION_SEND_REQUEST_HEADERS", "HTTP_TRANSACTION_READ_RESPONSE_HEADERS", "HTTP_TRANSACTION_READ_BODY", "CONNECT_JOB", "SOCKS_CONNECT_JOB_CONNECT"] {
        assert!(
            comparison.matched.iter().any(|event| event.kind == required),
            "the comparison reaches {required}"
        );
    }
}

const H2_SEAM_GAP: &[&str] = &[
    "CONNECT_JOB",
    "CONNECT_JOB_SET_SOCKET",
    "HTTP_STREAM_JOB_CONTROLLER_PROXY_SERVER_RESOLVED",
    "PROXY_RESOLUTION_SERVICE",
    "PROXY_RESOLUTION_SERVICE_RESOLVED_PROXY_LIST",
    "SOCKS_CONNECT_JOB_CONNECT",
    "SSL_CONNECT",
    "SSL_CONNECT_JOB_CONNECT",
    "SSL_CONNECT_JOB_SSL_CONNECT",
    "TCP_CONNECT_JOB_CONNECT",
    "TCP_CONNECT_JOB_CONNECTOR_CONNECT_COMPLETE",
    "TCP_CONNECT_JOB_CONNECTOR_CONNECT_START",
    "TCP_CONNECT_JOB_CONNECTOR_DONE",
    "TCP_CONNECT_JOB_VERIFY_IP_ENDPOINT_USABLE",
];

const HTTPS_PAGE: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 20\r\nConnection: close\r\n\r\n<!doctype html>ok!!!";

#[test]
fn the_frozen_browser_https_navigation_publishes_the_same_tls_lifecycle() {
    let origin = HttpsOrigin::new(OriginScript::Respond { response: HTTPS_PAGE.to_vec(), closing: Closing::CloseNotify });
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let log = NetLog::enabled();
    let fetched =
        https_fetch_through_logged(relay.address(), Arc::clone(relay.counter()), "https://verified.https.test/", &fixture_tls(), &log);
    relay.stop_and_join();
    assert_eq!(fetched.outcome.expect("the assembled HTTPS fetch completes"), b"<!doctype html>ok!!!".to_vec());

    let oracle = parse_capture(include_str!("../data/netlog/browser-https.netlog"));
    assert_eq!(relay.observations().request.lock().unwrap().as_bytes(), browser_navigation_request(&oracle));
    let candidate = parse_capture(&log.render().join("\n"));
    let comparison = compare(&oracle, &candidate, false);
    report("browser-https", &comparison, oracle.len(), candidate.len());
    assert_incomparable("browser-https", &comparison, &[]);
    for required in [
        "CONNECT_JOB",
        "SSL_CONNECT_JOB_CONNECT",
        "SSL_CONNECT_JOB_SSL_CONNECT",
        "SSL_CONNECT",
        "HTTP_TRANSACTION_SEND_REQUEST_HEADERS",
        "HTTP_TRANSACTION_READ_RESPONSE_HEADERS",
        "HTTP_TRANSACTION_READ_BODY",
    ] {
        assert!(
            comparison.matched.iter().any(|event| event.kind == required),
            "the comparison reaches {required}"
        );
    }
}

#[test]
fn a_rejected_socks_connect_matches_the_frozen_browser() {
    assert_https_failure(
        RelayMode::RejectConnect,
        "https://socks-rejected.https.test/",
        include_str!("../data/netlog/browser-socks-rejected.netlog"),
        "SOCKS_CONNECT_JOB_CONNECT",
    );
}

#[test]
fn a_fatal_tls_alert_matches_the_frozen_browser() {
    let origin = HttpsOrigin::new(OriginScript::Answer(vec![0x15, 0x03, 0x03, 0, 2, 2, 0x32]));
    assert_https_failure(
        RelayMode::Https(origin),
        "https://tls-alert.https.test/",
        include_str!("../data/netlog/browser-tls-alert.netlog"),
        "SSL_CONNECT",
    );
}

fn assert_https_failure(mode: RelayMode, url: &str, capture: &str, failure_event: &str) {
    let mut relay = spawn_relay(mode);
    let log = NetLog::enabled();
    let cdp = Cdp::enabled();
    let fetched = https_fetch_through_traced(relay.address(), Arc::clone(relay.counter()), url, &fixture_tls(), &log, &cdp);
    relay.stop_and_join();
    let error = fetched.outcome.expect_err("the fixture stops the fetch before HTTP");
    let code = error.net_error().expect("the connection failure maps to a Chromium net error");
    let expected = capture.lines().find_map(|line| line.strip_prefix("# error ")).expect("the browser reported a network error");
    assert_eq!(
        cdp.render(),
        [
            format!(r#"{{"kind":"Network.requestWillBeSent","method":"GET","url":"{url}","type":"Document"}}"#),
            format!(r#"{{"kind":"Network.loadingFailed","method":"GET","url":"{url}","type":"Document","errorText":"{expected}","canceled":false}}"#),
        ],
    );
    assert!(!relay.observations().request_seen.load(Ordering::SeqCst));
    assert!(relay.observations().peer_closed.load(Ordering::SeqCst));
    assert!(!relay.observations().timed_out.load(Ordering::SeqCst));
    assert_eq!(relay.counter().active(), 0);

    let oracle = parse_capture(capture);
    let candidate = parse_capture(&log.render().join("\n"));
    let comparison = compare(&oracle, &candidate, true);
    report(url, &comparison, oracle.len(), candidate.len());
    assert_incomparable(url, &comparison, &[]);
    let code = code.to_string();
    for kind in [failure_event, "SSL_CONNECT_JOB_CONNECT"] {
        let failed = |event: &Event| {
            event.kind == kind && event.phase == "PHASE_END" && event.params.get("net_error") == Some(&code)
        };
        assert_eq!(
            comparison.matched.iter().filter(|event| failed(event)).count(),
            oracle.iter().filter(|event| failed(event)).count(),
            "{url}: {kind} failure count"
        );
        assert!(comparison.matched.iter().any(failed), "{url}: {kind} records the typed failure");
    }
    assert!(!candidate.iter().any(|event| event.kind.starts_with("HTTP_TRANSACTION")));
}

#[test]
fn the_h2_witness_publishes_the_oracle_session_events() {
    let mut origin = HttpsOrigin::new(OriginScript::H2Respond { body: Vec::new(), closing: Closing::CloseNotify });
    origin.alpn = vec![b"h2".to_vec()];
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let log = NetLog::enabled();
    let fetched = https_fetch_through_logged(relay.address(), Arc::clone(relay.counter()), HTTPS_URL, &fixture_tls(), &log);
    relay.stop_and_join();
    assert_eq!(fetched.outcome.expect("the assembled HTTP/2 fetch completes"), Vec::<u8>::new());

    let oracle = parse_capture(include_str!("../data/netlog/h2-witness.netlog"));
    let candidate = parse_capture(&log.render().join("\n"));
    let comparison = compare(&oracle, &candidate, true);
    report("h2-witness", &comparison, oracle.len(), candidate.len());
    assert_incomparable("h2-witness", &comparison, H2_SEAM_GAP);
    for required in [
        "HTTP2_SESSION",
        "HTTP2_SESSION_INITIALIZED",
        "HTTP2_SESSION_SEND_SETTINGS",
        "HTTP2_SESSION_UPDATE_RECV_WINDOW",
        "HTTP2_SESSION_SEND_WINDOW_UPDATE",
        "HTTP_TRANSACTION_HTTP2_SEND_REQUEST_HEADERS",
        "HTTP2_SESSION_SEND_HEADERS",
        "HTTP2_SESSION_RECV_SETTINGS",
        "HTTP2_SESSION_SEND_SETTINGS_ACK",
        "HTTP2_SESSION_RECV_HEADERS",
        "HTTP2_SESSION_CLOSE",
    ] {
        assert!(
            comparison.matched.iter().any(|event| event.kind == required),
            "the comparison reaches {required}"
        );
    }
    for kind in ["HTTP_TRANSACTION_HTTP2_SEND_REQUEST_HEADERS", "HTTP2_SESSION_SEND_HEADERS"] {
        let event = comparison.matched.iter().find(|event| event.kind == kind).expect("the compared request header event");
        let headers: Vec<&str> = event
            .params
            .iter()
            .filter(|(key, _)| key.starts_with("headers."))
            .map(|(_, value)| value.as_str())
            .collect();
        assert_eq!(
            headers,
            [":method: GET", ":authority: verified.https.test", ":scheme: https", ":path: /witness", "user-agent: manganese-assembly-witness/1", "accept: */*"],
            "{kind}: the request header list in wire order"
        );
    }
}
