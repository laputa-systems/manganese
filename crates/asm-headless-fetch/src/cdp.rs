use std::cell::RefCell;
use std::fmt::Write as _;

use http1::response_headers::HttpResponseHeaders;

pub const ERR_FAILED: i32 = -2;
pub const ERR_ABORTED: i32 = -3;
pub(crate) const ERR_ALPN_NEGOTIATION_FAILED: i32 = -122;
pub(crate) const ERR_HTTP2_PROTOCOL_ERROR: i32 = -337;
pub(crate) const ERR_HTTP2_SERVER_REFUSED_STREAM: i32 = -351;
pub(crate) const ERR_HTTP_1_1_REQUIRED: i32 = -365;

#[derive(Debug)]
struct Request {
    method: String,
    url: String,
    resource_type: &'static str,
}

#[derive(Debug, Default)]
struct State {
    request: Option<Request>,
    terminal: bool,
    events: Vec<String>,
}

#[derive(Debug)]
pub(crate) struct ResponseHead {
    pub status: i32,
    pub is_attachment: bool,
}

/// Records the CDP `Network` events one request produces.
#[derive(Debug)]
pub struct Cdp {
    enabled: bool,
    state: RefCell<State>,
    response_head: Option<smol::channel::Sender<ResponseHead>>,
}

impl Default for Cdp {
    fn default() -> Self {
        Self::disabled()
    }
}

impl Cdp {
    pub fn enabled() -> Self {
        Cdp { enabled: true, state: RefCell::new(State::default()), response_head: None }
    }

    pub fn disabled() -> Self {
        Cdp { enabled: false, state: RefCell::new(State::default()), response_head: None }
    }

    pub(crate) fn with_response_head(response_head: smol::channel::Sender<ResponseHead>) -> Self {
        Cdp { enabled: true, state: RefCell::new(State::default()), response_head: Some(response_head) }
    }

    pub fn render(&self) -> Vec<String> {
        self.state.borrow().events.clone()
    }

    pub fn request_will_be_sent(&self, method: &str, url: &str) {
        self.request_started(method, url, "Document");
    }

    pub(crate) fn fetch_request_will_be_sent(&self, method: &str, url: &str) {
        self.request_started(method, url, "Fetch");
    }

    fn request_started(&self, method: &str, url: &str, resource_type: &'static str) {
        if !self.enabled {
            return;
        }
        let mut state = self.state.borrow_mut();
        assert!(state.request.is_none() && !state.terminal, "one CDP request per recorder");
        let line = format!(
            "{{\"kind\":\"Network.requestWillBeSent\",\"method\":{},\"url\":{},\"type\":\"{resource_type}\"}}",
            string(method),
            string(url)
        );
        state.events.push(line);
        state.request = Some(Request { method: method.to_owned(), url: url.to_owned(), resource_type });
    }

    pub fn response_received(&self, status: i32, mime_type: &str, protocol: &str, from_disk_cache: bool) {
        if !self.enabled {
            return;
        }
        let extra = format!(
            ",\"status\":{status},\"mimeType\":{},\"protocol\":{},\"fromDiskCache\":{from_disk_cache}",
            string(mime_type),
            string(protocol)
        );
        let mut state = self.state.borrow_mut();
        let line = render(&state, "Network.responseReceived", &extra);
        state.events.push(line);
    }

    pub(crate) fn response_received_head(&self, status: i32, mime_type: &str, protocol: &str, from_disk_cache: bool, _status_text: &str, headers: &[(&[u8], &[u8])]) {
        self.response_received(status, mime_type, protocol, from_disk_cache);
        if let Some(head) = &self.response_head {
            let is_attachment = headers.iter().any(|(name, value)| {
                name.eq_ignore_ascii_case(b"content-disposition")
                    && value.split(|byte| *byte == b';').next().is_some_and(|kind| kind.trim_ascii().eq_ignore_ascii_case(b"attachment"))
            });
            head.try_send(ResponseHead { status, is_attachment }).expect("the response head has a waiting receiver");
        }
    }

    pub fn loading_finished(&self, encoded_data_length: usize) {
        self.terminal("Network.loadingFinished", &format!(",\"encodedDataLength\":{encoded_data_length}"));
    }

    pub fn loading_failed(&self, error_text: &str, canceled: bool) {
        self.terminal("Network.loadingFailed", &format!(",\"errorText\":{},\"canceled\":{canceled}", string(error_text)));
    }

    pub(crate) fn cancel_if_pending(&self) {
        if !self.enabled {
            return;
        }
        let mut state = self.state.borrow_mut();
        if state.request.is_some() && !state.terminal {
            let extra = format!(",\"errorText\":{},\"canceled\":true", string(&error_text(ERR_ABORTED)));
            let line = render(&state, "Network.loadingFailed", &extra);
            state.terminal = true;
            state.events.push(line);
        }
    }

