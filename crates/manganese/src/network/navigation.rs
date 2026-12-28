use std::io;
use std::time::{SystemTime, UNIX_EPOCH};

use devtools_endpoint::endpoint::{DocumentCapture, DocumentDecision, EventPublisher,
    FetchPriority, FetchRequest, FetchResource, FulfilledDocument, monotonic_timestamp};
use devtools_endpoint::handler::Session;
use devtools_endpoint::registry::{IdSource, RandomIds};
use devtools_endpoint::json::{Json, pretty, protocol_string};
use http1::http_util::{is_valid_header_name, is_valid_header_value};
use http1::request_url::RequestUrl;
use http1::response_headers::{HttpResponseHeaders, is_cookie_response_header};
use url_parser::{Position, Url};
use web_protocol::MAX_HTML;

use super::{Kind, Response, transport};

pub struct Loading {
    pub stop: devtools_endpoint::endpoint::NavigationStop,
    pub events: EventPublisher,
    pub frame: String,
    pub loader: String,
}

pub struct Navigation<'a> {
    kind: Kind,
    request: String,
    events: &'a EventPublisher,
    frame: &'a str,
    loader: &'a str,
    capture: Option<DocumentCapture>,
    redirect: Option<String>,
}

fn string(value: &str) -> String {
    let mut quoted = String::new();
    protocol_string(value, &mut quoted);
    quoted
}

fn headers(fields: &[(&[u8], &[u8])]) -> String {
    let mut result = std::collections::BTreeMap::new();
    for &(name, value) in fields {
        if is_cookie_response_header(name) { continue; }
        let name = String::from_utf8_lossy(name).into_owned();
        let value = String::from_utf8_lossy(value);
        let prior = result.entry(name).or_insert_with(String::new);
        if !prior.is_empty() { prior.push('\n'); }
        prior.push_str(&value);
    }
    pretty(&Json::Dict(result.into_iter().map(|(name, value)| (name, Json::Str(value))).collect()))
}

fn response_info(
    url: &Url, head: &HttpResponseHeaders, mime: &[u8], size: usize, transfer: Option<super::connection::Transfer>,
) -> String {
    let (id, reused) = transfer.map_or((0, false), |link| (link.id, link.reused));
    let version = head.version();
    let protocol = if version.major == 2 { "h2".to_owned() } else { format!("http/{}.{}", version.major, version.minor) };
    let status = head.response_code();
    let phrase = head.status_line().splitn(3, |&c| c == b' ').nth(2).unwrap_or_default();
    let essence = mime.split(|&c| c == b';').next().unwrap_or_default();
    let security = if url.scheme() == "https" { "secure" } else { "insecure" };
    format!(
        r#"{{"url":{},"status":{status},"statusText":{},"headers":{},"mimeType":{},"charset":"","connectionReused":{reused},"connectionId":{id},"fromDiskCache":false,"encodedDataLength":{size},"protocol":"{protocol}","securityState":"{security}"}}"#,
        string(&url[..Position::AfterQuery]), string(&String::from_utf8_lossy(phrase)),
        headers(&head.header_lines()), string(&String::from_utf8_lossy(essence))
    )
}

fn fulfill(input: FulfilledDocument) -> io::Result<Response> {
    if !(200..=599).contains(&input.status) || !is_valid_header_value(input.phrase.as_bytes())
        || input.body.len() > MAX_HTML { return Err(io::ErrorKind::InvalidData.into()); }
    let mut raw = format!("HTTP/1.1 {} {}\0", input.status, input.phrase).into_bytes();
    for (name, value) in input.headers {
        if !is_valid_header_name(&name) || !is_valid_header_value(&value) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        raw.extend_from_slice(&name);
        raw.extend_from_slice(b": ");
        raw.extend_from_slice(&value);
        raw.push(0);
    }
    raw.push(0);
    if raw.len() > super::wire::HEAD { return Err(io::ErrorKind::InvalidData.into()); }
    let head = HttpResponseHeaders::from_mojo(&raw).ok_or(io::ErrorKind::InvalidData)?;
    if !super::codings(&head)?.is_empty() {
        return Err(io::Error::new(io::ErrorKind::Unsupported, "net::ERR_CONTENT_DECODING_FAILED"));
    }
    Ok(Response { encoded_len: input.body.len(), body: input.body, head, certificates: Vec::new() })
}

