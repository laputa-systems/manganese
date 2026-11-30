//! Chromium 156's client WebSocket opening handshake and channel behavior over
//! a caller-dialed stream.
//!
//! The handshake follows `net::WebSocketStream::CreateAndConnectStream` and
//! `net::WebSocketBasicHandshakeStream`; the stream-side behavior follows
//! `net::WebSocketBasicStream` and `net::WebSocketChannel`. Framing and masking
//! are Smolith's `laputa-fastwebsockets-futures-lite`.
//!
//! [`execute`] is the box adapter: it decodes one MGB1 record, opens the
//! channel over a scripted caller-dialed stream, and returns the canonical
//! transcript. [`decode`] reads the record layout and [`accept_key`] is the RFC
//! 6455 accept relationship the handshake checks.

use std::cell::RefCell;
use std::fmt::Write as _;
use std::io;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use fastwebsockets::{Frame, OpCode, Payload, Role, WebSocketRead, WebSocketWrite, after_handshake_split};
use futures_lite::io::{AsyncRead, AsyncWrite};
use sha1::{Digest, Sha1};

pub const APPLIANCE_USER_AGENT: &str = "Manganese/1.0";
pub const ACCEPT_PLACEHOLDER: &[u8] = b"@ACCEPT@";
const MAX_SEGMENT: usize = 16384;
const HANDSHAKE_GUID: &[u8] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum End {
    Close,
    Reset,
    Hang,
}

#[derive(Clone, Debug)]
pub enum Action {
    Send { fin: bool, opcode: u8, payload: Vec<u8> },
    Close { code: u16, reason: Vec<u8> },
}

#[derive(Clone, Debug)]
pub struct Record {
    pub url: Vec<u8>,
    pub origin: Vec<u8>,
    pub user_agent: Vec<u8>,
    pub accept_language: Vec<u8>,
    pub subprotocols: Vec<Vec<u8>>,
    pub headers: Vec<(Vec<u8>, Vec<u8>)>,
    pub segments: Vec<Vec<u8>>,
    pub end: End,
    pub actions: Vec<Action>,
    pub backpressure: bool,
}

struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take(&mut self, size: usize) -> Option<&'a [u8]> {
        if self.0.len() < size {
            return None;
        }
        let (head, rest) = self.0.split_at(size);
        self.0 = rest;
        Some(head)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|bytes| bytes[0])
    }
    fn u16(&mut self) -> Option<usize> {
        self.take(2).map(|bytes| usize::from(u16::from_be_bytes([bytes[0], bytes[1]])))
    }
    fn u32(&mut self) -> Option<usize> {
        self.take(4).map(|bytes| u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize)
    }
    fn short(&mut self) -> Option<Vec<u8>> {
        let size = self.u16()?;
        self.take(size).map(<[u8]>::to_vec)
    }
    fn long(&mut self) -> Option<Vec<u8>> {
        let size = self.u32()?;
        self.take(size).map(<[u8]>::to_vec)
    }
}

/// Decodes one MGB1 record. Returns `None` for a record outside the layout.
pub fn decode(input: &[u8]) -> Option<Record> {
    let mut cursor = Cursor(input);
    if cursor.u8()? != 1 {
        return None;
    }
    let url = cursor.short()?;
    let origin = cursor.short()?;
    let user_agent = cursor.short()?;
    let accept_language = cursor.short()?;
    let count = cursor.u16()?;
    let mut subprotocols = Vec::with_capacity(count);
    for _ in 0..count {
        subprotocols.push(cursor.short()?);
    }
    let count = cursor.u16()?;
    let mut headers = Vec::with_capacity(count);
    for _ in 0..count {
        headers.push((cursor.short()?, cursor.short()?));
    }
    let count = cursor.u16()?;
    let mut segments = Vec::with_capacity(count);
    for _ in 0..count {
        let segment = cursor.long()?;
        if segment.is_empty() || segment.len() > MAX_SEGMENT {
            return None;
        }
        segments.push(segment);
    }
    let end = match cursor.u8()? {
        0 => End::Close,
        1 => End::Reset,
        2 => End::Hang,
        _ => return None,
    };
    let count = cursor.u16()?;
    let mut actions = Vec::with_capacity(count);
    for _ in 0..count {
        actions.push(match cursor.u8()? {
            0 => {
                let fin = cursor.u8()?;
                if fin > 1 {
                    return None;
                }
                let opcode = cursor.u8()?;
                Action::Send { fin: fin == 1, opcode, payload: cursor.long()? }
            }
            1 => {
                let code = cursor.u16()? as u16;
                Action::Close { code, reason: cursor.short()? }
            }
            _ => return None,
        });
    }
    let backpressure = cursor.u8()?;
    if backpressure > 1 || !cursor.0.is_empty() {
        return None;
    }
    Some(Record { url, origin, user_agent, accept_language, subprotocols, headers, segments, end, actions, backpressure: backpressure == 1 })
}

