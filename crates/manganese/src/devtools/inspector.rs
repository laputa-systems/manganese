mod dom;

pub(super) use dom::{Dom, NodeIds};

use base64::Engine as _;
use devtools_endpoint::dispatchable::{Dispatchable, Field, FieldKind, FieldValue, deserialize_params};
use devtools_endpoint::endpoint::{EventPublisher, RendererClient, RendererCommand, RendererRequest};
use devtools_endpoint::json::{protocol_string, protocol_utf16};
use devtools_endpoint::json_parser::to_cbor;
use devtools_endpoint::registry::UniqueContextId;

use web_protocol::{InspectorValue, ValueFailure};

use crate::browser::Value;
use crate::identity::PageIdentity;
use super::{DEFAULT_HEIGHT, DEFAULT_WIDTH, Evaluation, Tab};

#[derive(Debug)]
enum Error {
    Page(std::io::Error),
    Copy(ValueFailure),
    Invalid(String),
    Unavailable(String),
    Unknown,
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self { Self::Page(error) }
}

type Result<T> = std::result::Result<T, Error>;

fn quote(text: &str) -> String {
    let mut out = String::new();
    protocol_string(text, &mut out);
    out
}

fn required(name: &'static str, kind: FieldKind) -> Field { Field { name, kind, optional: false } }

fn optional(name: &'static str, kind: FieldKind) -> Field { Field { name, kind, optional: true } }

fn fields<const N: usize>(params: Option<&[u8]>, spec: [Field; N]) -> Result<[Option<FieldValue>; N]> {
    deserialize_params(params, &spec).map_err(Error::Invalid)?.try_into()
        .map_err(|_| Error::Unavailable("Invalid parameter descriptor".into()))
}

fn write_value(value: &InspectorValue, out: &mut String) {
    use std::fmt::Write;

    match value {
        InspectorValue::Null => out.push_str("null"),
        InspectorValue::Boolean(b) => out.push_str(if *b { "true" } else { "false" }),
        InspectorValue::Number(n) => { let _ = write!(out, "{n}"); }
        InspectorValue::String(units) => protocol_utf16(units, out),
        InspectorValue::Array(entries) => {
            out.push('[');
            for (i, entry) in entries.iter().enumerate() {
                if i != 0 { out.push(','); }
                write_value(entry, out);
            }
            out.push(']');
        }
        InspectorValue::Object(entries) => {
            out.push('{');
            for (i, (key, entry)) in entries.iter().enumerate() {
                if i != 0 { out.push(','); }
                protocol_utf16(key, out);
                out.push(':');
                write_value(entry, out);
            }
            out.push('}');
        }
    }
}

fn remote_object(value: Value) -> String {
    match value {
        Value::Undefined => r#"{"type":"undefined"}"#.into(),
        Value::Null => r#"{"type":"object","subtype":"null","value":null}"#.into(),
        Value::Boolean(b) => format!(r#"{{"type":"boolean","value":{b}}}"#),
        Value::String(units) => {
            let mut text = String::from(r#"{"type":"string","value":"#);
            protocol_utf16(&units, &mut text);
            text.push('}');
            text
        }
        Value::BigInt(mut digits) => {
            digits.push('n');
            let value = quote(&digits);
            format!(r#"{{"type":"bigint","unserializableValue":{value},"description":{value}}}"#)
        }
        Value::Number(n) => {
            let special = if n.is_nan() { Some("NaN") }
                else if n == f64::INFINITY { Some("Infinity") }
                else if n == f64::NEG_INFINITY { Some("-Infinity") }
                else if n == 0. && n.is_sign_negative() { Some("-0") }
                else { None };
            if let Some(repr) = special {
                format!(r#"{{"type":"number","unserializableValue":"{repr}","description":"{repr}"}}"#)
            } else {
                format!(r#"{{"type":"number","value":{n},"description":"{n}"}}"#)
            }
        }
    }
}

impl Tab {
    fn origin(&self) -> String {
        self.page.base().map_or_else(|| "null".into(), |url| url.origin().ascii_serialization())
    }

    pub(super) fn frame_info(&self) -> String {
        let (url, fragment) = self.document.url().split_once('#').map_or((self.document.url(), String::new()),
            |(url, fragment)| (url, format!(r#","urlFragment":{}"#, quote(&format!("#{fragment}")))));
        let base = self.page.base();
        let domain = base.and_then(|url| url.host_str()).map(manganese_url::private_domain_and_registry).unwrap_or("");
        let local = base.is_some_and(|url| http1::request_url::RequestUrl::parse(url.as_str()).is_ok_and(|u| u.is_localhost()));
        let security = if base.is_some_and(|url| url.scheme() == "https") {
            "Secure"
        } else if local { "SecureLocalhost" } else { "InsecureScheme" };
        format!(
            r#"{{"id":"{}","loaderId":"{}","url":{}{fragment},"domainAndRegistry":{},"securityOrigin":{},"securityOriginDetails":{{"isLocalhost":{local}}},"mimeType":"text/html","secureContextType":"{security}","crossOriginIsolatedContextType":"NotIsolated","gatedAPIFeatures":[]}}"#,
            self.frame, self.loader, quote(url), quote(domain), quote(&self.origin()),
        )
    }

    pub(super) fn notify_context(&self, client: &RendererClient) {
        let origin = self.page.base().map_or_else(|| "://".into(), |url| url.origin().ascii_serialization());
        client.notify(format!(
            r#"{{"method":"Runtime.executionContextCreated","params":{{"context":{{"id":{},"origin":{},"name":"","uniqueId":"{}","auxData":{{"isDefault":true,"type":"default","frameId":"{}"}}}}}}}}"#,
            self.context, quote(&origin), self.unique, self.frame,
        ).as_bytes());
    }

    fn evaluate(&mut self, params: Option<&[u8]>) -> Result<String> {
        use FieldKind::{Bool, Double, Int, Object, String as Text, Utf16};
        let [source, id, unique, command_line, gesture, side_effect, timeout, repl, options, by_value] = fields(params, [
            required("expression", Utf16), optional("contextId", Int), optional("uniqueContextId", Text),
            optional("includeCommandLineAPI", Bool), optional("userGesture", Bool), optional("throwOnSideEffect", Bool),
            optional("timeout", Double), optional("replMode", Bool), optional("serializationOptions", Object),
            optional("returnByValue", Bool),
        ])?;
        let Some(FieldValue::Utf16(source)) = source else { return Err(Error::Invalid("expression".into())); };
        if id.is_some() && unique.is_some() {
            return Err(Error::Invalid("contextId and uniqueContextId are mutually exclusive".into()));
        }
        if let Some(FieldValue::String(text)) = unique {
            let selected = UniqueContextId::parse(&text)
                .ok_or_else(|| Error::Invalid("invalid uniqueContextId".into()))?;
            if selected != self.unique { return Err(Error::Invalid("uniqueContextId not found".into())); }
        }
        if matches!(id, Some(FieldValue::Int(id)) if id != self.context) {
            return Err(Error::Unavailable("Cannot find context with specified id".into()));
        }
        if [command_line, gesture, side_effect, repl].contains(&Some(FieldValue::Bool(true)))
            || timeout.is_some() || options.is_some() {
            return Err(Error::Unavailable("Unsupported evaluation option".into()));
        }
        if source.len() > web_protocol::MAX_SCRIPT / 2 {
            return Err(Error::Invalid("Script exceeds 1 MiB".into()));
        }
        let by_value = matches!(by_value, Some(FieldValue::Bool(true)));
        match self.page.evaluate(&source, by_value)? {
            Evaluation::ByValue(value) => {
                let mut reply = String::from(r#"{"result":{"type":"object","value":"#);
                write_value(&value, &mut reply);
                reply.push_str("}}");
                Ok(reply)
            }
            Evaluation::ValueError(reason) => Err(Error::Copy(reason)),
            Evaluation::Returned(value) => {
                let object = remote_object(value);
                Ok(format!(r#"{{"result":{object}}}"#))
            }
            Evaluation::Thrown(value) => {
                self.exception_id = self.exception_id.checked_add(1)
                    .ok_or_else(|| Error::Unavailable("Exception ID limit reached".into()))?;
                let (object, exception) = match value {
                    Some(value) => {
                        let object = remote_object(value);
                        let entry = format!(r#","exception":{object}"#);
                        (object, entry)
                    }
                    None => (remote_object(Value::Undefined), String::new()),
                };
                Ok(format!(
                    r#"{{"result":{object},"exceptionDetails":{{"exceptionId":{},"text":"Uncaught","lineNumber":0,"columnNumber":0,"executionContextId":{}{exception}}}}}"#,
                    self.exception_id, self.context,
                ))
            }
        }
    }

    fn layout_metrics(&mut self) -> Result<String> {
        let web_protocol::ViewportMetrics {
            client_width, client_height, content_width, content_height, x, y,
        } = self.page.viewport(self.width, self.height)?;
        let view = format!(r#""pageX":{x},"pageY":{y},"clientWidth":{client_width},"clientHeight":{client_height}"#);
        let layout = format!("{{{view}}}");
        let visual = format!(r#"{{"offsetX":0,"offsetY":0,{view},"scale":1,"zoom":1}}"#);
        let content = format!(r#"{{"x":0,"y":0,"width":{content_width},"height":{content_height}}}"#);
        Ok(format!(
            r#"{{"layoutViewport":{layout},"visualViewport":{visual},"contentSize":{content},"cssLayoutViewport":{layout},"cssVisualViewport":{visual},"cssContentSize":{content}}}"#,
        ))
    }

    fn screenshot(&mut self, params: Option<&[u8]>) -> Result<String> {
        use FieldKind::{Bool, Object, String as Text};
        let [format, clip, surface, beyond] = fields(params, [
            optional("format", Text), optional("clip", Object), optional("fromSurface", Bool),
            optional("captureBeyondViewport", Bool),
        ])?;
        if matches!(format, Some(FieldValue::String(ref name)) if name != "png")
            || clip.is_some() || surface == Some(FieldValue::Bool(false)) {
            return Err(Error::Unavailable("Only unclipped PNG surface captures are supported".into()));
        }
        let area = match beyond {
            Some(FieldValue::Bool(true)) => crate::browser::Capture::Document,
            _ => crate::browser::Capture::Viewport,
        };
        let png = self.page.screenshot(self.width, self.height, area)?;
        let data = base64::engine::general_purpose::STANDARD.encode(png);
        Ok(format!(r#"{{"data":"{data}"}}"#))
    }

    fn mouse(&mut self, params: Option<&[u8]>) -> Result<()> {
        use FieldKind::{Double, Int, String as Text};
        use web_protocol::{MouseAction, MouseInput, WheelInput};
        let [kind, x, y, button, count, buttons, modifiers, pointer, dx, dy, force, pressure, tilt_x, tilt_y, twist] =
            fields(params, [
                required("type", Text), required("x", Double), required("y", Double),
                optional("button", Text), optional("clickCount", Int), optional("buttons", Int),
                optional("modifiers", Int), optional("pointerType", Text), optional("deltaX", Double),
                optional("deltaY", Double), optional("force", Double), optional("tangentialPressure", Double),
                optional("tiltX", Double), optional("tiltY", Double), optional("twist", Int),
            ])?;
        let (Some(FieldValue::String(kind)), Some(FieldValue::Double(x)), Some(FieldValue::Double(y))) =
            (kind, x, y) else { return Err(Error::Invalid("Missing mouse event fields".into())); };
        let click_count = match count {
            Some(FieldValue::Int(n)) => u8::try_from(n).map_err(|_| Error::Invalid("Invalid click count".into()))?,
            _ => 0,
        };
        let button = match button.as_ref() {
            Some(FieldValue::String(name)) => name.as_str(),
            _ => "none",
        };
        if modifiers.is_some_and(|value| value != FieldValue::Int(0))
            || matches!(pointer, Some(FieldValue::String(ref name)) if name != "mouse")
            || [force, pressure, tilt_x, tilt_y, twist].iter().any(Option::is_some) {
            return Err(Error::Unavailable("Unsupported pointer options".into()));
        }
        if kind == "mouseWheel" {
            let (Some(FieldValue::Double(dx)), Some(FieldValue::Double(dy))) = (dx, dy) else {
                return Err(Error::Invalid("Wheel input requires deltaX and deltaY".into()));
            };
            if button != "none" || click_count != 0 || buttons.is_some_and(|v| v != FieldValue::Int(0)) {
                return Err(Error::Unavailable("Wheel input with pressed buttons is unsupported".into()));
            }
            let input = WheelInput::new(x, y, dx, dy).map_err(|e| Error::Invalid(e.to_string()))?;
            return Ok(self.page.wheel(self.width, self.height, input)?);
        }
        let (action, mask) = match (kind.as_str(), button) {
            ("mouseMoved", "none") if click_count == 0 => (MouseAction::Move, 0),
            ("mousePressed", "left") => (MouseAction::Press { click_count }, 1),
            ("mouseReleased", "left") => (MouseAction::Release { click_count }, 0),
            _ => return Err(Error::Invalid("Expected a move or left button transition".into())),
        };
        if buttons.is_some_and(|value| value != FieldValue::Int(mask)) || dx.is_some() || dy.is_some() {
            return Err(Error::Unavailable("Unsupported pointer options".into()));
        }
        let input = MouseInput::new(x, y, action).map_err(|e| Error::Invalid(e.to_string()))?;
        self.page.mouse(self.width, self.height, input)?;
        Ok(())
    }


    fn metrics(&mut self, params: Option<&[u8]>) -> Result<()> {
        use FieldKind::{Bool, Double, Int, Object};
        let [width, height, ratio, mobile, scale, clip, orientation, keep_size] = fields(params, [
            required("width", Int), required("height", Int), required("deviceScaleFactor", Double),
            required("mobile", Bool), optional("scale", Double), optional("viewport", Object),
            optional("screenOrientation", Object), optional("dontSetVisibleSize", Bool),
        ])?;
        let (Some(FieldValue::Int(w)), Some(FieldValue::Int(h))) = (width, height) else {
            return Err(Error::Invalid("Missing viewport size".into()));
        };
        if w < 0 || h < 0 || !matches!(ratio, Some(FieldValue::Double(0.0 | 1.0)))
            || mobile != Some(FieldValue::Bool(false))
            || !matches!(scale, None | Some(FieldValue::Double(1.0)))
            || clip.is_some() || orientation.is_some() || keep_size == Some(FieldValue::Bool(true)) {
            return Err(Error::Invalid("Only desktop viewports at scale one are supported".into()));
        }
        let width = if w == 0 { DEFAULT_WIDTH } else { w as u32 };
        let height = if h == 0 { DEFAULT_HEIGHT } else { h as u32 };
        if u64::from(width) * u64::from(height) > web_protocol::MAX_PIXELS as u64 {
            return Err(Error::Invalid("Viewport exceeds pixel limit".into()));
        }
        self.width = width;
        self.height = height;
        Ok(())
    }

    pub(super) fn restore_metrics(&mut self, events: &EventPublisher) {
        for (_, message) in events.renderer_overrides(&self.frame) {
            if let Ok(cbor) = to_cbor(&message)
                && let Ok(command) = Dispatchable::parse(&cbor)
                && command.method() == b"Emulation.setDeviceMetricsOverride"
                && let Err(error) = self.metrics(command.params()) {
                eprintln!("manganese: cannot restore viewport: {}", error.message().1);
            }
        }
    }

    fn handle(&mut self, events: &EventPublisher, request: &RendererCommand, poll_requests: &mut bool) -> Result<String> {
        if let Some(change) = request.user_agent_override() {
            PageIdentity::resolve(Some(&change)).map_err(|reason| Error::Invalid(reason.into()))?;
            self.sync_identity(events, Some(request))?;
            return Ok("{}".into());
        }
        self.sync_identity(events, None)?;
        let (method, message) = match &request.request {
            RendererRequest::AddScript(script) => {
                *poll_requests = true;
                self.page.execute(&script.source)?;
                return Ok(format!(r#"{{"identifier":"{}"}}"#, script.identifier));
            }
            RendererRequest::Protocol { method, message } => (method, message),
        };
        let cbor = to_cbor(message).map_err(|_| Error::Invalid("Invalid message".into()))?;
        let command = Dispatchable::parse(&cbor).map_err(|_| Error::Invalid("Invalid command".into()))?;
        let params = command.params();
        match method.as_str() {
            "Runtime.evaluate" => {
                *poll_requests = true;
                return self.evaluate(params);
            }
            "Input.dispatchMouseEvent" => {
                *poll_requests = true;
                self.mouse(params)?;
            }
            "Runtime.enable" => {
                let client = request.client();
                self.runtime.retain(RendererClient::is_active);
                if !self.runtime.iter().any(|entry| client.same_session(entry)) {
                    self.notify_context(&client);
                    self.runtime.push(client);
                }
            }
            "Runtime.disable" => {
                let client = request.client();
                self.runtime.retain(|entry| entry.is_active() && !client.same_session(entry));
            }
            "Runtime.runIfWaitingForDebugger" => {}
            "Runtime.getHeapUsage" => {
                let crate::browser::HeapUsage { used, allocated } = self.page.heap_usage()?;
                return Ok(format!(r#"{{"usedSize":{used},"totalSize":{allocated},"embedderHeapUsedSize":0,"backingStorageSize":0}}"#));
            }
            "HeapProfiler.collectGarbage" | "Memory.forciblyPurgeJavaScriptMemory" => self.page.collect_garbage()?,
            "Page.getFrameTree" => return Ok(format!(r#"{{"frameTree":{{"frame":{}}}}}"#, self.frame_info())),
            "Page.getLayoutMetrics" => return self.layout_metrics(),
            "Page.captureScreenshot" => return self.screenshot(params),
            "Emulation.setDeviceMetricsOverride" => self.metrics(params)?,
            "Emulation.clearDeviceMetricsOverride" => {
                self.width = DEFAULT_WIDTH;
                self.height = DEFAULT_HEIGHT;
            }
            name => return self.dom_command(&request.client(), name, params),
        }
        Ok("{}".into())
    }

    pub(super) fn inspect(&mut self, request: RendererCommand, events: &EventPublisher) -> std::io::Result<()> {
        if !request.client().is_active() { return Ok(()); }
        let mut poll_requests = false;
        let id = request.id;
        let result = self.handle(events, &request, &mut poll_requests);
        let follow_up = if poll_requests { self.poll_requests(events) } else { Ok(()) };
        let result = match (&follow_up, result) {
            (Err(error), Ok(_)) if error.kind() == std::io::ErrorKind::InvalidData =>
                Err(Error::Unavailable("Invalid page reply".into())),
            (_, result) => result,
        };
        match result {
            Ok(value) => request.respond(format!(r#"{{"id":{id},"result":{value}}}"#).as_bytes()),
            Err(error) => {
                let (code, text) = error.message();
                let reply = format!(r#"{{"id":{id},"error":{{"code":{code},"message":{}}}}}"#, quote(&text));
                request.reject(reply.as_bytes());
            }
        }
        follow_up
    }
}

impl Error {
    fn message(&self) -> (i32, std::borrow::Cow<'_, str>) {
        match self {
            Self::Invalid(text) => (-32602, text.into()),
            Self::Unavailable(text) => (-32000, text.into()),
            Self::Page(error) => (-32000, error.to_string().into()),
            Self::Copy(ValueFailure::Chain) => (-32000, "Object reference chain is too long".into()),
            Self::Copy(ValueFailure::Unsupported) => (-32000, "Object couldn't be returned by value".into()),
            Self::Copy(ValueFailure::Internal) => (-32603, "Internal error".into()),
            Self::Unknown => (-32601, "Method not found".into()),
        }
    }
}
