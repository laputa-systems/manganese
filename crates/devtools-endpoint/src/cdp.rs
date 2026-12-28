use std::sync::Arc;

use crate::dispatchable::Dispatchable;
use crate::dispatchable::Field;
use crate::dispatchable::FieldKind;
use crate::dispatchable::FieldValue;
use crate::dispatchable::deserialize_params;
use crate::handler::Session;
use crate::json::protocol_string;
use crate::json_parser::to_cbor;
use crate::method_inventory::{self, Route};
use crate::registry::Registry;
use crate::registry::Target;
use crate::registry::DiscoveryFilter;
use crate::cbor::{Token, Tokenizer};
use url_parser::Url;
use base64::Engine as _;
use crate::fetch_interception::{FetchResource, FetchSettings, FulfilledDocument, RequestDecision, RequestPattern};

const PARSE_ERROR: i32 = -32700;
const INVALID_REQUEST: i32 = -32600;
const METHOD_NOT_FOUND: i32 = -32601;
const INVALID_PARAMS: i32 = -32602;
const SESSION_NOT_FOUND: i32 = -32001;
const TARGET_NOT_FOUND: &str = "No target with given id found";

/// What `Browser.getVersion` and `/json/version` report about the browser.
#[derive(Clone, Debug)]
pub struct Identity {
    pub protocol_version: String,
    pub product: String,
    pub revision: String,
    pub user_agent: String,
    pub js_version: String,
}

/// Chromium's answer to one DevTools command.
#[derive(Debug)]
pub struct Answer {
    pub reply: Vec<u8>,
    /// Whether the command enabled the `Network` domain, whose events the session then receives.
    pub enabled_network: bool,
}

struct Reply {
    call_id: Option<i32>,
    body: Result<String, (i32, String, Option<String>)>,
}

impl Reply {
    fn error(call_id: Option<i32>, code: i32, message: impl Into<String>) -> Self {
        Self { call_id, body: Err((code, message.into(), None)) }
    }

    fn serialize(self) -> Vec<u8> {
        let mut out = String::from("{");
        if let Some(id) = self.call_id {
            out.push_str(&format!("\"id\":{id},"));
        }
        match self.body {
            Ok(result) => out.push_str(&format!("\"result\":{result}")),
            Err((code, message, data)) => {
                out.push_str(&format!("\"error\":{{\"code\":{code},\"message\":"));
                protocol_string(&message, &mut out);
                if let Some(data) = data {
                    out.push_str(",\"data\":");
                    protocol_string(&data, &mut out);
                }
                out.push('}');
            }
        }
        out.push('}');
        out.into_bytes()
    }
}

pub(crate) enum DownloadCommand {
    Set(crate::endpoint::DownloadBehavior, bool),
    Cancel(String),
}

pub(crate) fn unknown_download(id: i32) -> Vec<u8> {
    Reply::error(Some(id), INVALID_PARAMS, "No download item found for the given GUID").serialize()
}

pub(crate) fn download_command(message: &[u8], attached: bool, has_context: impl FnOnce(&str) -> bool) -> Option<Result<(i32, DownloadCommand), Vec<u8>>> {
    use crate::endpoint::DownloadBehavior;
    let cbor = to_cbor(message).ok()?;
    let command = Dispatchable::parse(&cbor).ok()?;
    if !attached && !command.session_id().is_empty() { return None; }
    let id = command.call_id()?;
    let field = match command.method() {
        b"Browser.setDownloadBehavior" => "behavior",
        b"Browser.cancelDownload" => "guid",
        _ => return None,
    };
    let fields = [
        Field { name: field, kind: FieldKind::String, optional: false },
        Field { name: "browserContextId", kind: FieldKind::String, optional: true },
        Field { name: "downloadPath", kind: FieldKind::String, optional: true },
        Field { name: "eventsEnabled", kind: FieldKind::Bool, optional: true },
    ];
    let values = match deserialize_params(command.params(), if field == "guid" { &fields[..2] } else { &fields }) {
        Ok(values) => values,
        Err(data) => return Some(Err(Reply { call_id: Some(id), body: Err((INVALID_PARAMS, "Invalid parameters".into(), Some(data))) }.serialize())),
    };
    if let Some(other) = string_field(&values, 1) && !has_context(other) {
        return Some(Err(Reply::error(Some(id), INVALID_PARAMS, &format!("Failed to find browser context for id {other}")).serialize()));
    }
    let value = string_field(&values, 0)?;
    if field == "guid" { return Some(Ok((id, DownloadCommand::Cancel(value.to_owned())))); }
    let behavior = match value {
        "allow" => DownloadBehavior::Allow, "allowAndName" => DownloadBehavior::AllowAndName,
        "deny" => DownloadBehavior::Deny, _ => DownloadBehavior::HeadlessDefault,
    };
    if matches!(behavior, DownloadBehavior::Allow | DownloadBehavior::AllowAndName) {
        match string_field(&values, 2) {
            Some(crate::endpoint::DOWNLOAD_DIRECTORY) => {}
            Some(_) => return Some(Err(Reply::error(Some(id), INVALID_PARAMS, "Download path is outside the appliance share").serialize())),
            None => return Some(Err(Reply::error(Some(id), INVALID_PARAMS, "downloadPath not provided").serialize())),
        }
    }
    let events = values[3] == Some(FieldValue::Bool(true));
    Some(Ok((id, DownloadCommand::Set(behavior, events))))
}

pub(crate) enum SessionControl {
    EnableNetwork { resource: Option<i32>, total: Option<i32> },
    ResponseBody(String),
    StreamResource(String),
    CacheDisabled(bool),
    DisableNetwork,
    ClearCache,
    PageEnabled(bool),
    LifecycleEnabled(bool),
}

/// Whether DevTools sessions may override the browser's navigator and HTTP identity.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UserAgentPolicy {
    Configurable,
    NativeOnly,
}

/// A parsed emulation request. Empty values restore the corresponding browser default.
pub struct UserAgentOverride {
    pub agent: String,
    pub language: Option<String>,
    pub platform: Option<String>,
    pub has_metadata: bool,
    pub(crate) message: Vec<u8>,
}

impl std::fmt::Debug for UserAgentOverride {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserAgentOverride").field("has_metadata", &self.has_metadata).finish_non_exhaustive()
    }
}

pub(crate) enum RendererOverride {
    Metrics(Vec<u8>),
    ClearMetrics,
    UserAgent(Arc<UserAgentOverride>),
}

const USER_AGENT_METHOD: &str = "Network.setUserAgentOverride";
const DEVICE_METRICS_METHOD: &str = "Emulation.setDeviceMetricsOverride";
const CLEAR_METRICS_METHOD: &str = "Emulation.clearDeviceMetricsOverride";

impl RendererOverride {
    pub(crate) fn method(&self) -> &'static str {
        match self {
            Self::Metrics(_) => DEVICE_METRICS_METHOD,
            Self::ClearMetrics => CLEAR_METRICS_METHOD,
            Self::UserAgent(_) => USER_AGENT_METHOD,
        }
    }
}

pub(crate) fn renderer_override(message: &[u8], attached: bool, policy: UserAgentPolicy) -> Option<Result<(i32, RendererOverride), Vec<u8>>> {
    let cbor = to_cbor(message).ok()?;
    let command = Dispatchable::parse(&cbor).ok()?;
    if !attached && !command.session_id().is_empty() { return None; }
    let id = command.call_id()?;
    let change = match std::str::from_utf8(command.method()).ok()? {
        DEVICE_METRICS_METHOD => device_metrics(&command, id, message),
        CLEAR_METRICS_METHOD => Ok(RendererOverride::ClearMetrics),
        USER_AGENT_METHOD | "Emulation.setUserAgentOverride" => match policy {
            UserAgentPolicy::Configurable => user_agent(&command, id, message),
            UserAgentPolicy::NativeOnly => Err(Reply::error(Some(id), -32000, "User agent overrides disabled at launch").serialize()),
        },
        _ => return None,
    };
    Some(change.map(|change| (id, change)))
}

