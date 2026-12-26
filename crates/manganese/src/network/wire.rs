use std::io;
use std::os::fd::AsFd;

use http1::http_util::{is_valid_header_name, is_valid_header_value};
use http1::request::CacheLoad;
use http1::response_headers::HttpResponseHeaders;
use web_protocol::{MAX_PATH, MAX_RESOURCE};

use super::{AgentHeaders, Kind, Request, Response, cache::Validators};
use crate::packet;

pub(super) const HEAD: usize = 256 << 10;
const CERTIFICATES: usize = 1 << 20;
const CHAIN: usize = 32;
pub(super) const MAX_REPLY: usize = MAX_RESOURCE + HEAD + CERTIFICATES + 16;
pub(super) const COOKIE: usize = 64 << 10;
const REQUEST: usize = MAX_PATH * 2 + COOKIE + Validators::MAX_ETAG + Validators::MAX_MODIFIED
    + AgentHeaders::MAX_AGENT + AgentHeaders::MAX_LANGUAGE + 29;
const REQUEST_TAG: u8 = 0x80;
const CANCEL: u8 = REQUEST_TAG | 5;
const VERSION: &[u8; 3] = b"MN\x09";

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct Turn(u8);

impl Turn {
    pub(super) const FIRST: Self = Self(1);
    const LAST: u8 = 32;

    pub(super) fn next(self) -> Option<Self> {
        (self.0 < Self::LAST).then(|| Self(self.0 + 1))
    }
}

fn invalid() -> io::Error { io::Error::new(io::ErrorKind::InvalidData, "invalid network message") }

fn send(socket: &impl AsFd, turn: Turn, code: u8, body: &[u8]) -> io::Result<()> {
    let mut packet = [0; 9];
    packet[..3].copy_from_slice(VERSION);
    packet[3] = code;
    packet[4..8].copy_from_slice(&u32::try_from(body.len()).map_err(|_| invalid())?.to_le_bytes());
    packet[8] = turn.0;
    packet::send(socket, &packet, Some(body.len()), Some(body))
}

fn receive(socket: &impl AsFd, limit: usize) -> io::Result<(Turn, u8, Vec<u8>)> {
    let mut packet = [0; web_protocol::MAX_PACKET];
    let (n, handle) = packet::receive(socket, &mut packet)?;
    if n != 9 || &packet[..3] != VERSION || !(1..=Turn::LAST).contains(&packet[8]) { return Err(invalid()); }
    let size = u32::from_le_bytes(packet[4..8].try_into().unwrap()) as usize;
    if size > limit { return Err(invalid()); }
    Ok((Turn(packet[8]), packet[3], packet::read_attachment(handle, Some(size))?.ok_or_else(invalid)?))
}

fn put(buffer: &mut Vec<u8>, value: &[u8]) -> io::Result<()> {
    buffer.extend_from_slice(&u32::try_from(value.len()).map_err(|_| invalid())?.to_le_bytes());
    buffer.extend_from_slice(value);
    Ok(())
}

fn take<'a>(cursor: &mut &'a [u8], limit: usize) -> io::Result<&'a [u8]> {
    let size = u32::from_le_bytes(cursor.split_off(..4).ok_or_else(invalid)?.try_into().unwrap()) as usize;
    if size > limit { return Err(invalid()); }
    cursor.split_off(..size).ok_or_else(invalid)
}

pub(super) fn start(socket: &impl AsFd, turn: Turn, request: &Request) -> io::Result<()> {
    if request.url.len() > MAX_PATH || request.referer.len() > MAX_PATH
        || request.cache_load == CacheLoad::BypassCache && request.validators.present()
        || request.cookie.len() > COOKIE || !is_valid_header_value(request.cookie.as_bytes()) {
        return Err(invalid());
    }
    let mut data = vec![match request.cache_load {
        CacheLoad::Normal => 0, CacheLoad::ValidateCache => 1, CacheLoad::BypassCache => 2,
    }];
    put(&mut data, request.url.as_bytes())?;
    put(&mut data, request.referer.as_bytes())?;
    put(&mut data, request.cookie.as_bytes())?;
    for (_, value) in request.validators.fields() { put(&mut data, value)?; }
    for value in request.agent.overrides() { put(&mut data, value)?; }
    let code = match request.kind { Kind::Document => 1, Kind::Script => 2, Kind::Style => 3, Kind::Xhr => 4 };
    send(socket, turn, REQUEST_TAG | code, &data)
}