fn rejected(code: i32) -> io::Error {
    let name = match code {
        -3 => "ERR_ABORTED",
        -7 => "ERR_TIMED_OUT",
        -10 => "ERR_ACCESS_DENIED",
        -20 => "ERR_BLOCKED_BY_CLIENT",
        -27 => "ERR_BLOCKED_BY_RESPONSE",
        -102 => "ERR_CONNECTION_REFUSED",
        -104 => "ERR_CONNECTION_FAILED",
        -105 => "ERR_NAME_NOT_RESOLVED",
        -106 => "ERR_INTERNET_DISCONNECTED",
        -109 => "ERR_ADDRESS_UNREACHABLE",
        _ => http1::net_error::NetError::from_code(i64::from(code)).map_or("ERR_FAILED", |error| error.name()),
    };
    io::Error::other(format!("net::{name}"))
}

impl<'a> Navigation<'a> {
    pub fn start(events: &'a EventPublisher, frame: &'a str, loader: &'a str) -> Self {
        Self::new(events, frame, loader, Kind::Document)
    }

    pub(super) fn new(events: &'a EventPublisher, frame: &'a str, loader: &'a str, kind: Kind) -> Self {
        let request = if kind == Kind::Document { loader.to_owned() } else { RandomIds.target_id() };
        Self { events, frame, loader, kind, request, capture: None, redirect: None }
    }

    pub(super) fn kind(&self) -> Kind { self.kind }

    fn resource_type(&self) -> FetchResource {
        match self.kind {
            Kind::Document => FetchResource::Document,
            Kind::Xhr => FetchResource::Xhr,
            Kind::Script => FetchResource::Script,
            Kind::Style => FetchResource::Stylesheet,
        }
    }

    fn publish(&self, method: &str, extra: &str) {
        let event = format!(
            r#"{{"method":"Network.{method}","params":{{"requestId":"{}","timestamp":{},{} }}}}"#,
            self.request, monotonic_timestamp(), extra
        );
        self.events.publish(&Session::Page(self.frame.to_owned()), &event);
    }

