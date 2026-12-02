use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::net::SocketAddr;

use http1::response_headers::HttpResponseHeaders;
use socks_egress::ConnectError;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SourceType {
    CertVerifyProcCreated,
    UrlRequest,
    HttpStreamJobController,
    SocksConnectJob,
    SslConnectJob,
    Socket,
    Http2Session,
}

impl SourceType {
    fn name(self) -> &'static str {
        match self {
            SourceType::CertVerifyProcCreated => "CERT_VERIFY_PROC_CREATED",
            SourceType::UrlRequest => "URL_REQUEST",
            SourceType::HttpStreamJobController => "HTTP_STREAM_JOB_CONTROLLER",
            SourceType::SocksConnectJob => "SOCKS_CONNECT_JOB",
            SourceType::SslConnectJob => "SSL_CONNECT_JOB",
            SourceType::Socket => "SOCKET",
            SourceType::Http2Session => "HTTP2_SESSION",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Begin,
    End,
    None,
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Phase::Begin => "PHASE_BEGIN",
            Phase::End => "PHASE_END",
            Phase::None => "PHASE_NONE",
        }
    }
}

#[derive(Debug)]
pub enum Param<'a> {
    Text(&'a str),
    Int(i64),
    Bool(bool),
    List(&'a [String]),
}

#[derive(Debug, Default)]
struct State {
    ordinals: HashMap<(SourceType, usize), usize>,
    counts: HashMap<SourceType, usize>,
    lines: Vec<String>,
}

#[derive(Debug)]
pub struct NetLog {
    enabled: bool,
    state: RefCell<State>,
}

impl Default for NetLog {
    fn default() -> Self {
        Self::disabled()
    }
}

impl NetLog {
    pub fn enabled() -> Self {
        NetLog { enabled: true, state: RefCell::new(State::default()) }
    }

    pub fn disabled() -> Self {
        NetLog { enabled: false, state: RefCell::new(State::default()) }
    }

    pub fn begin(&self, source: SourceType, id: usize, kind: &str) {
        self.emit(source, id, kind, Phase::Begin, &[]);
    }

    pub fn end(&self, source: SourceType, id: usize, kind: &str) {
        self.emit(source, id, kind, Phase::End, &[]);
    }

    pub fn begin_with(&self, source: SourceType, id: usize, kind: &str, params: &[(&str, Param<'_>)]) {
        self.emit(source, id, kind, Phase::Begin, params);
    }

    pub fn end_with(&self, source: SourceType, id: usize, kind: &str, params: &[(&str, Param<'_>)]) {
        self.emit(source, id, kind, Phase::End, params);
    }

    pub fn event(&self, source: SourceType, id: usize, kind: &str, params: &[(&str, Param<'_>)]) {
        self.emit(source, id, kind, Phase::None, params);
    }

    pub(crate) fn capture_modes(&self) -> u8 { if self.enabled { 1 << 1 } else { 0 } }

    pub fn render(&self) -> Vec<String> {
        self.state.borrow().lines.clone()
    }

    fn emit(&self, source: SourceType, id: usize, kind: &str, phase: Phase, params: &[(&str, Param<'_>)]) {
        if !self.enabled {
            return;
        }
        let mut state = self.state.borrow_mut();
        let ordinal = match state.ordinals.get(&(source, id)) {
            Some(ordinal) => *ordinal,
            None => {
                let count = state.counts.entry(source).or_insert(0);
                *count += 1;
                let ordinal = *count;
                state.ordinals.insert((source, id), ordinal);
                ordinal
            }
        };
        let mut rendered = Vec::new();
        for (key, value) in params {
            match value {
                Param::Text(text) => rendered.push(format!("{key}={}", escape_text(text))),
                Param::Int(number) => rendered.push(format!("{key}={number}")),
                Param::Bool(flag) => rendered.push(format!("{key}={flag}")),
                Param::List(items) => {
                    for (index, item) in items.iter().enumerate() {
                        rendered.push(format!("{key}.{index}={}", escape_text(item)));
                    }
                }
            }
        }
        rendered.sort();
        let mut line = String::new();
        let _ = write!(line, "{kind}|{}|{}|{ordinal}|", phase.name(), source.name());
        line.push_str(&rendered.join(";"));
        state.lines.push(line);
    }
}

fn escape_text(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '\\' => escaped.push_str("\\\\"),
            '|' => escaped.push_str("\\p"),
            ';' => escaped.push_str("\\s"),
            '=' => escaped.push_str("\\e"),
            '\r' => escaped.push_str("\\r"),
            '\n' => escaped.push_str("\\n"),
            other => escaped.push(other),
        }
    }
    escaped
}

fn proxy_address(relay: SocketAddr) -> String {
    format!("{}:port", relay.ip())
}

pub(crate) fn proxy_resolution(log: &NetLog, relay: SocketAddr) {
    let source = SourceType::HttpStreamJobController;
    let address = proxy_address(relay);
    log.begin(source, 1, "PROXY_RESOLUTION_SERVICE");
    log.event(source, 1, "PROXY_RESOLUTION_SERVICE_RESOLVED_PROXY_LIST", &[("proxy_info", Param::Text(&format!("SOCKS5 {address}")))]);
    log.end(source, 1, "PROXY_RESOLUTION_SERVICE");
    log.event(source, 1, "HTTP_STREAM_JOB_CONTROLLER_PROXY_SERVER_RESOLVED", &[("proxy_chain", Param::Text(&format!("[socks5://{address}]")))]);
}

pub(crate) fn connect_begin(log: &NetLog, relay: SocketAddr, source: SourceType) {
    log.begin(source, 1, "CONNECT_JOB");
    if source == SourceType::SslConnectJob {
        log.begin(source, 1, "SSL_CONNECT_JOB_CONNECT");
    }
    connect_attempt(log, relay, source);
}

pub(crate) fn connect_attempt(log: &NetLog, relay: SocketAddr, source: SourceType) {
    let address = proxy_address(relay);
    log.begin(source, 1, "SOCKS_CONNECT_JOB_CONNECT");
    log.begin(source, 1, "TCP_CONNECT_JOB_CONNECT");
    log.event(source, 1, "TCP_CONNECT_JOB_CONNECTOR_CONNECT_START", &[("address", Param::Text(&address)), ("connector", Param::Text("first"))]);
}

fn relay_connected(log: &NetLog, source: SourceType) {
    log.event(source, 1, "TCP_CONNECT_JOB_CONNECTOR_CONNECT_COMPLETE", &[("connector", Param::Text("first"))]);
    log.event(source, 1, "TCP_CONNECT_JOB_VERIFY_IP_ENDPOINT_USABLE", &[("connector", Param::Text("first")), ("is_usable", Param::Bool(true))]);
    log.event(source, 1, "TCP_CONNECT_JOB_CONNECTOR_DONE", &[("connector", Param::Text("first"))]);
    log.event(source, 1, "CONNECT_JOB_SET_SOCKET", &[]);
    log.end(source, 1, "TCP_CONNECT_JOB_CONNECT");
}

pub(crate) fn connect_transport_complete(log: &NetLog, source: SourceType) {
    relay_connected(log, source);
    log.event(source, 1, "CONNECT_JOB_SET_SOCKET", &[]);
    log.end(source, 1, "SOCKS_CONNECT_JOB_CONNECT");
}

pub(crate) fn connect_job_end(log: &NetLog, source: SourceType) {
    log.end(source, 1, "CONNECT_JOB");
}

pub(crate) fn connect_transport_cancelled(log: &NetLog, source: SourceType, connected: bool) {
    let code = Some(crate::cdp::ERR_ABORTED);
    if connected {
        relay_connected(log, source);
    } else {
        end_with_error(log, source, 1, "TCP_CONNECT_JOB_CONNECT", code);
    }
    end_with_error(log, source, 1, "SOCKS_CONNECT_JOB_CONNECT", code);
}

pub(crate) fn connect_failed(log: &NetLog, source: SourceType, error: &ConnectError) {
    if matches!(error, ConnectError::Socks(_) | ConnectError::Transport(_) | ConnectError::HandshakeTimedOut) {
        relay_connected(log, source);
    } else {
        log.end(source, 1, "TCP_CONNECT_JOB_CONNECT");
    }
    let code = Some(error.net_error().code());
    end_with_error(log, source, 1, "SOCKS_CONNECT_JOB_CONNECT", code);
    if source == SourceType::SslConnectJob {
        end_with_error(log, source, 1, "SSL_CONNECT_JOB_CONNECT", code);
    }
    connect_job_end(log, source);
}

fn end_with_error(log: &NetLog, source: SourceType, id: usize, kind: &str, code: Option<i32>) {
    if let Some(code) = code {
        log.end_with(source, id, kind, &[("net_error", Param::Int(i64::from(code)))]);
    } else {
        log.end(source, id, kind);
    }
}

pub(crate) fn tls_handshake_begin(log: &NetLog, attempt: usize) {
    log.event(SourceType::SslConnectJob, 1, "SSL_CONNECT_JOB_SSL_CONNECT", &[]);
    log.begin(SourceType::Socket, attempt, "SSL_CONNECT");
}

pub(crate) fn tls_handshake_failed(log: &NetLog, attempt: usize, code: Option<i32>) {
    end_with_error(log, SourceType::Socket, attempt, "SSL_CONNECT", code);
}

pub(crate) fn tls_connect_failed(log: &NetLog, code: Option<i32>) {
    end_with_error(log, SourceType::SslConnectJob, 1, "SSL_CONNECT_JOB_CONNECT", code);
    connect_job_end(log, SourceType::SslConnectJob);
}

pub(crate) fn tls_handshake_complete(log: &NetLog, attempt: usize) {
    log.end(SourceType::Socket, attempt, "SSL_CONNECT");
    log.event(SourceType::SslConnectJob, 1, "CONNECT_JOB_SET_SOCKET", &[]);
    log.end(SourceType::SslConnectJob, 1, "SSL_CONNECT_JOB_CONNECT");
    connect_job_end(log, SourceType::SslConnectJob);
}

pub(crate) fn request_body(log: &NetLog, wire: &[u8]) {
    let Some(split) = wire.windows(4).position(|window| window == b"\r\n\r\n") else {
        return;
    };
    let head = String::from_utf8_lossy(&wire[..split]);
    let chunked = head.lines().any(|line| line.eq_ignore_ascii_case("Transfer-Encoding: chunked"));
    let length = if chunked {
        0
    } else {
        head.lines()
            .find_map(|line| line.strip_prefix("Content-Length: "))
            .and_then(|value| value.parse().ok())
            .unwrap_or(0)
    };
    if !chunked && length == 0 {
        return;
    }
    log.begin(SourceType::UrlRequest, 1, "UPLOAD_DATA_STREAM_INIT");
    log.end_with(SourceType::UrlRequest, 1, "UPLOAD_DATA_STREAM_INIT", &[
        ("is_chunked", Param::Bool(chunked)),
        ("net_error", Param::Int(0)),
        ("total_size", Param::Int(length)),
    ]);
}

pub(crate) fn request_sent(log: &NetLog, wire: &[u8]) {
    let Some(split) = wire.windows(4).position(|window| window == b"\r\n\r\n") else {
        return;
    };
    let head = String::from_utf8_lossy(&wire[..split]);
    let mut lines = head.split("\r\n");
    let line = format!("{}\r\n", lines.next().unwrap_or_default());
    let headers: Vec<String> = lines.map(strip_cookie_value).collect();
    let chunked = headers.iter().any(|header| header.eq_ignore_ascii_case("Transfer-Encoding: chunked"));
    let length = headers
        .iter()
        .find_map(|header| header.strip_prefix("Content-Length: "))
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let has_body = chunked || length > 0;

    log.begin(SourceType::UrlRequest, 1, "HTTP_TRANSACTION_SEND_REQUEST");
    log.event(SourceType::UrlRequest, 1, "HTTP_TRANSACTION_SEND_REQUEST_HEADERS", &[("line", Param::Text(&line)), ("headers", Param::List(&headers))]);
    if has_body {
        let body = [("is_chunked", Param::Bool(chunked)), ("length", Param::Int(length))];
        let read = || {
            log.begin_with(SourceType::UrlRequest, 1, "UPLOAD_DATA_STREAM_READ", &[("current_position", Param::Int(0))]);
            log.end(SourceType::UrlRequest, 1, "UPLOAD_DATA_STREAM_READ");
        };
        if chunked {
            log.event(SourceType::UrlRequest, 1, "HTTP_TRANSACTION_SEND_REQUEST_BODY", &body);
            read();
        } else {
            read();
            log.event(SourceType::UrlRequest, 1, "HTTP_TRANSACTION_SEND_REQUEST_BODY", &body);
        }
    }
    log.end(SourceType::UrlRequest, 1, "HTTP_TRANSACTION_SEND_REQUEST");
}

fn strip_cookie_value(header: &str) -> String {
    match header.split_once(':') {
        Some((name, value)) if name.eq_ignore_ascii_case("Cookie") => {
            format!("{name}: [{} bytes were stripped]", value.trim_start().len())
        }
        _ => header.to_owned(),
    }
}

pub(crate) fn response_headers(log: &NetLog, headers: &HttpResponseHeaders) {
    let mut lines = vec![String::from_utf8_lossy(headers.status_line()).into_owned()];
    lines.extend(headers.header_lines().into_iter().map(|(name, value)| {
        format!("{}: {}", String::from_utf8_lossy(name), String::from_utf8_lossy(value))
    }));
    log.event(SourceType::UrlRequest, 1, "HTTP_TRANSACTION_READ_RESPONSE_HEADERS", &[("headers", Param::List(&lines))]);
}

const SETTINGS_HEADER_TABLE_SIZE: i64 = 1;
const SETTINGS_ENABLE_PUSH: i64 = 2;
const SETTINGS_INITIAL_WINDOW_SIZE: i64 = 4;
const SETTINGS_MAX_HEADER_LIST_SIZE: i64 = 6;

fn h2_settings() -> Vec<String> {
    use h2_client::Profile;
    [
        (SETTINGS_HEADER_TABLE_SIZE, i64::from(Profile::HEADER_TABLE_SIZE)),
        (SETTINGS_ENABLE_PUSH, i64::from(Profile::ENABLE_PUSH)),
        (SETTINGS_INITIAL_WINDOW_SIZE, i64::from(Profile::INITIAL_WINDOW_SIZE)),
        (SETTINGS_MAX_HEADER_LIST_SIZE, i64::from(Profile::MAX_HEADER_LIST_SIZE)),
    ]
    .into_iter()
    .map(|(id, value)| format!("{id}:{value}"))
    .collect()
}

pub(crate) fn h2_session_begin(log: &NetLog, session_id: usize, host: &str) {
    use h2_client::Profile;
    let source = SourceType::Http2Session;
    let host = format!("{host}:port");
    log.begin_with(source, session_id, "HTTP2_SESSION", &[("host", Param::Text(&host))]);
    log.event(source, session_id, "HTTP2_SESSION_INITIALIZED", &[("protocol", Param::Text("h2"))]);
    let settings = h2_settings();
    log.event(source, session_id, "HTTP2_SESSION_SEND_SETTINGS", &[("settings", Param::List(&settings))]);
    log.event(source, session_id, "HTTP2_SESSION_UPDATE_RECV_WINDOW", &[
        ("delta", Param::Int(i64::from(Profile::CONNECTION_WINDOW_UPDATE))),
        ("window_size", Param::Int(i64::from(Profile::CONNECTION_WINDOW_SIZE))),
    ]);
    log.event(source, session_id, "HTTP2_SESSION_SEND_WINDOW_UPDATE", &[
        ("delta", Param::Int(i64::from(Profile::CONNECTION_WINDOW_UPDATE))),
        ("stream_id", Param::Int(0)),
    ]);
}

fn h2_request_headers<B>(request: &http::Request<B>) -> Vec<String> {
    let uri = request.uri();
    let mut headers = vec![format!(":method: {}", request.method())];
    if let Some(authority) = uri.authority() {
        headers.push(format!(":authority: {authority}"));
    }
    if let Some(scheme) = uri.scheme_str() {
        headers.push(format!(":scheme: {scheme}"));
    }
    let path = uri.path_and_query().map(|value| value.as_str()).filter(|path| !path.is_empty()).unwrap_or("/");
    headers.push(format!(":path: {path}"));
    headers.extend(request.headers().iter().map(|(name, value)| format!("{name}: {}", String::from_utf8_lossy(value.as_bytes()))));
    headers
}

pub(crate) enum H2RequestEnd {
    Headers,
    Data,
}

pub(crate) fn h2_request_sent<B>(
    log: &NetLog,
    session_id: usize,
    request: &http::Request<B>,
    weight: u8,
    stream_id: u32,
    request_end: H2RequestEnd,
) {
    let headers = h2_request_headers(request);
    log.event(SourceType::UrlRequest, 1, "HTTP_TRANSACTION_HTTP2_SEND_REQUEST_HEADERS", &[("headers", Param::List(&headers))]);
    log.event(SourceType::Http2Session, session_id, "HTTP2_SESSION_SEND_HEADERS", &[
        ("exclusive", Param::Bool(true)),
        ("fin", Param::Bool(matches!(request_end, H2RequestEnd::Headers))),
        ("has_priority", Param::Bool(true)),
        ("headers", Param::List(&headers)),
        ("parent_stream_id", Param::Int(0)),
        ("stream_id", Param::Int(i64::from(stream_id))),
        ("weight", Param::Int(i64::from(weight) + 1)),
    ]);
}

pub(crate) fn h2_response(log: &NetLog, session_id: usize, status: u16, stream_id: u32) {
    let source = SourceType::Http2Session;
    let headers = [format!(":status: {status}")];
    log.event(source, session_id, "HTTP2_SESSION_RECV_SETTINGS", &[]);
    log.event(source, session_id, "HTTP2_SESSION_SEND_SETTINGS_ACK", &[]);
    log.event(source, session_id, "HTTP2_SESSION_RECV_HEADERS", &[("headers", Param::List(&headers)), ("stream_id", Param::Int(i64::from(stream_id)))]);
}

pub(crate) fn h2_session_close(log: &NetLog, session_id: usize) {
    let source = SourceType::Http2Session;
    log.event(source, session_id, "HTTP2_SESSION_CLOSE", &[]);
    log.end(source, session_id, "HTTP2_SESSION");
}