fn device_metrics(command: &Dispatchable<'_>, id: i32, message: &[u8]) -> Result<RendererOverride, Vec<u8>> {
    use FieldKind::{Bool, Double, Int, Object, String as Text};
    let fields = [
        Field { name: "width", kind: Int, optional: false },
        Field { name: "height", kind: Int, optional: false },
        Field { name: "deviceScaleFactor", kind: Double, optional: false },
        Field { name: "mobile", kind: Bool, optional: false },
        Field { name: "scale", kind: Double, optional: true },
        Field { name: "screenWidth", kind: Int, optional: true },
        Field { name: "screenHeight", kind: Int, optional: true },
        Field { name: "positionX", kind: Int, optional: true },
        Field { name: "positionY", kind: Int, optional: true },
        Field { name: "dontSetVisibleSize", kind: Bool, optional: true },
        Field { name: "screenOrientation", kind: Object, optional: true },
        Field { name: "viewport", kind: Object, optional: true },
        Field { name: "displayFeature", kind: Object, optional: true },
        Field { name: "devicePosture", kind: Object, optional: true },
        Field { name: "scrollbarType", kind: Text, optional: true },
        Field { name: "screenOrientationLockEmulation", kind: Bool, optional: true },
        Field { name: "viewportMeta", kind: Text, optional: true },
        Field { name: "textLayoutMode", kind: Text, optional: true },
    ];
    let values = match deserialize_params(command.params(), &fields) {
        Ok(values) => values,
        Err(data) => return Err(Reply { call_id: Some(id), body: Err((INVALID_PARAMS, "Invalid parameters".into(), Some(data))) }.serialize()),
    };
    let int = |index: usize| match values[index] { Some(FieldValue::Int(n)) => n, _ => 0 };
    let double = |index: usize, default| match values[index] { Some(FieldValue::Double(n)) => n, _ => default };
    let (width, height, screen_width, screen_height) = (int(0), int(1), int(5), int(6));
    let (x, y, scale, ratio) = (int(7), int(8), double(4, 1.0), double(2, 0.0));
    let supported = |value: i32| (0..=10_000_000).contains(&value);
    let error = if !supported(screen_width) || !supported(screen_height) {
        "Screen width and height values must be positive, not greater than 10000000"
    } else if !(0..=screen_width).contains(&x) || !(0..=screen_height).contains(&y) {
        "View position should be on the screen"
    } else if !supported(width) || !supported(height) {
        "Width and height values must be positive, not greater than 10000000"
    } else if ratio < 0.0 || !(ratio as f32).is_finite() {
        "deviceScaleFactor must be non-negative"
    } else if scale <= 0.0 || scale > 10.0 {
        "scale must be positive, not greater than 10"
    } else if message.len() > 32 << 10 {
        "Device metrics override is too large"
    } else if screen_width != 0 || screen_height != 0 || x != 0 || y != 0
        || matches!(values[9], Some(FieldValue::Bool(true))) || values[10..].iter().any(Option::is_some) {
        "Unsupported device metrics option"
    } else {
        return Ok(RendererOverride::Metrics(message.to_vec()));
    };
    Err(Reply::error(Some(id), INVALID_PARAMS, error).serialize())
}

fn user_agent(command: &Dispatchable<'_>, id: i32, message: &[u8]) -> Result<RendererOverride, Vec<u8>> {
    let fields = [
        Field { name: "userAgent", kind: FieldKind::String, optional: false },
        Field { name: "acceptLanguage", kind: FieldKind::String, optional: true },
        Field { name: "platform", kind: FieldKind::String, optional: true },
        Field { name: "userAgentMetadata", kind: FieldKind::Object, optional: true },
    ];
    let values = match deserialize_params(command.params(), &fields) {
        Ok(values) => values,
        Err(data) => return Err(Reply { call_id: Some(id), body: Err((INVALID_PARAMS, "Invalid parameters".into(), Some(data))) }.serialize()),
    };
    let agent = string_field(&values, 0).expect("userAgent is required");
    let language = string_field(&values, 1);
    for (value, name) in [(Some(agent), "userAgent"), (language, "acceptLanguage")] {
        if value.is_some_and(|value| value.bytes().any(|byte| matches!(byte, 0 | b'\r' | b'\n'))) {
            return Err(Reply::error(Some(id), INVALID_PARAMS, format!("Invalid characters found in {name}")).serialize());
        }
    }
    if agent.is_empty() && values[3].is_some() {
        return Err(Reply::error(Some(id), INVALID_PARAMS, "Empty userAgent invalid with userAgentMetadata provided").serialize());
    }
    if message.len() > 32 << 10 {
        return Err(Reply::error(Some(id), INVALID_PARAMS, "User-agent override is too large").serialize());
    }
    Ok(RendererOverride::UserAgent(Arc::new(UserAgentOverride {
        agent: agent.to_owned(), language: language.map(str::to_owned),
        platform: string_field(&values, 2).map(str::to_owned), has_metadata: values[3].is_some(),
        message: message.to_vec(),
    })))
}

pub(crate) fn extra_headers_command(message: &[u8], attached: bool) -> Option<Result<(i32, Vec<(Vec<u8>, Vec<u8>)>), Vec<u8>>> {
    let cbor = to_cbor(message).ok()?;
    let command = Dispatchable::parse(&cbor).ok()?;
    if command.method() != b"Network.setExtraHTTPHeaders" || (!attached && !command.session_id().is_empty()) { return None; }
    let id = command.call_id()?;
    let fields = [Field { name: "headers", kind: FieldKind::Object, optional: false }];
    let values = match deserialize_params(command.params(), &fields) {
        Ok(values) => values,
        Err(data) => return Some(Err(Reply { call_id: Some(id), body: Err((INVALID_PARAMS, "Invalid parameters".into(), Some(data))) }.serialize())),
    };
    let Some(FieldValue::Object(ref object)) = values[0] else { unreachable!("the headers object is required") };
    let mut tokenizer = Tokenizer::new(object);
    tokenizer.enter_envelope();
    tokenizer.next();
    let mut headers = Vec::new();
    while tokenizer.token() != Token::Stop {
        let name = match tokenizer.token() {
            Token::String8 => tokenizer.string8().to_vec(),
            Token::String16 => tokenizer.string16().into_bytes(),
            _ => unreachable!("JSON object keys are strings"),
        };
        tokenizer.next();
        let value = match tokenizer.token() {
            Token::String8 => tokenizer.string8().to_vec(),
            Token::String16 => tokenizer.string16().into_bytes(),
            _ => return Some(Err(Reply::error(Some(id), INVALID_PARAMS, "Invalid header value, string expected").serialize())),
        };
        if name.is_empty() || !name.iter().all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(byte)) {
            return Some(Err(Reply::error(Some(id), INVALID_PARAMS, "Invalid header name").serialize()));
        }
        if value.iter().any(|byte| matches!(byte, 0 | b'\r' | b'\n')) {
            return Some(Err(Reply::error(Some(id), INVALID_PARAMS, "Invalid header value").serialize()));
        }
        headers.push((name, value));
        tokenizer.next();
    }
    Some(Ok((id, headers)))
}

pub(crate) enum FetchCommand {
    Enable(FetchSettings),
    Disable,
    Resolve { request: String, decision: RequestDecision },
    ContinueWithAuth { request: String, response: crate::endpoint::AuthenticationResponse },
}

const FETCH_PATTERN: FieldKind = FieldKind::ObjectWith(&[
    Field { name: "urlPattern", kind: FieldKind::String, optional: true },
    Field { name: "resourceType", kind: FieldKind::String, optional: true },
    Field { name: "requestStage", kind: FieldKind::String, optional: true },
]);

const FETCH_HEADER: FieldKind = FieldKind::ObjectWith(&[
    Field { name: "name", kind: FieldKind::String, optional: false },
    Field { name: "value", kind: FieldKind::String, optional: false },
]);