    pub(super) async fn intercept(&mut self, url: &Url, parsed: &RequestUrl, cache_load: http1::request::CacheLoad, base: &super::Document)
        -> io::Result<Option<Response>> {
        let fragment = url.fragment().map_or_else(String::new, |value| format!(r#","urlFragment":{}"#, string(&format!("#{value}"))));
        let url = &url[..Position::AfterQuery];
        let document = if self.kind == Kind::Document { url } else { &base.url[..Position::AfterQuery] };
        let (initiator, priority) = match self.kind {
            Kind::Document => (r#"{"type":"other"}"#.to_owned(), FetchPriority::VeryHigh),
            Kind::Xhr => (r#"{"type":"script"}"#.to_owned(), FetchPriority::High),
            Kind::Script | Kind::Style => (
                format!(r#"{{"type":"parser","url":{}}}"#, string(document)),
                if self.kind == Kind::Style { FetchPriority::VeryHigh } else { FetchPriority::High },
            ),
        };
        let mut fields = transport::headers(self.kind, parsed, &base.agent);
        fields.extend(cache_load.headers().iter().map(|&(name, value)| (name.to_vec(), value.to_vec())));
        if self.kind != Kind::Document { fields.push((b"Referer".to_vec(), document.as_bytes().to_vec())); }
        let fields: Vec<_> = fields.iter().map(|(name, value)| (name.as_slice(), value.as_slice())).collect();
        let wall = SystemTime::now().duration_since(UNIX_EPOCH).map_err(io::Error::other)?.as_secs_f64();
        let redirect = self.redirect.take().map_or_else(String::new, |prior| format!(r#","redirectResponse":{prior}"#));
        if self.capture.is_none() {
            self.capture = Some(match self.kind {
                Kind::Document => self.events.observe_document(self.frame, self.loader),
                Kind::Xhr => self.events.observe_resource(self.frame, self.loader, &self.request)?,
                Kind::Style | Kind::Script => self.events.observe_parser_resource(self.frame, self.loader, &self.request)?,
            });
        }
        self.publish("requestWillBeSent", &format!(
            r#""loaderId":"{}","frameId":"{}","type":"{}","documentURL":{},"wallTime":{wall},"request":{{"url":{}{fragment},"method":"GET","headers":{},"initialPriority":"{priority}","referrerPolicy":"strict-origin-when-cross-origin"}},"initiator":{initiator},"redirectHasExtraInfo":false{redirect}"#,
            self.loader, self.frame, self.resource_type(), string(document), string(url), headers(&fields)
        ));
        let request = FetchRequest {
            frame: self.frame, network_id: &self.request, resource: self.resource_type(), priority, url, headers: &fields,
        };
        let action = self.events.pause_request(self.frame, request).await;
        match action {
            DocumentDecision::Fulfill(input) => fulfill(input).map(Some),
            DocumentDecision::Fail(code) => Err(rejected(code)),
            DocumentDecision::Continue(_) => Ok(None),
        }
    }

    pub(super) fn served_from_cache(&mut self) {
        self.events.publish(&Session::Page(self.frame.to_owned()), &format!(
            r#"{{"method":"Network.requestServedFromCache","params":{{"requestId":"{}"}}}}"#, self.request
        ));
    }

    pub(super) fn received(&mut self, url: &Url, response: &Response, transfer: Option<super::connection::Transfer>) {
        let mime = response.head.normalized_header(b"Content-Type").unwrap_or_default();
        let size = response.encoded_len;
        let info = response_info(url, &response.head, &mime, size, transfer);
        if http1::redirect::is_redirect_status(response.head.response_code()) {
            self.redirect = Some(info);
            return;
        }
        self.publish("responseReceived", &format!(
            r#""loaderId":"{}","frameId":"{}","type":"{}","hasExtraInfo":false,"response":{info}"#,
            self.loader, self.frame, self.resource_type()
        ));
        let capture = self.capture.as_ref().expect("a document response follows its request");
        capture.receive_chunk(&response.body, monotonic_timestamp());
        capture.finish(&mime, &response.body);
        self.publish("loadingFinished", &format!(r#""encodedDataLength":{size}"#));
        if self.kind != Kind::Document { self.capture = None; }
    }

    pub(super) fn failed(&mut self, error: &io::Error) {
        let Some(capture) = self.capture.take() else { return; };
        capture.fail();
        let canceled = matches!(error.kind(), io::ErrorKind::Interrupted | io::ErrorKind::ConnectionAborted);
        let message = if canceled { "net::ERR_ABORTED".into() } else { error.to_string() };
        self.publish("loadingFailed", &format!(
            r#""type":"{}","errorText":{},"canceled":{canceled}"#, self.resource_type(), string(&message)
        ));
    }

    pub fn commit(mut self) {
        if let Some(capture) = self.capture.take() { capture.commit(); }
    }
}

impl Drop for Navigation<'_> {
    fn drop(&mut self) {
        if self.kind != Kind::Document && self.capture.is_some() {
            self.failed(&io::ErrorKind::ConnectionAborted.into());
        }
    }
}

#[test]
fn response_metadata_uses_the_negotiated_protocol_and_omits_cookies() {
    for (version, expected) in [("1.0", "http/1.0"), ("1.1", "http/1.1"), ("2.0", "h2")] {
        let raw = format!("HTTP/{version} 200 OK\0set-cookie: sid=private\0server: local\0\0");
        let head = HttpResponseHeaders::from_mojo(raw.as_bytes()).unwrap();
        let url = Url::parse("https://example.test/doc#part").unwrap();
        let transfer = super::connection::Transfer { id: 34, reused: expected == "h2" };
        let data = response_info(&url, &head, b"text/html; charset=UTF-8", 41, Some(transfer));
        let v: serde_json::Value = serde_json::from_str(&data).unwrap();
        assert_eq!(v["protocol"], expected);
        assert_eq!(v["connectionId"], 34);
        assert_eq!(v["connectionReused"], expected == "h2");
        assert_eq!(v["headers"], serde_json::json!({"server":"local"}));
        assert_eq!(v["url"], "https://example.test/doc");
        assert_eq!(v["encodedDataLength"], 41);
    }
}