pub(super) enum Command {
    Open(Turn, Request),
    Cancel(Turn),
}

pub(super) fn cancel(socket: &impl AsFd, turn: Turn) -> io::Result<()> {
    if turn == Turn::FIRST { return Err(invalid()); }
    send(socket, turn, CANCEL, &[])
}

pub(super) fn request(socket: &impl AsFd, turn: Turn) -> io::Result<Request> {
    match command(socket)? {
        Command::Open(actual, request) if actual == turn => Ok(request),
        _ => Err(invalid()),
    }
}

pub(super) fn command(socket: &impl AsFd) -> io::Result<Command> {
    let (turn, code, data) = receive(socket, REQUEST)?;
    if code == CANCEL {
        if turn == Turn::FIRST || !data.is_empty() { return Err(invalid()); }
        return Ok(Command::Cancel(turn));
    }
    parse_request(code, &data).map(|request| Command::Open(turn, request))
}

fn parse_request(code: u8, data: &[u8]) -> io::Result<Request> {
    let kind = match code ^ REQUEST_TAG {
        1 => Kind::Document,
        2 => Kind::Script,
        3 => Kind::Style,
        4 => Kind::Xhr,
        _ => return Err(invalid()),
    };
    let (load, mut fields) = data.split_first().ok_or_else(invalid)?;
    let cache_load = match load {
        0 => CacheLoad::Normal, 1 => CacheLoad::ValidateCache, 2 => CacheLoad::BypassCache, _ => return Err(invalid()),
    };
    let url = str::from_utf8(take(&mut fields, MAX_PATH)?).map_err(|_| invalid())?.to_owned();
    let referer = str::from_utf8(take(&mut fields, MAX_PATH)?).map_err(|_| invalid())?.to_owned();
    let cookie = str::from_utf8(take(&mut fields, COOKIE)?).map_err(|_| invalid())?.to_owned();
    let etag = take(&mut fields, Validators::MAX_ETAG)?;
    let modified = take(&mut fields, Validators::MAX_MODIFIED)?;
    let validators = Validators::new(etag, modified).ok_or_else(invalid)?;
    let agent = str::from_utf8(take(&mut fields, AgentHeaders::MAX_AGENT)?).map_err(|_| invalid())?;
    let language = str::from_utf8(take(&mut fields, AgentHeaders::MAX_LANGUAGE)?).map_err(|_| invalid())?;
    let agent = AgentHeaders::new(agent, language).map_err(|_| invalid())?;
    if cache_load == CacheLoad::BypassCache && validators.present() || !fields.is_empty()
        || !is_valid_header_value(referer.as_bytes()) || !is_valid_header_value(cookie.as_bytes()) {
        return Err(invalid());
    }
    Ok(Request { kind, url, referer, cookie, cache_load, validators, agent })
}

fn headers(head: &HttpResponseHeaders) -> io::Result<Vec<u8>> {
    let mut bytes = head.status_line().to_vec();
    bytes.push(0);
    for (key, value) in head.header_lines() {
        if !is_valid_header_name(key) || !is_valid_header_value(value) { return Err(invalid()); }
        bytes.extend_from_slice(key);
        bytes.extend_from_slice(b": ");
        bytes.extend_from_slice(value);
        bytes.push(0);
    }
    bytes.push(0);
    if bytes.len() > HEAD { return Err(invalid()); }
    Ok(bytes)
}

pub(super) fn driver_failed(socket: &impl AsFd, turn: Turn) -> io::Result<()> {
    if turn == Turn::FIRST { return Err(invalid()); }
    send(socket, turn, 11, &[])
}

