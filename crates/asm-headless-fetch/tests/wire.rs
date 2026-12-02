use asm_headless_fetch::{fetch_prepared};
use asm_headless_fetch::test_support::{spawn_relay, RelayMode};
use http1::client::PreparedRequest;
use http1::request::{CacheLoad, RequestInfo, UploadBody};
use http1::request_url::RequestUrl;
use std::sync::Arc;

const RESPONSE: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
const SOCKS_DOMAIN_ADDRESS: u8 = 3;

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
    for _ in 0..count {
        assert!(!cursor.long().is_empty(), "a server segment");
    }
    cursor.u8();
    assert!(cursor.0.is_empty(), "the record has no trailing bytes");
    Record { url, method, cache_load, upload, headers, referrer, user_agent, accept_language, cookie_line }
}

fn oracle_sent(oracle: &[u8]) -> Vec<Vec<u8>> {
    let mut rest = oracle;
    let mut sent = Vec::new();
    while let Some(after) = rest.strip_prefix(b"sent ") {
        let newline = after.iter().position(|byte| *byte == b'\n').expect("a sent length line");
        let length: usize = std::str::from_utf8(&after[..newline]).expect("an ASCII length").parse().expect("a length");
        let body = &after[newline + 1..];
        sent.push(body[..length].to_vec());
        rest = &body[length + 1..];
    }
    sent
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

fn assert_wire_case(name: &str, record: &[u8], oracle: &[u8]) {
    let decoded = decode(record);
    let request = PreparedRequest::new(&request_info(&decoded)).expect("the oracle request builds");
    let destination = request.destination();
    let mut relay = spawn_relay(RelayMode::Capture { response: RESPONSE.to_vec() });
    let fetched = fetch_prepared(relay.address(), Arc::clone(relay.counter()), &request).expect("the assembled fetch completes");
    let observations = relay.observations();

    let expected = oracle_sent(oracle);
    assert_eq!(expected.len(), 1, "{name}: the oracle recorded one connection");
    let captured = observations.request_bytes.lock().expect("request bytes lock").clone();
    assert_eq!(captured, expected[0], "{name}: the relay receives the oracle's request bytes");
    assert_eq!(
        *observations.connect_target.lock().expect("target lock"),
        format!("{}:{}", destination.host(), destination.port()),
        "{name}: the relay is asked for the request's destination"
    );
    assert_eq!(
        *observations.connect_address_type.lock().expect("address type lock"),
        Some(SOCKS_DOMAIN_ADDRESS),
        "{name}: the destination is a SOCKS domain name"
    );
    assert_eq!(fetched.status, 200, "{name}: the response head");
    assert_eq!(fetched.body, b"ok".to_vec(), "{name}: the response body");
    relay.stop_and_join();
}

#[test]
fn a_plain_get_matches_the_oracle_request_bytes() {
    assert_wire_case(
        "seen-url-00",
        include_bytes!("../data/wire/seen-url-00.request"),
        include_bytes!("../data/wire/seen-url-00.oracle"),
    );
}

#[test]
fn a_body_with_a_cookie_and_referrer_matches_the_oracle_request_bytes() {
    assert_wire_case(
        "seen-random-280",
        include_bytes!("../data/wire/seen-random-280.request"),
        include_bytes!("../data/wire/seen-random-280.oracle"),
    );
}

#[test]
fn a_chunked_upload_matches_the_oracle_request_bytes() {
    assert_wire_case(
        "seen-upload-chunked-04",
        include_bytes!("../data/wire/seen-upload-chunked-04.request"),
        include_bytes!("../data/wire/seen-upload-chunked-04.oracle"),
    );
}

#[test]
fn an_empty_chunked_upload_matches_the_oracle_request_bytes() {
    assert_wire_case(
        "seen-upload-chunked-00",
        include_bytes!("../data/wire/seen-upload-chunked-00.request"),
        include_bytes!("../data/wire/seen-upload-chunked-00.oracle"),
    );
}