pub(crate) fn fetch_command(message: &[u8], attached: bool) -> Option<Result<(i32, FetchCommand), Vec<u8>>> {
    let cbor = to_cbor(message).ok()?;
    let command = Dispatchable::parse(&cbor).ok()?;
    if !attached && !command.session_id().is_empty() { return None; }
    let id = command.call_id()?;
    let fields = match command.method() {
        b"Fetch.enable" => &[
            Field { name: "patterns", kind: FieldKind::ArrayOf(&FETCH_PATTERN), optional: true },
            Field { name: "handleAuthRequests", kind: FieldKind::Bool, optional: true },
        ][..],
        b"Fetch.disable" => &[],
        b"Fetch.continueRequest" => &[
            Field { name: "requestId", kind: FieldKind::String, optional: false },
            Field { name: "url", kind: FieldKind::String, optional: true },
            Field { name: "method", kind: FieldKind::String, optional: true },
            Field { name: "postData", kind: FieldKind::String, optional: true },
            Field { name: "headers", kind: FieldKind::Array, optional: true },
            Field { name: "interceptResponse", kind: FieldKind::Bool, optional: true },
        ][..],
        b"Fetch.continueWithAuth" => &[
            Field { name: "requestId", kind: FieldKind::String, optional: false },
            Field { name: "authChallengeResponse", kind: FieldKind::Object, optional: false },
        ][..],
        b"Fetch.fulfillRequest" => &[
            Field { name: "requestId", kind: FieldKind::String, optional: false },
            Field { name: "responseCode", kind: FieldKind::Int, optional: false },
            Field { name: "responseHeaders", kind: FieldKind::ArrayOf(&FETCH_HEADER), optional: true },
            Field { name: "binaryResponseHeaders", kind: FieldKind::String, optional: true },
            Field { name: "body", kind: FieldKind::String, optional: true },
            Field { name: "responsePhrase", kind: FieldKind::String, optional: true },
        ][..],
        b"Fetch.failRequest" => &[
            Field { name: "requestId", kind: FieldKind::String, optional: false },
            Field { name: "errorReason", kind: FieldKind::String, optional: false },
        ][..],
        _ => return None,
    };
    let values = match deserialize_params(command.params(), fields) {
        Ok(values) => values,
        Err(data) => return Some(Err(Reply { call_id: Some(id), body: Err((INVALID_PARAMS, "Invalid parameters".into(), Some(data))) }.serialize())),
    };
    let result = match command.method() {
        b"Fetch.enable" => fetch_settings(values.first().and_then(Option::as_ref), values[1] == Some(FieldValue::Bool(true)))
            .map(FetchCommand::Enable).map_err(|message| Reply::error(Some(id), INVALID_PARAMS, message).serialize()),
        b"Fetch.disable" => Ok(FetchCommand::Disable),
        b"Fetch.continueRequest" if values[1..5].iter().all(Option::is_none) && values[5] != Some(FieldValue::Bool(true)) => {
            Ok(fetch_resolution(&values, RequestDecision::Continue))
        }
        b"Fetch.fulfillRequest" => fulfilled_document(&values).map(|response| fetch_resolution(&values, RequestDecision::Fulfill(response)))
            .map_err(|message| Reply::error(Some(id), INVALID_PARAMS, message).serialize()),
        b"Fetch.failRequest" => string_field(&values, 1).and_then(fetch_failure)
            .map(|code| fetch_resolution(&values, RequestDecision::Fail(code)))
            .ok_or_else(|| Reply::error(Some(id), INVALID_PARAMS, "Unknown errorReason").serialize()),
        b"Fetch.continueWithAuth" => {
            let request = string_field(&values, 0).expect("the request ID is required").to_owned();
            let Some(FieldValue::Object(ref auth)) = values[1] else { unreachable!("the response object is required"); };
            auth_response(auth).map(|response| FetchCommand::ContinueWithAuth { request, response })
                .map_err(|error| match error {
                    AuthResponseError::Parameters(data) => Reply { call_id: Some(id), body: Err((INVALID_PARAMS, "Invalid parameters".into(), Some(data))) }.serialize(),
                    AuthResponseError::Unrecognized => Reply::error(Some(id), INVALID_PARAMS, "Unrecognized authChallengeResponse").serialize(),
                })
        }
        _ => Err(Reply::error(Some(id), INVALID_PARAMS, "Unsupported request interception options").serialize()),
    };
    Some(result.map(|action| (id, action)))
}

const FETCH_RESOURCE_TYPES: [&str; 12] = ["Document", "Stylesheet", "Image", "Media", "Font", "Script",
    "XHR", "Fetch", "EventSource", "CSPViolationReport", "Ping", "Other"];

fn fetch_settings(value: Option<&FieldValue>, handle_auth: bool) -> Result<FetchSettings, String> {
    let Some(FieldValue::List(patterns)) = value else {
        return Ok(FetchSettings { handle_auth, patterns: vec![RequestPattern { resource: None, url: "*".into() }] });
    };
    let mut selected = Vec::new();
    for entry in patterns {
        let FieldValue::Record(fields) = entry else { unreachable!("the pattern is a record"); };
        let resource_type = string_field(fields, 1).unwrap_or_default();
        if !resource_type.is_empty() && !FETCH_RESOURCE_TYPES.contains(&resource_type) {
            return Err(format!("Unknown resource type in fetch filter: '{resource_type}'"));
        }
        if !matches!(string_field(fields, 2), None | Some("Request")) {
            return Err("Unsupported request interception options".into());
        }
        let resource = if resource_type.is_empty() {
            None
        } else {
            let Some(resource) = FetchResource::SUPPORTED.into_iter().find(|kind| kind.protocol_name() == resource_type) else {
                continue;
            };
            Some(resource)
        };
        selected.push(RequestPattern { resource, url: string_field(fields, 0).unwrap_or("*").into() });
    }
    if patterns.is_empty() && handle_auth { return Err("Can't specify empty patterns with handleAuth set".into()); }
    Ok(FetchSettings { handle_auth, patterns: selected })
}

fn fetch_resolution(values: &[Option<FieldValue>], decision: RequestDecision) -> FetchCommand {
    FetchCommand::Resolve { request: string_field(values, 0).expect("the request ID is required").into(), decision }
}

fn fulfilled_document(values: &[Option<FieldValue>]) -> Result<FulfilledDocument, String> {
    const INVALID_STATUS: &str = "Invalid http status code or phrase";
    let Some(FieldValue::Int(code)) = values[1] else { unreachable!("a response code is required"); };
    let status = u16::try_from(code).ok().filter(|status| (100..=599).contains(status)).ok_or(INVALID_STATUS)?;
    let phrase = string_field(values, 5).map(str::to_owned).unwrap_or_else(|| reason_phrase(status).into());
    if phrase.is_empty() || !valid_response_value(phrase.as_bytes()) { return Err(INVALID_STATUS.into()); }
    let decode = |text| base64::engine::general_purpose::STANDARD.decode(text).map_err(|_| "Invalid base64");
    let body = string_field(values, 4).map(decode).transpose()?.unwrap_or_default();
    let headers = match (&values[2], string_field(values, 3)) {
        (Some(_), Some(_)) => return Err("Only one of responseHeaders or binaryHeaders may be present".into()),
        (Some(FieldValue::List(headers)), None) => headers.iter().map(|entry| {
            let FieldValue::Record(fields) = entry else { unreachable!("a header is a record"); };
            (string_field(fields, 0).expect("a header has a name").as_bytes().to_vec(),
                string_field(fields, 1).expect("a header has a value").as_bytes().to_vec())
        }).collect(),
        (None, Some(encoded)) => {
            let raw = decode(encoded)?;
            raw.split(|&byte| byte == 0).filter(|line| !line.is_empty()).map(|line| {
                let colon = line.iter().position(|&byte| byte == b':').ok_or("Invalid binary response header")?;
                Ok((line[..colon].to_vec(), line[colon + 1..].trim_ascii().to_vec()))
            }).collect::<Result<Vec<_>, &str>>()?
        }
        _ => Vec::new(),
    };
    if let Some((name, _)) = headers.iter().find(|(name, value)| {
        name.is_empty() || !name.iter().all(|&byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
            || !valid_response_value(value)
    }) { return Err(format!("Invalid header: {}", String::from_utf8_lossy(name))); }
    Ok(FulfilledDocument { status, phrase, headers, body })
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        100 => "Continue", 101 => "Switching Protocols", 102 => "Processing", 103 => "Early Hints",
        200 => "OK", 201 => "Created", 202 => "Accepted", 203 => "Non-Authoritative Information", 204 => "No Content",
        205 => "Reset Content", 206 => "Partial Content", 207 => "Multi-Status", 208 => "Already Reported", 226 => "IM Used",
        300 => "Multiple Choices", 301 => "Moved Permanently", 302 => "Found", 303 => "See Other", 304 => "Not Modified",
        305 => "Use Proxy", 307 => "Temporary Redirect", 308 => "Permanent Redirect",
        400 => "Bad Request", 401 => "Unauthorized", 402 => "Payment Required", 403 => "Forbidden", 404 => "Not Found",
        405 => "Method Not Allowed", 406 => "Not Acceptable", 407 => "Proxy Authentication Required", 408 => "Request Timeout",
        409 => "Conflict", 410 => "Gone", 411 => "Length Required", 412 => "Precondition Failed",
        413 => "Request Entity Too Large", 414 => "Request-URI Too Long", 415 => "Unsupported Media Type",
        416 => "Requested Range Not Satisfiable", 417 => "Expectation Failed", 418 => "Invalid XPrivet Token",
        421 => "Misdirected Request", 422 => "Unprocessable Content", 423 => "Locked", 424 => "Failed Dependency",
        425 => "Too Early", 426 => "Upgrade Required", 428 => "Precondition Required", 429 => "Too Many Requests",
        431 => "Request Header Fields Too Large", 451 => "Unavailable For Legal Reasons",
        500 => "Internal Server Error", 501 => "Not Implemented", 502 => "Bad Gateway", 503 => "Service Unavailable",
        504 => "Gateway Timeout", 505 => "HTTP Version Not Supported", 506 => "Variant Also Negotiates",
        507 => "Insufficient Storage", 508 => "Loop Detected", 510 => "Not Extended (Obsoleted)",
        511 => "Network Authentication Required",
        _ => "",
    }
}