/// Computes `Sec-WebSocket-Accept` for a client's `Sec-WebSocket-Key`.
///
/// # Examples
///
/// ```
/// assert_eq!(
///     websocket::accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
///     "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
/// );
/// ```
pub fn accept_key(key: &str) -> String {
    let mut digest = Sha1::new();
    digest.update(key.as_bytes());
    digest.update(HANDSHAKE_GUID);
    STANDARD.encode(digest.finalize())
}

/// Builds a 16-byte random `Sec-WebSocket-Key`.
///
/// # Errors
///
/// Returns the operating system random source's error when it cannot fill the nonce.
pub fn generate_key() -> Result<String, getrandom::Error> {
    let mut nonce = [0_u8; 16];
    getrandom::fill(&mut nonce)?;
    Ok(STANDARD.encode(nonce))
}

struct Target {
    host: String,
    target: String,
}

fn parse_ws_url(url: &str) -> Option<Target> {
    let rest = url.strip_prefix("ws://")?;
    let (authority, path) = match rest.find(['/', '?', '#']) {
        Some(index) => rest.split_at(index),
        None => (rest, ""),
    };
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let (bare, port) = if let Some(rest) = authority.strip_prefix('[') {
        let (inside, after) = rest.split_once(']')?;
        let port = match after {
            "" => None,
            _ => Some(after.strip_prefix(':')?),
        };
        (format!("[{inside}]"), port)
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) if !host.is_empty() && port.chars().all(|c| c.is_ascii_digit()) => (host.to_owned(), Some(port)),
            Some(_) => return None,
            None => (authority.to_owned(), None),
        }
    };
    let host = match port {
        Some(port) if port.is_empty() || !port.chars().all(|c| c.is_ascii_digit()) => return None,
        Some("80") => bare,
        Some(port) => format!("{bare}:{port}"),
        None => bare,
    };
    let target = if path.starts_with('/') { path.to_owned() } else { format!("/{path}") };
    let target = target.split('#').next().unwrap_or(&target).to_owned();
    Some(Target { host, target })
}

fn is_loopback(host: &str) -> bool {
    let bare = host.strip_prefix('[').and_then(|host| host.strip_suffix(']')).unwrap_or(host);
    if bare.eq_ignore_ascii_case("localhost") || bare.to_ascii_lowercase().ends_with(".localhost") {
        return true;
    }
    match bare.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(address)) => address.is_loopback(),
        Ok(std::net::IpAddr::V6(address)) => address.is_loopback(),
        Err(_) => false,
    }
}

fn header_block(record: &Record, target: &Target, key: &str) -> Vec<u8> {
    let mut head = String::new();
    let _ = write!(head, "GET {} HTTP/1.1\r\nHost: {}\r\nConnection: Upgrade\r\nPragma: no-cache\r\nCache-Control: no-cache\r\n", target.target, target.host);
    for (name, value) in &record.headers {
        let _ = write!(head, "{}: {}\r\n", String::from_utf8_lossy(name), String::from_utf8_lossy(value));
    }
    let encoding = if is_loopback(target.host.split(':').next().unwrap_or("")) { "gzip, deflate, br, zstd" } else { "gzip, deflate" };
    let _ = write!(
        head,
        "Upgrade: websocket\r\nOrigin: {}\r\nSec-WebSocket-Version: 13\r\nUser-Agent: {}\r\nAccept-Encoding: {encoding}\r\n",
        String::from_utf8_lossy(&record.origin),
        String::from_utf8_lossy(&record.user_agent)
    );
    if !record.accept_language.is_empty() {
        let _ = write!(head, "Accept-Language: {}\r\n", String::from_utf8_lossy(&record.accept_language));
    }
    let _ = write!(head, "Sec-WebSocket-Key: {key}\r\n");
    head.push_str("Sec-WebSocket-Extensions: permessage-deflate; client_max_window_bits\r\n");
    if !record.subprotocols.is_empty() {
        let joined = record.subprotocols.iter().map(|value| String::from_utf8_lossy(value)).collect::<Vec<_>>().join(", ");
        let _ = write!(head, "Sec-WebSocket-Protocol: {joined}\r\n");
    }
    head.push_str("\r\n");
    head.into_bytes()
}

struct Response {
    status: u16,
    headers: Vec<(String, String)>,
}

impl Response {
    fn values(&self, name: &str) -> impl Iterator<Item = &str> {
        self.headers.iter().filter(move |(header, _)| header == name).map(|(_, value)| value.as_str())
    }

    fn single(&self, name: &str) -> Result<&str, ()> {
        let mut values = self.values(name);
        let Some(value) = values.next() else { return Err(()) };
        if values.next().is_some() {
            return Err(());
        }
        Ok(value)
    }

    fn has_token(&self, name: &str, token: &str) -> bool {
        self.values(name).flat_map(|value| value.split(',')).any(|value| value.trim().eq_ignore_ascii_case(token))
    }
}

enum HeadFailure {
    Empty,
    Reset,
    ClosedCode(u16),
    Pending,
    Invalid,
}