pub(super) fn finish(socket: &impl AsFd, turn: Turn, result: io::Result<Response>) -> io::Result<()> {
    let response = match result {
        Ok(response) => response,
        Err(error) => {
            if let Some(tls_client::TlsFailure::Certificate(failure)) =
                error.get_ref().and_then(|error| error.downcast_ref::<tls_client::TlsFailure>()) {
                return send(socket, turn, 8, &failure.net_error.to_le_bytes());
            }
            return send(socket, turn, match error.kind() {
                io::ErrorKind::NotConnected if turn != Turn::FIRST => 10,
                io::ErrorKind::PermissionDenied => 5,
                io::ErrorKind::FileTooLarge => 6,
                _ if error.get_ref().is_some_and(|cause| cause.is::<http_content_decoding::DecodeError>()) => 9,
                _ => 7,
            }, &[]);
        }
    };
    let mut data = Vec::new();
    put(&mut data, &headers(&response.head)?)?;
    let mut chain = Vec::new();
    if response.certificates.len() > CHAIN { return Err(invalid()); }
    for der in &response.certificates {
        put(&mut chain, der)?;
        if der.is_empty() || chain.len() > CERTIFICATES { return Err(invalid()); }
    }
    put(&mut data, &chain)?;
    let length = u32::try_from(response.encoded_len).map_err(|_| invalid())?;
    data.extend_from_slice(&length.to_le_bytes());
    data.extend_from_slice(&response.body);
    if data.len() > MAX_REPLY { return Err(invalid()); }
    send(socket, turn, 4, &data)
}

pub(super) struct Reply {
    pub turn: Turn,
    code: u8,
    bytes: Vec<u8>,
}

pub(super) fn incoming(socket: &impl AsFd) -> io::Result<Reply> {
    let (turn, code, bytes) = receive(socket, MAX_REPLY)?;
    Ok(Reply { turn, code, bytes })
}

pub(super) fn response(socket: &impl AsFd, turn: Turn, kind: Kind, secure: bool) -> io::Result<Response> {
    let reply = incoming(socket)?;
    if reply.turn != turn { return Err(invalid()); }
    reply.decode(kind, secure)?
}

impl Reply {
    // Only a validated failure belongs to an individual stream. An
    // invalid envelope or response makes the worker unusable.
    pub(super) fn decode(self, kind: Kind, secure: bool) -> io::Result<io::Result<Response>> {
        let Reply { turn, code, bytes } = self;
        let error = match (code, bytes.is_empty()) {
            (4, false) => return decode_response(turn, &bytes, kind, secure).map(Ok),
            (10, true) if secure && turn != Turn::FIRST => io::ErrorKind::NotConnected.into(),
            (11, true) if secure && turn != Turn::FIRST => io::Error::new(io::ErrorKind::BrokenPipe, "net::ERR_INVALID_RESPONSE"),
            (5, true) => io::Error::new(io::ErrorKind::PermissionDenied, "net::ERR_SSL_PROTOCOL_ERROR"),
            (6, true) => io::Error::new(io::ErrorKind::FileTooLarge, "net::ERR_FILE_TOO_BIG"),
            (9, true) => io::Error::new(io::ErrorKind::InvalidData, "net::ERR_CONTENT_DECODING_FAILED"),
            (7, true) => io::Error::other("net::ERR_INVALID_RESPONSE"),
            (8, false) if secure && turn == Turn::FIRST => {
                let code = i32::from_le_bytes(bytes.try_into().map_err(|_| invalid())?);
                let name = tls_client::certificate_error_name(code).filter(|_| code < 0).ok_or_else(invalid)?;
                io::Error::new(io::ErrorKind::PermissionDenied, format!("net::{name}"))
            }
            _ => return Err(invalid()),
        };
        Ok(Err(error))
    }
}