fn valid_response_value(value: &[u8]) -> bool {
    !value.iter().any(|&byte| matches!(byte, 0 | b'\r' | b'\n'))
}

fn fetch_failure(reason: &str) -> Option<i32> {
    Some(match reason {
        "Failed" => -2,
        "Aborted" => -3,
        "TimedOut" => -7,
        "AccessDenied" => -10,
        "ConnectionClosed" => -100,
        "ConnectionReset" => -101,
        "ConnectionRefused" => -102,
        "ConnectionAborted" => -103,
        "ConnectionFailed" => -104,
        "NameNotResolved" => -105,
        "InternetDisconnected" => -106,
        "AddressUnreachable" => -109,
        "BlockedByClient" => -20,
        "BlockedByResponse" => -27,
        _ => return None,
    })
}

enum AuthResponseError {
    Parameters(String),
    Unrecognized,
}

fn auth_response(auth: &[u8]) -> Result<crate::endpoint::AuthenticationResponse, AuthResponseError> {
    use crate::endpoint::AuthenticationResponse;
    let fields = [
        Field { name: "response", kind: FieldKind::String, optional: false },
        Field { name: "username", kind: FieldKind::String, optional: true },
        Field { name: "password", kind: FieldKind::String, optional: true },
    ];
    let values = deserialize_params(Some(auth), &fields).map_err(AuthResponseError::Parameters)?;
    match string_field(&values, 0) {
        Some("Default") => Ok(AuthenticationResponse::Default),
        Some("CancelAuth") => Ok(AuthenticationResponse::Cancel),
        Some("ProvideCredentials") => Ok(AuthenticationResponse::Credentials {
            username: string_field(&values, 1).unwrap_or_default().into(),
            password: string_field(&values, 2).unwrap_or_default().into(),
        }),
        _ => Err(AuthResponseError::Unrecognized),
    }
}

pub(crate) fn unresolved_interception(id: i32, error: crate::fetch_interception::ResolutionError) -> Vec<u8> {
    Reply::error(Some(id), INVALID_PARAMS, error.message()).serialize()
}