fn parse_head(data: &[u8], end: End) -> Result<(Response, usize), HeadFailure> {
    let Some(position) = data.windows(4).position(|window| window == b"\r\n\r\n") else {
        return Err(match (data.is_empty(), end) {
            (_, End::Hang) => HeadFailure::Pending,
            (true, End::Close) => HeadFailure::Empty,
            (true, End::Reset) => HeadFailure::Reset,
            (false, End::Reset) => HeadFailure::Reset,
            (false, End::Close) => HeadFailure::ClosedCode(503),
        });
    };
    let mut lines = data[..position].split(|byte| *byte == b'\n').map(|line| line.strip_suffix(b"\r").unwrap_or(line));
    let status_line = lines.next().ok_or(HeadFailure::Invalid)?;
    let status_text = String::from_utf8_lossy(status_line);
    let mut parts = status_text.split_whitespace();
    let version = parts.next().ok_or(HeadFailure::Invalid)?;
    if !version.starts_with("HTTP/") {
        return Err(HeadFailure::Invalid);
    }
    let status = parts.next().ok_or(HeadFailure::Invalid)?.parse::<u16>().map_err(|_| HeadFailure::Invalid)?;
    let mut headers: Vec<(String, String)> = Vec::new();
    for line in lines {
        if line.starts_with(b" ") || line.starts_with(b"\t") {
            if let Some((_, value)) = headers.last_mut() {
                value.push(' ');
                value.push_str(String::from_utf8_lossy(line).trim());
            }
            continue;
        }
        if line.is_empty() {
            continue;
        }
        let Some(colon) = line.iter().position(|byte| *byte == b':') else { return Err(HeadFailure::Invalid) };
        let name = String::from_utf8_lossy(&line[..colon]).trim().to_ascii_lowercase();
        let value = String::from_utf8_lossy(&line[colon + 1..]).trim().to_owned();
        headers.push((name, value));
    }
    Ok((Response { status, headers }, position + 4))
}

type Extension = (String, Vec<(String, Option<String>)>);

fn parse_extension_header(value: &str) -> Option<Vec<Extension>> {
    let bytes = value.as_bytes();
    let mut position = 0;
    let mut extensions = Vec::new();
    loop {
        while position < bytes.len() && matches!(bytes[position], b' ' | b'\t') {
            position += 1;
        }
        if position == bytes.len() {
            break;
        }
        let start = position;
        while position < bytes.len() && (bytes[position].is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&bytes[position])) {
            position += 1;
        }
        if position == start {
            return None;
        }
        let name = String::from_utf8_lossy(&bytes[start..position]).into_owned();
        let mut parameters = Vec::new();
        loop {
            while position < bytes.len() && matches!(bytes[position], b' ' | b'\t') {
                position += 1;
            }
            if position == bytes.len() || bytes[position] != b';' {
                break;
            }
            position += 1;
            while position < bytes.len() && matches!(bytes[position], b' ' | b'\t') {
                position += 1;
            }
            let start = position;
            while position < bytes.len() && (bytes[position].is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&bytes[position])) {
                position += 1;
            }
            if position == start {
                return None;
            }
            let parameter = String::from_utf8_lossy(&bytes[start..position]).into_owned();
            while position < bytes.len() && matches!(bytes[position], b' ' | b'\t') {
                position += 1;
            }
            let mut parsed_value = None;
            if position < bytes.len() && bytes[position] == b'=' {
                position += 1;
                while position < bytes.len() && matches!(bytes[position], b' ' | b'\t') {
                    position += 1;
                }
                let quoted = position < bytes.len() && bytes[position] == b'"';
                if quoted {
                    position += 1;
                    let mut out = Vec::new();
                    loop {
                        match *bytes.get(position)? {
                            b'"' => {
                                position += 1;
                                break;
                            }
                            b'\\' => {
                                out.push(*bytes.get(position + 1)?);
                                position += 2;
                            }
                            byte => {
                                out.push(byte);
                                position += 1;
                            }
                        }
                    }
                    parsed_value = Some(String::from_utf8_lossy(&out).into_owned());
                } else {
                    let start = position;
                    while position < bytes.len() && !matches!(bytes[position], b' ' | b'\t' | b';' | b',') {
                        position += 1;
                    }
                    parsed_value = Some(String::from_utf8_lossy(&bytes[start..position]).into_owned());
                }
            }
            parameters.push((parameter, parsed_value));
        }
        extensions.push((name, parameters));
        while position < bytes.len() && matches!(bytes[position], b' ' | b'\t') {
            position += 1;
        }
        if position < bytes.len() && bytes[position] == b',' {
            position += 1;
            continue;
        }
        break;
    }
    Some(extensions)
}

fn window_bits(value: &str) -> Option<u8> {
    let bits = value.parse::<u8>().ok()?;
    (8..=15).contains(&bits).then_some(bits)
}