    fn terminal(&self, kind: &str, extra: &str) {
        if !self.enabled {
            return;
        }
        let mut state = self.state.borrow_mut();
        let line = render(&state, kind, extra);
        state.terminal = true;
        state.events.push(line);
    }
}

fn render(state: &State, kind: &str, extra: &str) -> String {
    let request = state.request.as_ref().expect("a CDP event follows requestWillBeSent");
    assert!(!state.terminal, "a CDP request has one terminal event");
    format!("{{\"kind\":\"{kind}\",\"method\":{},\"url\":{},\"type\":\"{}\"{extra}}}", string(&request.method), string(&request.url), request.resource_type)
}

fn string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for character in value.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other if (other as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", other as u32);
            }
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// Chromium's `response.mimeType`: the lowercased `Content-Type` media type without parameters, empty when absent.
pub fn media_type(value: &[u8]) -> String {
    String::from_utf8_lossy(value).split(';').next().unwrap_or_default().trim().to_ascii_lowercase()
}

/// The bytes Chromium counts for an HTTP/1 response: its header block on the wire plus the body it read.
pub fn encoded_data_length(headers: &HttpResponseHeaders, body: usize) -> usize {
    let head = headers.status_line().len()
        + headers.header_lines().iter().map(|(name, value)| name.len() + 2 + value.len() + 2).sum::<usize>()
        + 4;
    head + body
}

/// Chromium's CDP `errorText` spelling for a net error code; unknown codes use `net::ERR_FAILED`, as `net::ErrorToShortString` does.
pub fn error_text(code: i32) -> String {
    format!("net::{}", error_name(code))
}

fn error_name(code: i32) -> &'static str {
    if let Some(error) = http1::net_error::NetError::from_code(i64::from(code)) {
        return error.name();
    }
    match code {
        ERR_ABORTED => "ERR_ABORTED",
        -7 => "ERR_TIMED_OUT",
        -15 => "ERR_SOCKET_NOT_CONNECTED",
        -102 => "ERR_CONNECTION_REFUSED",
        -106 => "ERR_INTERNET_DISCONNECTED",
        -107 => "ERR_SSL_PROTOCOL_ERROR",
        -109 => "ERR_ADDRESS_UNREACHABLE",
        -113 => "ERR_SSL_VERSION_OR_CIPHER_MISMATCH",
        -117 => "ERR_BAD_SSL_CLIENT_AUTH_CERT",
        -120 => "ERR_SOCKS_CONNECTION_FAILED",
        ERR_ALPN_NEGOTIATION_FAILED => "ERR_ALPN_NEGOTIATION_FAILED",
        -125 => "ERR_SSL_DECOMPRESSION_FAILURE_ALERT",
        -126 => "ERR_SSL_BAD_RECORD_MAC_ALERT",
        -130 => "ERR_PROXY_CONNECTION_FAILED",
        -153 => "ERR_SSL_DECRYPT_ERROR_ALERT",
        -159 => "ERR_SSL_UNRECOGNIZED_NAME_ALERT",
        -167 => "ERR_SSL_SERVER_CERT_BAD_FORMAT",
        -180 => "ERR_TLS13_DOWNGRADE_DETECTED",
        -200 => "ERR_CERT_COMMON_NAME_INVALID",
        -201 => "ERR_CERT_DATE_INVALID",
        -202 => "ERR_CERT_AUTHORITY_INVALID",
        -204 => "ERR_CERT_NO_REVOCATION_MECHANISM",
        -205 => "ERR_CERT_UNABLE_TO_CHECK_REVOCATION",
        -206 => "ERR_CERT_REVOKED",
        -207 => "ERR_CERT_INVALID",
        -208 => "ERR_CERT_WEAK_SIGNATURE_ALGORITHM",
        -210 => "ERR_CERT_NON_UNIQUE_NAME",
        -211 => "ERR_CERT_WEAK_KEY",
        -212 => "ERR_CERT_NAME_CONSTRAINT_VIOLATION",
        -213 => "ERR_CERT_VALIDITY_TOO_LONG",
        -217 => "ERR_CERT_KNOWN_INTERCEPTION_BLOCKED",
        ERR_HTTP2_PROTOCOL_ERROR => "ERR_HTTP2_PROTOCOL_ERROR",
        ERR_HTTP2_SERVER_REFUSED_STREAM => "ERR_HTTP2_SERVER_REFUSED_STREAM",
        ERR_HTTP_1_1_REQUIRED => "ERR_HTTP_1_1_REQUIRED",
        _ => "ERR_FAILED",
    }
}

#[cfg(test)]
mod tests {
    use super::error_text;

    #[test]
    fn an_unmapped_net_error_renders_as_err_failed() {
        assert_eq!(error_text(-9999), "net::ERR_FAILED");
    }
}