pub(crate) fn session_control(message: &[u8], attached: bool) -> Option<Result<(i32, SessionControl), Vec<u8>>> {
    let cbor = to_cbor(message).ok()?;
    let command = Dispatchable::parse(&cbor).ok()?;
    if !attached && !command.session_id().is_empty() { return None; }
    let id = command.call_id().expect("a parsed command has an id");
    let fields = [Field { name: "cacheDisabled", kind: FieldKind::Bool, optional: false }];
    let result = match command.method() {
        b"Network.getResponseBody" => deserialize_params(command.params(), &[Field { name: "requestId", kind: FieldKind::String, optional: false }])
            .map(|values| SessionControl::ResponseBody(string_field(&values, 0).expect("the required request ID was validated").to_owned())),
        b"Network.streamResourceContent" => deserialize_params(command.params(), &[Field { name: "requestId", kind: FieldKind::String, optional: false }])
            .map(|values| SessionControl::StreamResource(string_field(&values, 0).expect("the required request ID was validated").to_owned())),
        b"Network.enable" => {
            let fields = [
                Field { name: "maxTotalBufferSize", kind: FieldKind::Int, optional: true },
                Field { name: "maxResourceBufferSize", kind: FieldKind::Int, optional: true },
                Field { name: "maxPostDataSize", kind: FieldKind::Int, optional: true },
                Field { name: "reportDirectSocketTraffic", kind: FieldKind::Bool, optional: true },
                Field { name: "enableDurableMessages", kind: FieldKind::Bool, optional: true },
            ];
            deserialize_params(command.params(), &fields).map(|values| {
                let integer = |index: usize| match &values[index] { Some(FieldValue::Int(value)) => Some(*value), _ => None };
                SessionControl::EnableNetwork { resource: integer(1), total: integer(0) }
            })
        }
        b"Network.setCacheDisabled" => deserialize_params(command.params(), &fields).map(|values| {
            let Some(FieldValue::Bool(disabled)) = values.into_iter().next().flatten() else { unreachable!("the required boolean was validated") };
            SessionControl::CacheDisabled(disabled)
        }),
        b"Network.clearBrowserCache" => deserialize_params(command.params(), &[]).map(|_| SessionControl::ClearCache),
        b"Network.disable" => deserialize_params(command.params(), &[]).map(|_| SessionControl::DisableNetwork),
        b"Page.enable" => deserialize_params(command.params(), &[Field { name: "enableFileChooserOpenedEvent", kind: FieldKind::Bool, optional: true }])
            .map(|_| SessionControl::PageEnabled(true)),
        b"Page.setLifecycleEventsEnabled" => deserialize_params(command.params(), &[Field { name: "enabled", kind: FieldKind::Bool, optional: false }]).map(|values| {
            let Some(FieldValue::Bool(enabled)) = values.into_iter().next().flatten() else { unreachable!("the required boolean was validated") };
            SessionControl::LifecycleEnabled(enabled)
        }),
        b"Page.disable" => deserialize_params(command.params(), &[]).map(|_| SessionControl::PageEnabled(false)),
        _ => return None,
    };
    Some(match result {
        Ok(action) => Ok((id, action)),
        Err(data) => Err(Reply { call_id: Some(id), body: Err((INVALID_PARAMS, "Invalid parameters".into(), Some(data))) }.serialize()),
    })
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct NavigateRequest {
    pub(crate) id: i32,
    pub(crate) url: String,
    pub(crate) referrer: Option<crate::endpoint::NavigationReferrer>,
}

pub(crate) enum HistoryCommand {
    Read,
    Traverse(i32),
    Reload { bypass: bool, loader: Option<String>, script: Option<String> },
}

pub(crate) enum ScriptCommand {
    Add(crate::endpoint::DocumentScript, bool),
    Remove(String),
}

pub(crate) fn document_script(message: &[u8], attached: bool)
    -> Option<Result<(i32, ScriptCommand), Vec<u8>>> {
    let cbor = to_cbor(message).ok()?;
    let command = Dispatchable::parse(&cbor).ok()?;
    if !attached && !command.session_id().is_empty() { return None; }
    let id = command.call_id()?;
    let parsed = match command.method() {
        b"Page.addScriptToEvaluateOnNewDocument" => deserialize_params(command.params(), &[
            Field { name: "source", kind: FieldKind::String, optional: false },
            Field { name: "worldName", kind: FieldKind::String, optional: true },
            Field { name: "includeCommandLineAPI", kind: FieldKind::Bool, optional: true },
            Field { name: "runImmediately", kind: FieldKind::Bool, optional: true },
        ]).map(|values| ScriptCommand::Add(crate::endpoint::DocumentScript {
            identifier: 0,
            source: string_field(&values, 0).expect("required source").to_owned(),
            world: string_field(&values, 1).unwrap_or_default().to_owned(),
            command_line: matches!(values[2], Some(FieldValue::Bool(true))),
        }, matches!(values[3], Some(FieldValue::Bool(true))))),
        b"Page.removeScriptToEvaluateOnNewDocument" => deserialize_params(command.params(), &[
            Field { name: "identifier", kind: FieldKind::String, optional: false },
        ]).map(|values| ScriptCommand::Remove(string_field(&values, 0).expect("required identifier").to_owned())),
        _ => return None,
    };
    Some(parsed.map(|change| (id, change)).map_err(|data|
        Reply { call_id: Some(id), body: Err((INVALID_PARAMS, "Invalid parameters".into(), Some(data))) }.serialize()))
}

pub(crate) fn document_script_reply(id: i32, identifier: u32) -> Vec<u8> {
    Reply { call_id: Some(id), body: Ok(format!(r#"{{"identifier":"{identifier}"}}"#)) }.serialize()
}

pub(crate) fn history_command(message: &[u8], attached: bool) -> Option<Result<(i32, HistoryCommand), Vec<u8>>> {
    let cbor = to_cbor(message).ok()?;
    let command = Dispatchable::parse(&cbor).ok()?;
    if !attached && !command.session_id().is_empty() { return None; }
    let id = command.call_id()?;
    let parsed = match command.method() {
        b"Page.getNavigationHistory" => deserialize_params(command.params(), &[]).map(|_| HistoryCommand::Read),
        b"Page.navigateToHistoryEntry" => deserialize_params(command.params(), &[
            Field { name: "entryId", kind: FieldKind::Int, optional: false },
        ]).map(|values| {
            let Some(FieldValue::Int(entry)) = values[0] else { unreachable!("required entryId") };
            HistoryCommand::Traverse(entry)
        }),
        b"Page.reload" => deserialize_params(command.params(), &[
            Field { name: "ignoreCache", kind: FieldKind::Bool, optional: true },
            Field { name: "scriptToEvaluateOnLoad", kind: FieldKind::String, optional: true },
            Field { name: "loaderId", kind: FieldKind::String, optional: true },
        ]).map(|values| HistoryCommand::Reload {
            bypass: matches!(values[0], Some(FieldValue::Bool(true))),
            script: string_field(&values, 1).map(str::to_owned),
            loader: string_field(&values, 2).map(str::to_owned),
        }),
        _ => return None,
    };
    Some(parsed.map(|value| (id, value)).map_err(|data|
        Reply { call_id: Some(id), body: Err((INVALID_PARAMS, "Invalid parameters".into(), Some(data))) }.serialize()))
}

pub(crate) fn history_invalid(id: i32, message: &str) -> Vec<u8> {
    Reply::error(Some(id), INVALID_PARAMS, message).serialize()
}

pub(crate) fn history_reply(id: i32, history: &crate::registry::NavigationHistory) -> Vec<u8> {
    use std::fmt::Write;
    let mut result = format!(r#"{{"currentIndex":{},"entries":["#, history.current);
    for (index, entry) in history.entries.iter().enumerate() {
        if index != 0 { result.push(','); }
        write!(result, r#"{{"id":{},"url":"#, entry.id).expect("writing a string succeeds");
        protocol_string(&entry.url, &mut result);
        result.push_str(r#","userTypedURL":"#);
        protocol_string(&entry.requested, &mut result);
        result.push_str(r#","title":"#);
        protocol_string(&entry.title, &mut result);
        result.push_str(r#","transitionType":"#);
        protocol_string(entry.transition, &mut result);
        result.push('}');
    }
    result.push_str("]}");
    Reply { call_id: Some(id), body: Ok(result) }.serialize()
}

pub(crate) fn unsupported_method(message: &[u8], attached: bool) -> Option<Answer> {
    let cbor = to_cbor(message).ok()?;
    let command = Dispatchable::parse(&cbor).ok()?;
    if !attached && !command.session_id().is_empty() { return None; }
    let method = String::from_utf8_lossy(command.method());
    if method_inventory::route(&method).is_some() { return None; }
    let reply = method_not_found(command.call_id()?, &method).serialize();
    Some(Answer { reply, enabled_network: false })
}

pub(crate) fn inspector_command(message: &[u8]) -> Option<(i32, String)> {
    let cbor = to_cbor(message).ok()?;
    let command = Dispatchable::parse(&cbor).ok()?;
    let method = std::str::from_utf8(command.method()).ok()?;
    match method_inventory::route(method) {
        Some(Route::Renderer | Route::Inspector) => Some((command.call_id()?, method.to_owned())),
        _ => None,
    }
}

pub(crate) fn navigation_request(message: &[u8], attached: bool) -> Option<Result<NavigateRequest, Vec<u8>>> {
    use crate::endpoint::{NavigationReferrer, NavigationReferrerPolicy};
    let cbor = to_cbor(message).ok()?;
    let command = Dispatchable::parse(&cbor).ok()?;
    if command.method() != b"Page.navigate" || (!attached && !command.session_id().is_empty()) {
        return None;
    }
    let id = command.call_id().expect("a parsed command has an id");
    let fields = [
        Field { name: "url", kind: FieldKind::String, optional: false },
        Field { name: "referrer", kind: FieldKind::String, optional: true },
        Field { name: "transitionType", kind: FieldKind::String, optional: true },
        Field { name: "frameId", kind: FieldKind::String, optional: true },
        Field { name: "referrerPolicy", kind: FieldKind::String, optional: true },
    ];
    let values = match deserialize_params(command.params(), &fields) {
        Ok(values) => values,
        Err(data) => return Some(Err(Reply { call_id: Some(id), body: Err((INVALID_PARAMS, "Invalid parameters".into(), Some(data))) }.serialize())),
    };
    if values[2..=3].iter().any(Option::is_some) {
        return Some(Err(Reply::error(Some(id), INVALID_PARAMS, "Navigation option not supported").serialize()));
    }
    let policy = match string_field(&values, 4) {
        None | Some("strictOriginWhenCrossOrigin") => NavigationReferrerPolicy::StrictOriginWhenCrossOrigin,
        Some("noReferrer") => NavigationReferrerPolicy::NoReferrer,
        Some("noReferrerWhenDowngrade") => NavigationReferrerPolicy::NoReferrerWhenDowngrade,
        Some("origin") => NavigationReferrerPolicy::Origin,
        Some("originWhenCrossOrigin") => NavigationReferrerPolicy::OriginWhenCrossOrigin,
        Some("sameOrigin") => NavigationReferrerPolicy::SameOrigin,
        Some("strictOrigin") => NavigationReferrerPolicy::StrictOrigin,
        Some("unsafeUrl") => NavigationReferrerPolicy::UnsafeUrl,
        Some(_) => return Some(Err(Reply::error(Some(id), INVALID_PARAMS, "Invalid referrerPolicy").serialize())),
    };
    let referrer = string_field(&values, 1).map(|url| NavigationReferrer { url: url.to_owned(), policy });
    Some(Url::parse(string_field(&values, 0).expect("a required URL"))
        .map(|url| NavigateRequest { id, url: url.into(), referrer })
        .map_err(|_| Reply::error(Some(id), -32000, "Cannot navigate to invalid URL").serialize()))
}

pub(crate) fn stop_loading_request(message: &[u8], attached: bool) -> Option<Result<i32, Vec<u8>>> {
    let cbor = to_cbor(message).ok()?;
    let command = Dispatchable::parse(&cbor).ok()?;
    if command.method() != b"Page.stopLoading" || (!attached && !command.session_id().is_empty()) {
        return None;
    }
    let id = command.call_id().expect("a parsed command has an id");
    Some(deserialize_params(command.params(), &[]).map(|_| id)
        .map_err(|data| Reply { call_id: Some(id), body: Err((INVALID_PARAMS, "Invalid parameters".into(), Some(data))) }.serialize()))
}

pub(crate) fn body_reply(id: i32, result: Result<std::sync::Arc<crate::document_body::Body>, &'static str>) -> Vec<u8> {
    match result {
        Ok(body) => Reply { call_id: Some(id), body: Ok(body.result()) }.serialize(),
        Err(message) => Reply::error(Some(id), -32000, message).serialize(),
    }
}

pub(crate) fn stream_reply(id: i32, result: Result<String, &'static str>) -> Vec<u8> {
    match result {
        Ok(data) => Reply { call_id: Some(id), body: Ok(format!("{{\"bufferedData\":\"{data}\"}}")) }.serialize(),
        Err(message) => Reply::error(Some(id), INVALID_PARAMS, message).serialize(),
    }
}

pub(crate) fn cache_unavailable(id: i32) -> Vec<u8> {
    Reply::error(Some(id), -32000, "Cache consumer unavailable").serialize()
}

pub(crate) fn navigation_error(id: i32) -> Vec<u8> {
    Reply::error(Some(id), -32000, "Navigation consumer unavailable").serialize()
}

pub(crate) fn navigation_result(id: i32, result: &crate::endpoint::NavigationResult) -> Vec<u8> {
    let mut out = String::from("{\"frameId\":");
    protocol_string(&result.frame_id, &mut out);
    if let Some(loader) = &result.loader_id {
        out.push_str(",\"loaderId\":");
        protocol_string(loader, &mut out);
    }
    if let Some(error) = &result.error_text {
        out.push_str(",\"errorText\":");
        protocol_string(error, &mut out);
    }
    out.push_str(if result.is_download { ",\"isDownload\":true" } else { ",\"isDownload\":false" });
    out.push('}');
    Reply { call_id: Some(id), body: Ok(out) }.serialize()
}

fn target_id_field() -> [Field; 1] {
    [Field { name: "targetId", kind: FieldKind::String, optional: false }]
}

fn string_field(values: &[Option<FieldValue>], index: usize) -> Option<&str> {
    match values.get(index) {
        Some(Some(FieldValue::String(value))) => Some(value),
        _ => None,
    }
}

pub(crate) fn target_info(target: &Target, context_id: &str) -> String {
    let mut out = String::from("{\"targetId\":");
    protocol_string(&target.id, &mut out);
    out.push_str(",\"type\":");
    protocol_string(target.kind.as_str(), &mut out);
    out.push_str(",\"title\":");
    protocol_string(&target.title, &mut out);
    out.push_str(",\"url\":");
    protocol_string(&target.url, &mut out);
    out.push_str(if target.is_attached() { ",\"attached\":true,\"canAccessOpener\":false,\"browserContextId\":" } else { ",\"attached\":false,\"canAccessOpener\":false,\"browserContextId\":" });
    protocol_string(context_id, &mut out);
    out.push('}');
    out
}

fn with_params(call_id: i32, params: Option<&[u8]>, fields: &[Field], run: impl FnOnce(&[Option<FieldValue>]) -> Result<String, (i32, String)>) -> Reply {
    match deserialize_params(params, fields) {
        Err(data) => Reply { call_id: Some(call_id), body: Err((INVALID_PARAMS, "Invalid parameters".to_owned(), Some(data))) },
        Ok(values) => match run(&values) {
            Ok(result) => Reply { call_id: Some(call_id), body: Ok(result) },
            Err((code, message)) => Reply::error(Some(call_id), code, message),
        },
    }
}

fn method_not_found(call_id: i32, method: &str) -> Reply {
    Reply::error(Some(call_id), METHOD_NOT_FOUND, format!("'{method}' wasn't found"))
}

fn run_command(call_id: i32, method: &str, params: Option<&[u8]>, registry: &mut Registry, identity: &Identity, current_target: Option<&str>) -> (Reply, bool) {
    let reply = match method {
        "Page.bringToFront" if current_target.is_some() => with_params(call_id, params, &[], |_| {
            registry.activate(current_target.expect("page target"));
            Ok("{}".to_owned())
        }),
        "Inspector.enable" if current_target.is_some() => with_params(call_id, params, &[], |_| Ok("{}".to_owned())),
        "SystemInfo.getProcessInfo" => with_params(call_id, params, &[], |_| {
            if current_target.is_some() {
                return Err((-32000, "SystemInfo.getProcessInfo is only supported on the browser target".to_owned()));
            }
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            if let Some(result) = crate::process_info::snapshot() { return Ok(result); }
            Err((-32000, "Process information unavailable".to_owned()))
        }),
        "Network.getCertificate" if current_target.is_some() => with_params(call_id, params, &[Field { name: "origin", kind: FieldKind::String, optional: false }], |values| {
            let requested = string_field(values, 0).and_then(|value| Url::parse(value).ok());
            let target = current_target.and_then(|id| registry.get(id));
            let chain = target.and_then(|target| {
                let current = Url::parse(&target.url).ok()?;
                let requested = requested.as_ref()?;
                if current.scheme() != "https" || current.origin() != requested.origin() { return None; }
                target.verified_chain.as_ref()
            });
            let entries = chain.into_iter().flatten().map(|cert| format!("\"{}\"", base64::engine::general_purpose::STANDARD.encode(cert))).collect::<Vec<_>>();
            Ok(format!("{{\"tableNames\":[{}]}}", entries.join(",")))
        }),
        "Network.enable" => {
            let reply = with_params(call_id, params, &[], |_| Ok("{}".to_owned()));
            let enabled = matches!(reply.body, Ok(_));
            return (reply, enabled);
        }
        "Runtime.runIfWaitingForDebugger" => Reply { call_id: Some(call_id), body: Ok("{}".to_owned()) },
        "Browser.getVersion" => {
            let mut out = String::from("{\"protocolVersion\":");
            protocol_string(&identity.protocol_version, &mut out);
            out.push_str(",\"product\":");
            protocol_string(&identity.product, &mut out);
            out.push_str(",\"revision\":");
            protocol_string(&identity.revision, &mut out);
            out.push_str(",\"userAgent\":");
            protocol_string(&identity.user_agent, &mut out);
            out.push_str(",\"jsVersion\":");
            protocol_string(&identity.js_version, &mut out);
            out.push('}');
            Reply { call_id: Some(call_id), body: Ok(out) }
        }
        "Target.getTargets" => with_params(call_id, params, &[], |_| {
            let infos: Vec<String> = registry.targets().iter().map(|target| target_info(target, registry.context_id())).collect();
            Ok(format!("{{\"targetInfos\":[{}]}}", infos.join(",")))
        }),
        "Target.activateTarget" => with_params(call_id, params, &target_id_field(), |values| {
            let id = string_field(values, 0).unwrap_or_default();
            if registry.activate(id) { Ok("{}".to_owned()) } else { Err((INVALID_PARAMS, TARGET_NOT_FOUND.to_owned())) }
        }),
        "Browser.getWindowForTarget" => with_params(call_id, params, &[Field { name: "targetId", kind: FieldKind::String, optional: true }], |values| {
            let id = string_field(values, 0).or(current_target).ok_or_else(|| (-32000, "No web contents in the target".to_owned()))?;
            let Some(target) = registry.get(id) else { return Err((-32000, "No target with given id".to_owned())); };
            let bounds = registry.window_bounds(target.window_id()).unwrap_or_else(|| profile_sessions::WindowBounds::default_for_ordinal(0));
            let state = match bounds.show_state() { 2 => "minimized", 3 => "maximized", 4 => "normal", 5 => "fullscreen", _ => "normal" };
            Ok(format!("{{\"windowId\":{},\"bounds\":{{\"left\":{},\"top\":{},\"width\":{},\"height\":{},\"windowState\":\"{}\"}}}}", target.window_id(), bounds.left(), bounds.top(), bounds.width(), bounds.height(), state))
        }),
        "Target.closeTarget" => with_params(call_id, params, &target_id_field(), |values| {
            let id = string_field(values, 0).unwrap_or_default();
            if registry.close(id) { Ok("{\"success\":true}".to_owned()) } else { Err((INVALID_PARAMS, TARGET_NOT_FOUND.to_owned())) }
        }),
        "Target.getTargetInfo" => with_params(call_id, params, &[Field { name: "targetId", kind: FieldKind::String, optional: true }], |values| {
            match string_field(values, 0).or(current_target) {
                Some(id) => match registry.get(id) {
                    Some(target) => Ok(format!("{{\"targetInfo\":{}}}", target_info(target, registry.context_id()))),
                    None => Err((INVALID_PARAMS, TARGET_NOT_FOUND.to_owned())),
                },
                None => {
                    let mut out = String::from("{\"targetInfo\":{\"targetId\":");
                    protocol_string(registry.browser_id(), &mut out);
                    out.push_str(",\"type\":\"browser\",\"title\":\"\",\"url\":\"\",\"attached\":true,\"canAccessOpener\":false}}");
                    Ok(out)
                }
            }
        }),
        "Target.createTarget" => with_params(call_id, params, &[
            Field { name: "url", kind: FieldKind::String, optional: false },
            Field { name: "newWindow", kind: FieldKind::Bool, optional: true },
        ], |values| {
            let url = Url::parse(string_field(values, 0).unwrap_or_default()).map_or_else(|_| "about:blank".to_owned(), String::from);
            let target = if values[1] == Some(FieldValue::Bool(true)) {
                registry.create_window(&url).ok_or_else(|| (INVALID_PARAMS, "Window identifier space exhausted".to_owned()))?
            } else { registry.create(&url) };
            let mut out = String::from("{\"targetId\":");
            protocol_string(&target.id, &mut out);
            out.push('}');
            Ok(out)
        }),
        _ => method_not_found(call_id, method),
    };
    (reply, false)
}

/// Answers one DevTools message the way Chromium's browser endpoint does.
pub fn handle_message(message: &[u8], registry: &mut Registry, identity: &Identity) -> Answer {
    handle_scoped_message(message, registry, identity, false, None)
}

pub(crate) fn handle_scoped_message(message: &[u8], registry: &mut Registry, identity: &Identity, attached: bool, current_target: Option<&str>) -> Answer {
    let answer = |reply: Reply| Answer { reply: reply.serialize(), enabled_network: false };
    let cbor = match to_cbor(message) {
        Ok(cbor) => cbor,
        Err(status) => return answer(Reply::error(None, PARSE_ERROR, status.describe())),
    };
    let dispatchable = match Dispatchable::parse(&cbor) {
        Ok(dispatchable) => dispatchable,
        Err((call_id, status)) => {
            return answer(if status.error.is_message_error() {
                Reply::error(call_id, INVALID_REQUEST, status.error.message())
            } else {
                Reply::error(call_id, PARSE_ERROR, status.describe())
            });
        }
    };
    let call_id = dispatchable.call_id().expect("a parsed command has an id");
    if !attached && !dispatchable.session_id().is_empty() {
        return answer(Reply::error(Some(call_id), SESSION_NOT_FOUND, "Session with given id not found."));
    }
    let method = String::from_utf8_lossy(dispatchable.method()).into_owned();
    let (reply, enabled_network) = run_command(call_id, &method, dispatchable.params(), registry, identity, current_target);
    Answer { reply: reply.serialize(), enabled_network }
}

pub(crate) fn session_id(message: &[u8]) -> Option<String> {
    let cbor = to_cbor(message).ok()?;
    let command = Dispatchable::parse(&cbor).ok()?;
    if command.session_id().is_empty() { None } else { Some(String::from_utf8_lossy(command.session_id()).into_owned()) }
}

pub(crate) fn discovery_request(message: &[u8]) -> Option<Result<(i32, Option<DiscoveryFilter>), Vec<u8>>> {
    let cbor = to_cbor(message).ok()?;
    let command = Dispatchable::parse(&cbor).ok()?;
    if command.method() != b"Target.setDiscoverTargets" || !command.session_id().is_empty() { return None; }
    let id = command.call_id()?;
    let fields = [
        Field { name: "discover", kind: FieldKind::Bool, optional: false },
        Field { name: "filter", kind: FieldKind::Array, optional: true },
    ];
    let values = match deserialize_params(command.params(), &fields) {
        Ok(values) => values,
        Err(data) => return Some(Err(Reply { call_id: Some(id), body: Err((INVALID_PARAMS, "Invalid parameters".into(), Some(data))) }.serialize())),
    };
    if values[0] == Some(FieldValue::Bool(false)) {
        return Some(if values[1].is_some() { Err(Reply::error(Some(id), INVALID_PARAMS, "Filter should not be present with `discover` is off").serialize()) } else { Ok((id, None)) });
    }
    let mut filter = Vec::new();
    if let Some(FieldValue::Array(bytes)) = &values[1] {
        let mut tokenizer = Tokenizer::new(bytes);
        tokenizer.enter_envelope();
        tokenizer.next();
        while tokenizer.token() != Token::Stop {
            if tokenizer.token() != Token::Envelope { return Some(Err(Reply::error(Some(id), INVALID_PARAMS, "Invalid parameters").serialize())); }
            let fields = [
                Field { name: "type", kind: FieldKind::String, optional: true },
                Field { name: "exclude", kind: FieldKind::Bool, optional: true },
            ];
            let Ok(entry) = deserialize_params(Some(tokenizer.envelope()), &fields) else {
                return Some(Err(Reply::error(Some(id), INVALID_PARAMS, "Invalid parameters").serialize()));
            };
            filter.push((string_field(&entry, 0).map(str::to_owned), entry[1] == Some(FieldValue::Bool(true))));
            tokenizer.next();
        }
    } else {
        filter = vec![(Some("browser".into()), true), (Some("tab".into()), true), (None, false)];
    }
    Some(Ok((id, Some(DiscoveryFilter(filter)))))
}

pub(crate) fn browser_close_id(message: &[u8]) -> Option<i32> {
    let cbor = to_cbor(message).ok()?;
    let command = Dispatchable::parse(&cbor).ok()?;
    (command.method() == b"Browser.close" && command.session_id().is_empty()).then(|| command.call_id()).flatten()
}

pub(crate) fn discovery_reply(id: i32) -> Vec<u8> { Reply { call_id: Some(id), body: Ok("{}".into()) }.serialize() }

pub(crate) struct AutoAttachRequest {
    pub id: i32,
    pub enabled: bool,
    pub flattened: bool,
    pub filter: DiscoveryFilter,
}

pub(crate) fn auto_attach_request(
    message: &[u8], scope: &Session, session_id: Option<&str>,
) -> Option<Result<AutoAttachRequest, Vec<u8>>> {
    let cbor = to_cbor(message).ok()?;
    let command = Dispatchable::parse(&cbor).ok()?;
    if command.method() != b"Target.setAutoAttach"
        || (!command.session_id().is_empty() && Some(command.session_id()) != session_id.map(str::as_bytes)) {
        return None;
    }
    let id = command.call_id()?;
    let fields = [
        Field { name: "autoAttach", kind: FieldKind::Bool, optional: false },
        Field { name: "waitForDebuggerOnStart", kind: FieldKind::Bool, optional: false },
        Field { name: "flatten", kind: FieldKind::Bool, optional: true },
        Field { name: "filter", kind: FieldKind::Array, optional: true },
    ];
    let values = match deserialize_params(command.params(), &fields) {
        Ok(values) => values,
        Err(data) => return Some(Err(Reply { call_id: Some(id), body: Err((INVALID_PARAMS, "Invalid parameters".into(), Some(data))) }.serialize())),
    };
    if matches!(scope, Session::Browser) {
        if values[2] != Some(FieldValue::Bool(true)) {
            return Some(Err(Reply::error(Some(id), INVALID_PARAMS, "Only flatten protocol is supported with browser level auto-attach").serialize()));
        }
        if values[1] == Some(FieldValue::Bool(true)) {
            return Some(Err(Reply::error(Some(id), -32000, "Waiting for debugger is not supported").serialize()));
        }
    }
    let mut filter = Vec::new();
    if let Some(FieldValue::Array(bytes)) = &values[3] {
        let mut tokenizer = Tokenizer::new(bytes);
        tokenizer.enter_envelope();
        tokenizer.next();
        while tokenizer.token() != Token::Stop {
            if tokenizer.token() != Token::Envelope { return Some(Err(Reply::error(Some(id), INVALID_PARAMS, "Invalid parameters").serialize())); }
            let fields = [
                Field { name: "type", kind: FieldKind::String, optional: true },
                Field { name: "exclude", kind: FieldKind::Bool, optional: true },
            ];
            let Ok(entry) = deserialize_params(Some(tokenizer.envelope()), &fields) else {
                return Some(Err(Reply::error(Some(id), INVALID_PARAMS, "Invalid parameters").serialize()));
            };
            filter.push((string_field(&entry, 0).map(str::to_owned), entry[1] == Some(FieldValue::Bool(true))));
            tokenizer.next();
        }
    } else {
        filter = vec![(Some("browser".into()), true), (Some("tab".into()), true), (None, false)];
    }
    Some(Ok(AutoAttachRequest { id, enabled: values[0] == Some(FieldValue::Bool(true)),
        flattened: values[2] == Some(FieldValue::Bool(true)), filter: DiscoveryFilter(filter) }))
}

pub(crate) fn close_target(message: &[u8]) -> Option<String> {
    let cbor = to_cbor(message).ok()?;
    let command = Dispatchable::parse(&cbor).ok()?;
    if command.method() != b"Target.closeTarget" { return None; }
    let values = deserialize_params(command.params(), &target_id_field()).ok()?;
    string_field(&values, 0).map(str::to_owned)
}

pub(crate) fn create_target_call_id(message: &[u8]) -> Option<i32> {
    let cbor = to_cbor(message).ok()?;
    let command = Dispatchable::parse(&cbor).ok()?;
    (command.method() == b"Target.createTarget").then(|| command.call_id()).flatten()
}

pub(crate) enum AttachmentRequest {
    Attach { id: i32, target: String, flattened: bool },
    Detach { id: i32, session: Option<String>, target: Option<String> },
    Error(Vec<u8>),
}

pub(crate) fn attachment_request(message: &[u8]) -> Option<AttachmentRequest> {
    let cbor = to_cbor(message).ok()?;
    let command = Dispatchable::parse(&cbor).ok()?;
    if !command.session_id().is_empty() { return None; }
    let id = command.call_id()?;
    let fields = match command.method() {
        b"Target.attachToTarget" => [
            Field { name: "targetId", kind: FieldKind::String, optional: false },
            Field { name: "flatten", kind: FieldKind::Bool, optional: true },
        ],
        b"Target.detachFromTarget" => [
            Field { name: "sessionId", kind: FieldKind::String, optional: true },
            Field { name: "targetId", kind: FieldKind::String, optional: true },
        ],
        _ => return None,
    };
    let values = match deserialize_params(command.params(), &fields) {
        Ok(values) => values,
        Err(data) => return Some(AttachmentRequest::Error(Reply { call_id: Some(id), body: Err((INVALID_PARAMS, "Invalid parameters".into(), Some(data))) }.serialize())),
    };
    if command.method() == b"Target.attachToTarget" {
        Some(AttachmentRequest::Attach { id, target: string_field(&values, 0)?.to_owned(), flattened: values[1] == Some(FieldValue::Bool(true)) })
    } else {
        let session = string_field(&values, 0).map(str::to_owned);
        let target = string_field(&values, 1).map(str::to_owned);
        if session.is_none() && target.is_none() {
            return Some(AttachmentRequest::Error(Reply::error(Some(id), INVALID_PARAMS, "Session id must be specified").serialize()));
        }
        Some(AttachmentRequest::Detach { id, session, target })
    }
}

pub(crate) fn attachment_reply(id: i32, session: Option<&str>) -> Vec<u8> {
    let body = match session {
        Some(session) => { let mut out = String::from("{\"sessionId\":"); protocol_string(session, &mut out); out.push('}'); out },
        None => "{}".into(),
    };
    Reply { call_id: Some(id), body: Ok(body) }.serialize()
}

pub(crate) fn attachment_error(id: i32, message: &str) -> Vec<u8> {
    Reply::error(Some(id), INVALID_PARAMS, message).serialize()
}

pub(crate) fn attachment_conflict(id: i32) -> Vec<u8> {
    Reply::error(Some(id), -32000, "Multiple sessions attached, specify id.").serialize()
}

pub(crate) fn scoped_len(message: &[u8], session: &str) -> usize {
    let Some(end) = message.iter().rposition(|byte| !byte.is_ascii_whitespace()) else { return message.len(); };
    if message[end] != b'}' { return message.len(); }
    let mut encoded = String::new();
    protocol_string(session, &mut encoded);
    message.len().saturating_add(b",\"sessionId\":".len()).saturating_add(encoded.len())
}

pub(crate) fn scoped(message: &[u8], session: &str) -> Vec<u8> {
    let Some(end) = message.iter().rposition(|byte| !byte.is_ascii_whitespace()) else { return message.to_vec(); };
    if message[end] != b'}' { return message.to_vec(); }
    let mut out = message[..end].to_vec();
    out.extend_from_slice(b",\"sessionId\":");
    let mut encoded = String::new();
    protocol_string(session, &mut encoded);
    out.extend_from_slice(encoded.as_bytes());
    out.push(b'}');
    out.extend_from_slice(&message[end + 1..]);
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn auto_attach_requires_the_routed_attachment() {
        let command = br#"{"id":7,"sessionId":"A","method":"Target.setAutoAttach","params":{"autoAttach":true,"waitForDebuggerOnStart":false,"flatten":true}}"#;
        let page = Session::Page("example".to_owned());
        let request = auto_attach_request(command, &page, Some("A"))
            .expect("matching attachment must route the command")
            .expect("valid auto-attach parameters");
        assert_eq!(request.id, 7);
        assert!(request.enabled, "lost autoAttach flag");
        assert!(request.flattened, "lost flatten flag");
        assert!(auto_attach_request(command, &page, Some("B")).is_none(), "accepted another session");
        assert!(auto_attach_request(command, &page, None).is_none(), "accepted an unscoped route");
    }

    #[test]
    fn scoped_size_accounts_for_escaping_and_trailing_whitespace() {
        for message in [&b"{}  "[..], &b"not json"[..], &b"  "[..]] {
            let session = "\"\n";
            assert_eq!(super::scoped_len(message, session), super::scoped(message, session).len());
        }
    }

    use super::*;
    use crate::registry::SequenceIds;
    use crate::registry::TargetKind;

    fn identity() -> Identity {
        Identity {
            protocol_version: "1.3".into(),
            product: "Chrome/1".into(),
            revision: "@r".into(),
            user_agent: "UA".into(),
            js_version: "1".into(),
        }
    }

    fn ask(message: &str) -> String {
        let mut registry = Registry::new(Box::new(SequenceIds::new()), Some("b".into()), vec![Target::new("T1", TargetKind::Page, "about:blank", "about:blank")]);
        String::from_utf8(handle_message(message.as_bytes(), &mut registry, &identity()).reply).expect("JSON is UTF-8")
    }

    #[test]
    fn document_commands_preserve_url_escapes_and_validate_navigation_before_dispatch() {
        let raw = "HTTP://Forms.TEST:80/a%2Fb?q=x%26y#here";
        let canonical = "http://forms.test/a%2Fb?q=x%26y#here";
        let mut targets = registry();
        let command = format!(r#"{{"id":1,"method":"Target.createTarget","params":{{"url":"{raw}"}}}}"#);
        handle_message(command.as_bytes(), &mut targets, &identity());
        assert_eq!(targets.targets().last().unwrap().url, canonical);
        let command = format!(r#"{{"id":2,"method":"Page.navigate","params":{{"url":"{raw}"}}}}"#);
        assert_eq!(navigation_request(command.as_bytes(), false).unwrap().unwrap(), NavigateRequest { id: 2, url: canonical.to_owned(), referrer: None });
        for invalid in ["", "notaurl", "http://["] {
            let command = format!(r#"{{"id":3,"method":"Page.navigate","params":{{"url":"{invalid}"}}}}"#);
            assert_eq!(navigation_request(command.as_bytes(), false).unwrap().unwrap_err(),
                br#"{"id":3,"error":{"code":-32000,"message":"Cannot navigate to invalid URL"}}"#);
        }
    }

    #[test]
    fn network_enable_is_an_empty_result_that_enables_the_domain() {
        let answer = handle_message(br#"{"id":3,"method":"Network.enable"}"#, &mut registry(), &identity());
        assert_eq!(String::from_utf8(answer.reply).expect("JSON is UTF-8"), r#"{"id":3,"result":{}}"#);
        assert!(answer.enabled_network);
        let refused = handle_message(br#"{"id":5,"method":"Network.enable","params":5}"#, &mut registry(), &identity());
        assert!(String::from_utf8(refused.reply).expect("JSON is UTF-8").contains(r#""error""#));
        assert!(!refused.enabled_network, "a refused enable delivers no events");
    }

    fn registry() -> Registry {
        Registry::new(Box::new(SequenceIds::new()), Some("b".into()), vec![Target::new("T1", TargetKind::Page, "about:blank", "about:blank")])
    }

    #[test]
    fn replies_match_chromiums_text() {
        assert_eq!(ask(r#"{"id":1,"method":"Browser.getVersion"}"#), r#"{"id":1,"result":{"protocolVersion":"1.3","product":"Chrome/1","revision":"@r","userAgent":"UA","jsVersion":"1"}}"#);
        assert_eq!(ask(r#"{"id":2,"method":"Nope.nothing"}"#), r#"{"id":2,"error":{"code":-32601,"message":"'Nope.nothing' wasn't found"}}"#);
        assert_eq!(ask(r#"{"method":"Browser.getVersion"}"#), r#"{"error":{"code":-32600,"message":"Message must have integer 'id' property"}}"#);
        assert_eq!(ask("{not json"), r#"{"error":{"code":-32700,"message":"JSON: string literal expected at position 1"}}"#);
        assert_eq!(
            ask(r#"{"id":7,"method":"Target.activateTarget","params":{}}"#),
            r#"{"id":7,"error":{"code":-32602,"message":"Invalid parameters","data":"Failed to deserialize params.targetId - BINDINGS: mandatory field missing at position 8"}}"#
        );
    }

    #[test]
    fn targets_are_listed_activated_and_closed_by_command() {
        assert!(ask(r#"{"id":1,"method":"Target.getTargets"}"#).contains(r#""targetId":"T1","type":"page""#));
        assert_eq!(ask(r#"{"id":1,"method":"Target.activateTarget","params":{"targetId":"T1"}}"#), r#"{"id":1,"result":{}}"#);
        assert_eq!(ask(r#"{"id":1,"method":"Target.closeTarget","params":{"targetId":"nope"}}"#), r#"{"id":1,"error":{"code":-32602,"message":"No target with given id found"}}"#);
    }

    #[test]
    fn create_target_new_window_and_window_lookup_preserve_ownership() {
        let mut registry = registry();
        let reply = handle_message(br#"{"id":1,"method":"Target.createTarget","params":{"url":"about:blank","newWindow":true}}"#, &mut registry, &identity());
        let reply = String::from_utf8(reply.reply).unwrap();
        let target_id = reply.split("\"targetId\":\"").nth(1).unwrap().split('"').next().unwrap();
        assert_eq!(registry.get(target_id).unwrap().window_id(), 2);
        assert_eq!(registry.active_window(), 2);
        let command = format!(r#"{{"id":2,"method":"Browser.getWindowForTarget","params":{{"targetId":"{target_id}"}}}}"#);
        let reply = handle_message(command.as_bytes(), &mut registry, &identity());
        assert!(String::from_utf8(reply.reply).unwrap().contains(r#""windowId":2,"bounds":{"left":20,"top":20,"width":780,"height":580"#));
        let activate = format!(r#"{{"id":3,"method":"Target.activateTarget","params":{{"targetId":"T1"}}}}"#);
        handle_message(activate.as_bytes(), &mut registry, &identity());
        assert_eq!(registry.active_window(), 1);
    }

    #[test]
    fn window_lookup_defaults_to_attached_target_and_reports_chromium_errors() {
        let mut registry = registry();
        let attached = handle_scoped_message(br#"{"id":1,"method":"Browser.getWindowForTarget"}"#, &mut registry, &identity(), true, Some("T1"));
        assert!(String::from_utf8(attached.reply).unwrap().contains(r#""windowId":1"#));
        let unscoped = handle_message(br#"{"id":1,"method":"Browser.getWindowForTarget"}"#, &mut registry, &identity());
        assert_eq!(String::from_utf8(unscoped.reply).unwrap(), r#"{"id":1,"error":{"code":-32000,"message":"No web contents in the target"}}"#);
        let missing = handle_message(br#"{"id":1,"method":"Browser.getWindowForTarget","params":{"targetId":"missing"}}"#, &mut registry, &identity());
        assert_eq!(String::from_utf8(missing.reply).unwrap(), r#"{"id":1,"error":{"code":-32000,"message":"No target with given id"}}"#);
    }
}