fn validate_extensions(response: &Response) -> Result<bool, ()> {
    let mut seen = false;
    for value in response.values("sec-websocket-extensions") {
        let extensions = parse_extension_header(value).ok_or(())?;
        if extensions.is_empty() {
            return Err(());
        }
        for (name, parameters) in extensions {
            if name != "permessage-deflate" || seen {
                return Err(());
            }
            seen = true;
            let mut server_no_context = false;
            let mut client_no_context = false;
            let mut server_bits = false;
            let mut client_bits = false;
            for (parameter, value) in parameters {
                match parameter.as_str() {
                    "server_no_context_takeover" => {
                        if server_no_context || value.is_some() {
                            return Err(());
                        }
                        server_no_context = true;
                    }
                    "client_no_context_takeover" => {
                        if client_no_context || value.is_some() {
                            return Err(());
                        }
                        client_no_context = true;
                    }
                    "server_max_window_bits" => {
                        if server_bits || value.as_deref().and_then(window_bits).is_none() {
                            return Err(());
                        }
                        server_bits = true;
                    }
                    "client_max_window_bits" => {
                        if client_bits || value.as_deref().and_then(window_bits).is_none() {
                            return Err(());
                        }
                        client_bits = true;
                    }
                    _ => return Err(()),
                }
            }
        }
    }
    Ok(seen)
}