fn decode_response(turn: Turn, mut data: &[u8], kind: Kind, secure: bool) -> io::Result<Response> {
    let raw = take(&mut data, HEAD)?;
    let head = HttpResponseHeaders::from_mojo(raw).ok_or_else(invalid)?;
    if !(200..=599).contains(&head.response_code()) || headers(&head)? != raw
        || (head.version().major == 2 && !secure) || (turn != Turn::FIRST && head.version().major != 2) { return Err(invalid()); }
    let mut chain = take(&mut data, CERTIFICATES)?;
    let prefix = data.split_off(..4).ok_or_else(invalid)?;
    let encoded_len = u32::from_le_bytes(prefix.try_into().unwrap()) as usize;
    if secure == chain.is_empty() || data.len() > kind.limit() || encoded_len > kind.limit() {
        return Err(invalid());
    }
    if head.version().major == 2 { super::h2::validate(&head, encoded_len)?; }
    if head.response_code() == 304 || http1::redirect::is_redirect_status(head.response_code()) {
        if encoded_len != 0 || !data.is_empty() { return Err(invalid()); }
    } else if super::codings(&head)?.is_empty() && encoded_len != data.len() {
        return Err(invalid());
    }
    let mut certificates = Vec::new();
    while !chain.is_empty() {
        let der = take(&mut chain, CERTIFICATES)?;
        if certificates.len() >= CHAIN || der.is_empty() { return Err(invalid()); }
        certificates.push(der.to_vec());
    }
    Ok(Response { head, certificates, encoded_len, body: data.to_vec() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::OwnedFd;
    use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair};

    fn sockets() -> (OwnedFd, OwnedFd) {
        socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap()
    }

    #[test]
    fn request_binds_a_single_bounded_cookie_field() {
        let (a, b) = sockets();
        let mut outgoing = Request {
            kind: Kind::Xhr, agent: AgentHeaders::new("Example/1", "fr,en;q=0.9").unwrap(),
            cache_load: CacheLoad::Normal, url: "https://example.test/stock".into(),
            validators: Validators::default(),
            referer: "https://example.test/menu".into(), cookie: "x".repeat(COOKIE),
        };
        start(&a, Turn::FIRST, &outgoing).unwrap();
        let decoded = request(&b, Turn::FIRST).unwrap();
        assert_eq!(decoded.kind, outgoing.kind);
        assert_eq!(decoded.cookie, outgoing.cookie);
        assert!(decoded.agent == outgoing.agent);
        assert_eq!(decoded.cache_load, CacheLoad::Normal);
        for mode in [CacheLoad::ValidateCache, CacheLoad::BypassCache] {
            outgoing.cache_load = mode;
            start(&a, Turn::FIRST, &outgoing).unwrap();
            assert_eq!(request(&b, Turn::FIRST).unwrap().cache_load, mode);
        }
        let mut invalid_mode = vec![3];
        for field in [outgoing.url.as_bytes(), b"", b"", b"", b"", b"", b""] { put(&mut invalid_mode, field).unwrap(); }
        send(&a, Turn::FIRST, REQUEST_TAG | 4, &invalid_mode).unwrap();
        assert!(request(&b, Turn::FIRST).is_err());
        assert_eq!(decoded.referer, outgoing.referer);
        start(&a, Turn::FIRST, &outgoing).unwrap();
        assert!(response(&b, Turn::FIRST, Kind::Xhr, false).is_err());
        for field in [vec![b'a'; COOKIE + 1], b"x=y\r\nInjected: foo".to_vec(), vec![0], vec![255]] {
            let mut data = vec![0];
            put(&mut data, outgoing.url.as_bytes()).unwrap();
            put(&mut data, outgoing.referer.as_bytes()).unwrap();
            put(&mut data, &field).unwrap();
            for _ in 0..4 { put(&mut data, b"").unwrap(); }
            send(&a, Turn::FIRST, REQUEST_TAG | 4, &data).unwrap();
            assert!(request(&b, Turn::FIRST).is_err());
            if let Ok(cookie) = String::from_utf8(field) {
                outgoing.cookie = cookie;
                assert!(start(&a, Turn::FIRST, &outgoing).is_err());
            }
        }
    }

    #[test]
    fn overrides_are_independently_bounded_and_validated_in_the_worker() {
        let (a, b) = sockets();
        let url = b"https://test.invalid/".as_slice();
        let longest_agent = "a".repeat(AgentHeaders::MAX_AGENT);
        let longest_language = "l".repeat(AgentHeaders::MAX_LANGUAGE);
        for (agent, language, valid) in [
            (b"".as_slice(), b"".as_slice(), true),
            (longest_agent.as_bytes(), longest_language.as_bytes(), true),
            (format!("{longest_agent}a").as_bytes(), b"", false),
            (b"", format!("{longest_language}a").as_bytes(), false),
            (b"example\x7f", b"en", false),
            (b"example\r\nAnother: true", b"", false),
            (b"\xff", b"en", false),
            (b" ", b"en", false),
            (b"", b"\0", false),
            (b"", b"fr\n", false),
        ] {
            let mut bytes = vec![0];
            for field in [url, b"", b"", b"", b"", agent, language] { put(&mut bytes, field).unwrap(); }
            send(&a, Turn::FIRST, REQUEST_TAG | 1, &bytes).unwrap();
            let decoded = request(&b, Turn::FIRST);
            assert_eq!(decoded.is_ok(), valid);
            if valid { assert_eq!(decoded.unwrap().agent.overrides(), [agent, language]); }
        }
    }

    #[test]
    fn validators_cross_only_the_matching_request_mode() {
        let (a, b) = sockets();
        let date = b"Mon, 01 Jan 2024 12:30:00 GMT";
        let mut outgoing = Request {
            kind: Kind::Document, agent: Default::default(), url: "https://test.invalid/".into(), referer: String::new(),
            cookie: String::new(), cache_load: CacheLoad::ValidateCache,
            validators: Validators::new(b"W/\"a,b\"", date).unwrap(),
        };
        start(&a, Turn::FIRST, &outgoing).unwrap();
        assert!(request(&b, Turn::FIRST).unwrap().validators == outgoing.validators);
        outgoing.cache_load = CacheLoad::BypassCache;
        assert!(start(&a, Turn::FIRST, &outgoing).is_err());
        for (mode, etag, modified) in [
            (0, b"*".as_slice(), b"".as_slice()),
            (0, b"\"ok\"\r\nOther: 1", b""),
            (0, b"\"a\", \"b\"", b""),
            (1, b"\"ok\"", b"tomorrow"),
            (0, b"", b"Mon, 01 Jan 2024 12:30:00 GMT\r\n"),
            (2, b"W/\"ok\"", date),
        ] {
            let mut bytes = vec![mode];
            for field in [outgoing.url.as_bytes(), b"", b"", etag, modified, b"", b""] { put(&mut bytes, field).unwrap(); }
            send(&a, Turn::FIRST, REQUEST_TAG | 1, &bytes).unwrap();
            assert!(request(&b, Turn::FIRST).is_err(), "mode={mode}, etag={etag:?}, date={modified:?}");
        }
        assert!(Validators::new(format!("\"{}\"", "a".repeat(Validators::MAX_ETAG)).as_bytes(), date).is_none());
    }

    #[test]
    fn not_modified_describes_the_saved_body_but_cannot_carry_bytes() {
        let (a, b) = sockets();
        for (version, secure) in [("HTTP/1.1", false), ("HTTP/2.0", true)] {
            for (encoded_len, body) in [(0, b"".as_slice()), (1, b""), (0, b"a"), (1, b"a")] {
                let raw = format!("{version} 304\0content-length: 8192\0content-encoding: gzip\0\0");
                let head = HttpResponseHeaders::from_mojo(raw.as_bytes()).unwrap();
                let certificates = if secure { vec![vec![1]] } else { Vec::new() };
                finish(&a, Turn::FIRST, Ok(Response { head, certificates, encoded_len, body: body.to_vec() })).unwrap();
                assert_eq!(response(&b, Turn::FIRST, Kind::Document, secure).is_ok(), encoded_len == 0 && body.is_empty(),
                    "{version} length {encoded_len} body {body:?}");
            }
        }
    }

    #[test]
    fn sealed_reply_preserves_duplicate_cookie_headers_and_certificates() {
        let (a, b) = sockets();
        let head = HttpResponseHeaders::try_to_create(
            b"HTTP/1.1 200 OK\r\nSet-Cookie: a=1\r\nSet-Cookie: b=2\r\nContent-Type: text/html\r\n\r\n"
        ).unwrap();
        let certificates = vec![vec![3; 4], vec![5; 300]];
        finish(&a, Turn::FIRST, Ok(Response { head, encoded_len: 4, body: b"page".to_vec(), certificates: certificates.clone() })).unwrap();
        let received = response(&b, Turn::FIRST, Kind::Document, true).unwrap();
        assert_eq!(received.certificates, certificates);
        assert_eq!(received.body, b"page");
        assert_eq!(received.encoded_len, 4);
        let entries: Vec<_> = received.head.enumerate_header(b"Set-Cookie").collect();
        assert_eq!(entries, [b"a=1", b"b=2"]);
    }

    #[test]
    fn cancellation_requires_an_empty_later_request() {
        let (a, b) = sockets();
        let next = Turn::FIRST.next().unwrap();
        assert!(cancel(&a, Turn::FIRST).is_err());
        for (turn, body) in [(Turn::FIRST, b"".as_slice()), (next, b"x")] {
            send(&a, turn, CANCEL, body).unwrap();
            assert!(command(&b).is_err());
        }
        cancel(&a, next).unwrap();
        assert!(matches!(command(&b), Ok(Command::Cancel(turn)) if turn == next));
        cancel(&a, next).unwrap();
        assert!(response(&b, next, Kind::Xhr, true).is_err());
        cancel(&a, next).unwrap();
        assert!(request(&b, next).is_err());
    }

    #[test]
    fn later_exchanges_require_both_their_own_turn_and_http2() {
        let (a, b) = sockets();
        let first = Turn::FIRST;
        let next = first.next().unwrap();
        let mut turn = first;
        for _ in 1..32 { turn = turn.next().unwrap(); }
        assert_eq!(turn.next(), None);
        let request_data = Request {
            agent: Default::default(), kind: Kind::Xhr, url: "https://example.test/".into(), referer: String::new(), cookie: String::new(),
            cache_load: CacheLoad::Normal, validators: Default::default(),
        };
        start(&a, first, &request_data).unwrap();
        assert!(request(&b, next).is_err());
        for (number, version, accepted) in [(first, "2.0", false), (next, "1.1", false), (next, "2.0", true)] {
            let head = HttpResponseHeaders::from_mojo(format!("HTTP/{version} 200 OK\0\0").as_bytes()).unwrap();
            let certificates = vec![vec![1]];
            finish(&a, number, Ok(Response { head, certificates, encoded_len: 0, body: Vec::new() })).unwrap();
            assert_eq!(response(&b, next, Kind::Xhr, true).is_ok(), accepted);
        }
        for (number, secure) in [(first, true), (next, false), (next, true)] {
            send(&a, number, 10, &[]).unwrap();
            let error = response(&b, number, Kind::Xhr, secure).err().unwrap();
            assert_eq!(error.kind() == io::ErrorKind::NotConnected, number == next && secure);
            send(&a, number, 11, &[]).unwrap();
            let error = response(&b, number, Kind::Xhr, secure).err().unwrap();
            assert_eq!(error.kind() == io::ErrorKind::BrokenPipe, number == next && secure);
        }
    }

    #[test]
    fn no_mixed_direction_or_unbound_authority() {
        let (a, b) = sockets();
        let mut data = Vec::new();
        put(&mut data, b"HTTP/1.1 200 OK\0\0").unwrap();
        put(&mut data, b"").unwrap();
        data.extend_from_slice(&0u32.to_le_bytes());
        send(&a, Turn::FIRST, 4, &data).unwrap();
        assert!(response(&b, Turn::FIRST, Kind::Document, true).is_err());
        send(&a, Turn::FIRST, 4, &data).unwrap();
        assert!(request(&b, Turn::FIRST).is_err());
        send(&a, Turn::FIRST, 4, &data).unwrap();
        assert!(response(&b, Turn::FIRST, Kind::Style, false).unwrap().body.is_empty());
        data.resize(data.len() + web_protocol::MAX_HTML + 1, b'.');
        send(&a, Turn::FIRST, 4, &data).unwrap();
        assert!(response(&b, Turn::FIRST, Kind::Document, false).is_err());
        send(&a, Turn::FIRST, 5, b"junk").unwrap();
        let error = response(&b, Turn::FIRST, Kind::Document, true).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        for code in [0i32, -1, -3, -200] {
            send(&a, Turn::FIRST, 8, &code.to_le_bytes()).unwrap();
            let error = response(&b, Turn::FIRST, Kind::Document, false).err().unwrap();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        }
    }

    #[test]
    fn h2_responses_require_a_secure_transport_and_consistent_fields() {
        let (a, b) = sockets();
        for (secure, field) in [
            (false, "content-length: 4"), (true, "content-length: 2"), (true, "content-length: +4"),
            (true, "connection: close"), (true, "Header: value"), (true, "transfer-encoding: chunked"),
        ] {
            let bytes = format!("HTTP/2.0 200\0{field}\0\0");
            let head = HttpResponseHeaders::from_mojo(bytes.as_bytes()).unwrap();
            let certificates = if secure { vec![vec![1]] } else { Vec::new() };
            finish(&a, Turn::FIRST, Ok(Response { head, certificates, encoded_len: 4, body: b"page".to_vec() })).unwrap();
            assert!(response(&b, Turn::FIRST, Kind::Document, secure).is_err(), "accepted {field}");
        }
    }

    #[test]
    fn response_lengths_must_match_the_delivered_representation() {
        let (a, b) = sockets();
        for (headers, length) in [
            (b"HTTP/1.1 200 OK\0\0".as_slice(), 7),
            (b"HTTP/1.1 200 OK\0Content-Encoding: gzip\0\0", web_protocol::MAX_HTML as u32 + 1),
            (b"HTTP/1.1 200 OK\0Content-Encoding: unknown\0\0", 1),
            (b"HTTP/1.1 302 Found\0Location: /\0\0", 1),
        ] {
            let mut data = Vec::new();
            put(&mut data, headers).unwrap();
            put(&mut data, b"").unwrap();
            data.extend_from_slice(&length.to_le_bytes());
            data.push(b'a');
            send(&a, Turn::FIRST, 4, &data).unwrap();
            assert!(response(&b, Turn::FIRST, Kind::Document, false).is_err());
        }
    }

    #[test]
    fn corrupt_envelopes_lengths_and_chains_are_rejected() {
        let (a, b) = sockets();
        for head in [b"\0x\0".as_slice(), b"HTTP/1.1 100 Continue\0\0", b"HTTP/1.1 200 OK\0Bad: value\nX\0\0",
            b"HTTP/1.1 200 OK\0Name\0\0"] {
            let mut data = Vec::new();
            put(&mut data, head).unwrap();
            put(&mut data, &[]).unwrap();
            send(&a, Turn::FIRST, 4, &data).unwrap();
            assert!(response(&b, Turn::FIRST, Kind::Document, false).is_err());
        }
        for chain in [b"\x04\0\0\0x".as_slice(), &[0; 4], &[255; 4]] {
            let mut data = Vec::new();
            put(&mut data, b"HTTP/1.1 200 OK\0\0").unwrap();
            put(&mut data, chain).unwrap();
            data.extend_from_slice(&0u32.to_le_bytes());
            send(&a, Turn::FIRST, 4, &data).unwrap();
            assert!(response(&b, Turn::FIRST, Kind::Document, true).is_err());
        }
        for packet in [b"MN\x01\x04\x00".as_slice(), b"MN\x01\x04\xff\xff\xff\xff",
            b"MN\x01\x04\x00\x00\x00\x00", b"MN\x02\x04\x00\x00\x00\x00"] {
            packet::send(&a, packet, None, None).unwrap();
            assert!(receive(&b, MAX_REPLY).is_err());
        }
    }
}