enum Handshake {
    Connected { subprotocol: String, extensions: String },
    Failed { net_error: &'static str, response_code: Option<u16> },
}

fn validate(response: &Response, key: &str, requested: &[Vec<u8>]) -> Handshake {
    if response.status != 101 {
        return match response.status {
            401 => Handshake::Failed { net_error: "OK", response_code: Some(401) },
            407 => Handshake::Failed { net_error: "ERR_UNEXPECTED_PROXY_AUTH", response_code: None },
            status => Handshake::Failed { net_error: "ERR_FAILED", response_code: Some(status) },
        };
    }
    let fail = |response_code| Handshake::Failed { net_error: "ERR_FAILED", response_code };
    let Ok(upgrade) = response.single("upgrade") else { return fail(None) };
    if !upgrade.eq_ignore_ascii_case("websocket") {
        return fail(None);
    }
    let Ok(accept) = response.single("sec-websocket-accept") else { return fail(None) };
    if accept != accept_key(key) {
        return fail(None);
    }
    if !response.has_token("connection", "upgrade") {
        return fail(None);
    }
    let subprotocol = match response.values("sec-websocket-protocol").collect::<Vec<_>>().as_slice() {
        [] => {
            if !requested.is_empty() {
                return fail(None);
            }
            String::new()
        }
        [value] => {
            if requested.is_empty() || !requested.iter().any(|requested| requested.as_slice() == value.as_bytes()) {
                return fail(None);
            }
            (*value).to_owned()
        }
        _ => return fail(None),
    };
    let extensions = response.values("sec-websocket-extensions").collect::<Vec<_>>().join(", ");
    if validate_extensions(response).is_err() {
        return fail(None);
    }
    Handshake::Connected { subprotocol, extensions }
}

struct ReadState {
    data: Vec<u8>,
    position: usize,
    end: End,
}

struct TunnelRead {
    state: Rc<RefCell<ReadState>>,
}

impl AsyncRead for TunnelRead {
    fn poll_read(self: Pin<&mut Self>, _cx: &mut Context<'_>, buf: &mut [u8]) -> Poll<io::Result<usize>> {
        let mut state = self.state.borrow_mut();
        if state.position < state.data.len() {
            let size = buf.len().min(state.data.len() - state.position);
            buf[..size].copy_from_slice(&state.data[state.position..state.position + size]);
            state.position += size;
            return Poll::Ready(Ok(size));
        }
        match state.end {
            End::Close => Poll::Ready(Ok(0)),
            End::Reset => Poll::Ready(Err(io::ErrorKind::ConnectionReset.into())),
            End::Hang => Poll::Ready(Err(io::ErrorKind::WouldBlock.into())),
        }
    }
}

#[derive(Clone)]
struct TunnelWrite(Rc<RefCell<Vec<u8>>>);

impl AsyncWrite for TunnelWrite {
    fn poll_write(self: Pin<&mut Self>, _cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        self.0.borrow_mut().extend_from_slice(buf);
        Poll::Ready(Ok(buf.len()))
    }
    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_close(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

struct Out {
    bytes: Vec<u8>,
}

impl Out {
    fn line(&mut self, line: &str) {
        self.bytes.extend_from_slice(line.as_bytes());
        self.bytes.push(b'\n');
    }
    fn block(&mut self, tag: &str, data: &[u8]) {
        self.line(&format!("{tag} {}", data.len()));
        self.bytes.extend_from_slice(data);
        self.bytes.push(b'\n');
    }
    fn hexblock(&mut self, tag: &str, data: &[u8]) {
        let mut line = format!("{tag} {} ", data.len());
        for byte in data {
            let _ = write!(line, "{byte:02x}");
        }
        self.line(&line);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Connected,
    SendClosed,
    CloseWait,
}

#[derive(Default)]
struct Utf8Validator {
    pending: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Validated {
    Endpoint,
    Midpoint,
    Invalid,
}

impl Utf8Validator {
    fn add(&mut self, bytes: &[u8]) -> Validated {
        if bytes.is_empty() {
            return if self.pending.is_empty() { Validated::Endpoint } else { Validated::Midpoint };
        }
        self.pending.extend_from_slice(bytes);
        match std::str::from_utf8(&self.pending) {
            Ok(_) => {
                self.pending.clear();
                Validated::Endpoint
            }
            Err(error) => {
                if error.error_len().is_none() {
                    self.pending.drain(..error.valid_up_to());
                    Validated::Midpoint
                } else {
                    Validated::Invalid
                }
            }
        }
    }
}

struct Channel {
    state: State,
    received_close: Option<(u16, Vec<u8>)>,
    reading_text: bool,
    initial_forwarded: bool,
    expecting_continuation: bool,
    sending_text: bool,
    incoming: Utf8Validator,
    outgoing: Utf8Validator,
    closed: bool,
}

impl Channel {
    fn new() -> Self {
        Channel {
            state: State::Connected,
            received_close: None,
            reading_text: false,
            initial_forwarded: false,
            expecting_continuation: false,
            sending_text: false,
            incoming: Utf8Validator::default(),
            outgoing: Utf8Validator::default(),
            closed: false,
        }
    }
}

fn is_strictly_valid_close_code(code: u16) -> bool {
    matches!(code, 1000..=1005 | 1007..=1013 | 3000..=4999)
}

struct Run {
    out: Out,
}

enum Stop {
    Continue,
    Failed,
    Hang,
    Eof,
    Reset,
}

fn write_frame(writer: &mut WebSocketWrite<TunnelWrite>, frame: Frame<'static>) -> Result<(), fastwebsockets::WebSocketError> {
    futures_lite::future::block_on(writer.write_frame(frame))
}

fn close_frame(code: u16, reason: &[u8]) -> Frame<'static> {
    if code == 1005 {
        return Frame::new(true, OpCode::Close, None, Payload::Owned(Vec::new()));
    }
    let mut payload = Vec::with_capacity(2 + reason.len());
    payload.extend_from_slice(&code.to_be_bytes());
    payload.extend_from_slice(reason);
    Frame::new(true, OpCode::Close, None, Payload::Owned(payload))
}

impl Run {
    fn fail(&mut self, writer: &mut WebSocketWrite<TunnelWrite>, code: u16, reason: &str, channel: &mut Channel) -> bool {
        let mut wrote_close = false;
        if channel.state == State::Connected {
            wrote_close = write_frame(writer, close_frame(code, reason.as_bytes())).is_ok();
        }
        channel.state = State::CloseWait;
        channel.closed = true;
        self.out.line("fail ERR_FAILED -");
        wrote_close
    }

    fn drop_channel(&mut self, clean: bool, code: u16, reason: &[u8]) {
        self.out.line(&format!("drop {} {code}", u8::from(clean)));
        self.out.block("reason", reason);
    }
}

fn protocol_error_reason(error: &fastwebsockets::WebSocketError) -> Option<&'static str> {
    use fastwebsockets::WebSocketError::*;
    match error {
        ReservedBitsNotZero => Some("Invalid reserved bit"),
        InvalidValue => Some("Unknown opcode"),
        ControlFrameFragmented | ControlFrameTooLarge | PingFrameTooLarge | FrameTooLarge | InvalidCloseFrame => {
            Some("WebSocket Protocol Error")
        }
        _ => None,
    }
}

fn handle_frame(run: &mut Run, writer: &mut WebSocketWrite<TunnelWrite>, channel: &mut Channel, frame: Frame<'_>) -> Stop {
    if channel.state == State::CloseWait {
        run.fail(writer, 1002, "", channel);
        return Stop::Failed;
    }
    match frame.opcode {
        OpCode::Text | OpCode::Binary | OpCode::Continuation => {
            if channel.state != State::Connected {
                return Stop::Continue;
            }
            let continuation = frame.opcode == OpCode::Continuation;
            if continuation != channel.expecting_continuation {
                let reason = if continuation { "Unexpected continuation" } else { "Previous data frame unfinished" };
                run.fail(writer, 1002, reason, channel);
                return Stop::Failed;
            }
            channel.expecting_continuation = !frame.fin;
            let forward = if !channel.initial_forwarded && continuation {
                if channel.reading_text { OpCode::Text } else { OpCode::Binary }
            } else {
                frame.opcode
            };
            if frame.opcode == OpCode::Text || (continuation && channel.reading_text) {
                match channel.incoming.add(&frame.payload) {
                    Validated::Invalid => {
                        run.fail(writer, 1002, "Invalid UTF-8 in text frame", channel);
                        return Stop::Failed;
                    }
                    Validated::Midpoint if frame.fin => {
                        run.fail(writer, 1002, "Invalid UTF-8 in text frame", channel);
                        return Stop::Failed;
                    }
                    _ => {}
                }
                channel.reading_text = !frame.fin;
            }
            if frame.payload.is_empty() && !frame.fin {
                return Stop::Continue;
            }
            channel.initial_forwarded = !frame.fin;
            let message_type = match forward {
                OpCode::Text => 1,
                OpCode::Binary => 2,
                _ => 0,
            };
            run.out.line(&format!("data {} {message_type}", u8::from(frame.fin)));
            run.out.hexblock("payload", &frame.payload);
            Stop::Continue
        }
        OpCode::Ping => {
            if channel.state == State::Connected {
                let _ = write_frame(writer, Frame::new(true, OpCode::Pong, None, Payload::Owned(frame.payload.to_vec())));
            }
            Stop::Continue
        }
        OpCode::Pong => Stop::Continue,
        OpCode::Close => {
            let payload = &frame.payload;
            let (code, reason) = match payload.len() {
                0 => (1005, Vec::new()),
                1 => {
                    run.fail(writer, 1002, "", channel);
                    return Stop::Failed;
                }
                _ => {
                    let code = u16::from_be_bytes([payload[0], payload[1]]);
                    if matches!(code, 1005 | 1006 | 1015) {
                        run.fail(writer, 1002, "", channel);
                        return Stop::Failed;
                    }
                    let reason = payload[2..].to_vec();
                    if std::str::from_utf8(&reason).is_err() {
                        run.fail(writer, 1002, "Invalid UTF-8 in Close frame", channel);
                        return Stop::Failed;
                    }
                    (code, reason)
                }
            };
            channel.received_close = Some((code, reason.clone()));
            let initiated_by_server = channel.state == State::Connected;
            if initiated_by_server {
                let _ = write_frame(writer, close_frame(code, &reason));
            }
            channel.state = State::CloseWait;
            if initiated_by_server {
                run.out.line("closing");
            }
            Stop::Continue
        }
    }
}

struct FrameCursor<'a> {
    server: &'a [u8],
    reads: &'a [usize],
    frame_offset: usize,
    read_index: usize,
}

fn frame_header_len(data: &[u8]) -> Option<usize> {
    if data.len() < 2 {
        return None;
    }
    let extra = match data[1] & 0x7f {
        126 => 2,
        127 => 8,
        _ => 0,
    };
    Some(2 + extra + usize::from(data[1] & 0x80 != 0) * 4)
}

fn emit_frame(run: &mut Run, writer: &mut WebSocketWrite<TunnelWrite>, channel: &mut Channel, cursor: &mut FrameCursor<'_>, frame: Frame<'_>) -> Stop {
    let payload_len = frame.payload.len();
    let header_len = match frame_header_len(&cursor.server[cursor.frame_offset..]) {
        Some(header_len) => header_len,
        None => return Stop::Eof,
    };
    let payload_start = cursor.frame_offset + header_len;
    let frame_end = payload_start + payload_len;
    cursor.frame_offset = frame_end;
    if matches!(frame.opcode, OpCode::Close | OpCode::Ping | OpCode::Pong) {
        return handle_frame(run, writer, channel, frame);
    }
    let server = cursor.server;
    if payload_start == frame_end {
        return handle_frame(run, writer, channel, Frame::new(frame.fin, frame.opcode, None, Payload::Borrowed(&server[payload_start..payload_start])));
    }
    while cursor.read_index < cursor.reads.len() && cursor.reads[cursor.read_index] <= payload_start {
        cursor.read_index += 1;
    }
    let mut start = payload_start;
    let mut first = true;
    while start < frame_end {
        let Some(&read_end) = cursor.reads.get(cursor.read_index) else {
            return Stop::Eof;
        };
        let end = read_end.min(frame_end);
        if end <= start {
            cursor.read_index += 1;
            continue;
        }
        let last = end == frame_end;
        let opcode = if first { frame.opcode } else { OpCode::Continuation };
        let fin = frame.fin && last;
        let stop = handle_frame(run, writer, channel, Frame::new(fin, opcode, None, Payload::Borrowed(&server[start..end])));
        if matches!(stop, Stop::Failed) {
            return stop;
        }
        start = end;
        first = false;
        if !last {
            cursor.read_index += 1;
        }
    }
    Stop::Continue
}

fn read_loop(
    run: &mut Run,
    reader: &mut WebSocketRead<TunnelRead>,
    writer: &mut WebSocketWrite<TunnelWrite>,
    channel: &mut Channel,
    state: &Rc<RefCell<ReadState>>,
    cursor: &mut FrameCursor<'_>,
    backpressure: bool,
) -> Stop {
    loop {
        if channel.closed {
            return Stop::Failed;
        }
        let _ = state;
        let mut reply = |_frame: Frame<'_>| async { Ok::<(), io::Error>(()) };
        let result = futures_lite::future::block_on(reader.read_frame(&mut reply));
        match result {
            Ok(frame) => {
                let emitted = matches!(frame.opcode, OpCode::Text | OpCode::Binary | OpCode::Continuation);
                if let Stop::Failed = emit_frame(run, writer, channel, cursor, frame) {
                    return Stop::Failed;
                }
                if backpressure && emitted {
                    return Stop::Continue;
                }
            }
            Err(error) => {
                if let Some(mut reason) = protocol_error_reason(&error) {
                    if reason == "Unknown opcode"
                        && let [first, second, ..] = &cursor.server[cursor.frame_offset..]
                    {
                        let fin = first & 0x80 != 0;
                        let opcode = first & 0x0f;
                        let length = second & 0x7f;
                        if opcode >= 8 && (!fin || length > 125) {
                            reason = "WebSocket Protocol Error";
                        }
                    }
                    run.fail(writer, 1002, reason, channel);
                    return Stop::Failed;
                }
                match error {
                    fastwebsockets::WebSocketError::UnexpectedEOF => return Stop::Eof,
                    fastwebsockets::WebSocketError::IoError(error) => match error.kind() {
                        io::ErrorKind::WouldBlock => return Stop::Hang,
                        io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted | io::ErrorKind::BrokenPipe => {
                            return Stop::Reset;
                        }
                        _ => return Stop::Eof,
                    },
                    _ => return Stop::Eof,
                }
            }
        }
    }
}

/// Runs one record and returns its canonical transcript.
pub fn execute(input: &[u8]) -> Vec<u8> {
    let Some(record) = decode(input) else { return b"invalid record\n".to_vec() };
    let url = match std::str::from_utf8(&record.url) {
        Ok(url) => url,
        Err(_) => return b"invalid url\n".to_vec(),
    };
    let Some(target) = parse_ws_url(url) else { return b"invalid url\n".to_vec() };
    if record.origin != b"null" && !record.origin.starts_with(b"http://") && !record.origin.starts_with(b"https://") {
        return b"invalid origin\n".to_vec();
    }
    let key = match generate_key() {
        Ok(key) => key,
        Err(_) => return b"invalid record\n".to_vec(),
    };
    let head = header_block(&record, &target, &key);
    let accept = accept_key(&key);
    let mut server = Vec::new();
    let mut segment_ends = Vec::new();
    for segment in &record.segments {
        let mut replaced = Vec::with_capacity(segment.len());
        let mut position = 0;
        while position < segment.len() {
            if segment[position..].starts_with(ACCEPT_PLACEHOLDER) {
                replaced.extend_from_slice(accept.as_bytes());
                position += ACCEPT_PLACEHOLDER.len();
            } else {
                replaced.push(segment[position]);
                position += 1;
            }
        }
        server.extend_from_slice(&replaced);
        segment_ends.push(server.len());
    }
    let mut reads = Vec::new();
    {
        let mut position = 0;
        while position < server.len() {
            let cap = if reads.len() < 100 { 1000 } else { 131000 };
            let segment_end = segment_ends.iter().copied().find(|end| *end > position).unwrap_or(server.len());
            let end = (position + cap).min(segment_end);
            reads.push(end);
            position = end;
        }
    }
    let mut out = Out { bytes: Vec::new() };
    let (response, consumed) = match parse_head(&server, record.end) {
        Ok(value) => value,
        Err(failure) => {
            match failure {
                HeadFailure::Pending => {}
                HeadFailure::Empty => out.line("fail ERR_EMPTY_RESPONSE -"),
                HeadFailure::Reset => out.line("fail ERR_CONNECTION_RESET -"),
                HeadFailure::ClosedCode(code) => out.line(&format!("fail ERR_CONNECTION_CLOSED {code}")),
                HeadFailure::Invalid => out.line("fail ERR_FAILED -"),
            }
            out.block("head", &canonical_head(&head));
            out.line("end");
            return out.bytes;
        }
    };
    let mut channel = Channel::new();
    let mut run = Run { out };
    match validate(&response, &key, &record.subprotocols) {
        Handshake::Failed { net_error, response_code } => {
            run.out.line(&format!("fail {net_error} {}", response_code.map_or_else(|| "-".to_owned(), |code| code.to_string())));
            run.out.block("head", &canonical_head(&head));
            run.out.line("end");
            return run.out.bytes;
        }
        Handshake::Connected { subprotocol, extensions } => {
            run.out.line(&format!("connected {}", response.status));
            run.out.hexblock("subprotocol", subprotocol.as_bytes());
            run.out.hexblock("extensions", extensions.as_bytes());
        }
    }
    let state = Rc::new(RefCell::new(ReadState { data: server.clone(), position: consumed, end: record.end }));
    let mut cursor = FrameCursor { server: &server, reads: &reads, frame_offset: consumed, read_index: 0 };
    let written = Rc::new(RefCell::new(Vec::new()));
    let (mut reader, mut writer) =
        after_handshake_split(TunnelRead { state: state.clone() }, TunnelWrite(written.clone()), Role::Client);
    reader.set_auto_pong(false);
    reader.set_auto_close(false);
    let mut pending_done = 0_usize;
    for action in &record.actions {
        if channel.closed {
            break;
        }
        match action {
            Action::Send { fin, opcode, payload } => {
                if channel.state != State::Connected {
                    run.out.line(&format!("send-done {pending_done}"));
                    pending_done = 0;
                    continue;
                }
                if matches!(opcode, 0..=2) {
                    if *opcode == 1 || (*opcode == 0 && channel.sending_text) {
                        let outcome = channel.outgoing.add(payload);
                        if outcome == Validated::Invalid || (outcome == Validated::Midpoint && *fin) {
                            if run.fail(&mut writer, 1001, "", &mut channel) {
                                pending_done += 1;
                            }
                            run.out.line(&format!("send-done {pending_done}"));
                            pending_done = 0;
                            continue;
                        }
                        channel.sending_text = !fin;
                    }
                    let opcode = match opcode {
                        0 => OpCode::Continuation,
                        1 => OpCode::Text,
                        _ => OpCode::Binary,
                    };
                    let frame = Frame::new(*fin, opcode, None, Payload::Owned(payload.clone()));
                    if write_frame(&mut writer, frame).is_ok() {
                        pending_done += 1;
                    }
                } else {
                    run.fail(&mut writer, 1002, "Unknown opcode", &mut channel);
                }
                run.out.line(&format!("send-done {pending_done}"));
                pending_done = 0;
            }
            Action::Close { code, reason } => {
                if channel.state == State::Connected {
                    let (code, reason) = if !is_strictly_valid_close_code(*code) || reason.len() > 123 {
                        (1011, Vec::new())
                    } else if std::str::from_utf8(reason).is_err() {
                        (*code, Vec::new())
                    } else {
                        (*code, reason.clone())
                    };
                    if write_frame(&mut writer, close_frame(code, &reason)).is_ok() {
                        pending_done += 1;
                    }
                    channel.state = State::SendClosed;
                }
                run.out.line("close-sent");
            }
        }
    }
    loop {
        if channel.closed {
            break;
        }
        match read_loop(&mut run, &mut reader, &mut writer, &mut channel, &state, &mut cursor, record.backpressure) {
            Stop::Continue => {
                if !record.backpressure {
                    break;
                }
            }
            Stop::Failed | Stop::Hang => break,
            stop => {
                let clean = matches!(stop, Stop::Eof);
                if let Some((code, reason)) = channel.received_close.clone() {
                    run.drop_channel(clean, code, &reason);
                } else {
                    run.drop_channel(false, 1006, b"");
                }
                break;
            }
        }
    }
    run.out.block("head", &canonical_head(&head));
    let frames = written.borrow().clone();
    record_frames(&mut run.out, &frames);
    run.out.line("end");
    run.out.bytes
}

fn canonical_head(head: &[u8]) -> Vec<u8> {
    let head = if head.ends_with(b"\r\n\r\n") { &head[..head.len() - 2] } else { head };
    let Some(position) = head.windows(20).position(|window| window.starts_with(b"Sec-WebSocket-Key: ")) else {
        return head.to_vec();
    };
    let value_start = position + "Sec-WebSocket-Key: ".len();
    let value_end = head[value_start..].iter().position(|byte| *byte == b'\r').map_or(head.len(), |offset| value_start + offset);
    let mut out = head[..value_start].to_vec();
    out.extend_from_slice(b"<redacted>");
    out.extend_from_slice(&head[value_end..]);
    out
}

fn record_frames(out: &mut Out, bytes: &[u8]) {
    let mut rest = bytes;
    while !rest.is_empty() {
        if rest.len() < 2 {
            out.line("badframe short");
            return;
        }
        let fin = rest[0] & 0x80 != 0;
        if rest[0] & 0x70 != 0 {
            out.line("badframe reserved");
            return;
        }
        let opcode = rest[0] & 0x0f;
        let masked = rest[1] & 0x80 != 0;
        let mut length = usize::from(rest[1] & 0x7f);
        let mut position = 2;
        let length_bits = match length {
            126 => {
                if rest.len() < position + 2 {
                    out.line("badframe short");
                    return;
                }
                length = usize::from(u16::from_be_bytes([rest[position], rest[position + 1]]));
                position += 2;
                16
            }
            127 => {
                if rest.len() < position + 8 {
                    out.line("badframe short");
                    return;
                }
                let mut value = 0_u64;
                for byte in &rest[position..position + 8] {
                    value = (value << 8) | u64::from(*byte);
                }
                length = value as usize;
                position += 8;
                64
            }
            _ => 7,
        };
        if !masked {
            out.line("badframe unmasked");
            return;
        }
        if rest.len() < position + 4 {
            out.line("badframe short");
            return;
        }
        let mask = [rest[position], rest[position + 1], rest[position + 2], rest[position + 3]];
        position += 4;
        if rest.len() < position + length {
            out.line("badframe short");
            return;
        }
        let mut payload = rest[position..position + length].to_vec();
        for (index, byte) in payload.iter_mut().enumerate() {
            *byte ^= mask[index % 4];
        }
        out.line(&format!("frame {} {} {} {}", u8::from(fin), opcode, length_bits, u8::from(masked)));
        out.hexblock("payload", &payload);
        rest = &rest[position + length..];
    }
}
