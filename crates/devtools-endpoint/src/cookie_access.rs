//! Bounded debugger cookie queries delivered to the browser's cookie authority.

use std::sync::{Arc, Weak};
use smol::channel::Receiver;
use crate::cdp::Answer;
use crate::dispatchable::{Dispatchable, Field, FieldKind, FieldValue, deserialize_params};
use crate::handler::{Handler, Session, SessionSink};

/// Maximum encoded request size for cookie management.
pub const MAX_COOKIE_MANAGEMENT_REQUEST: usize = 4 * 1024 * 1024;

/// A canonical cookie exposed by Network.getCookies.
pub struct CookieDetails {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    pub expires: f64,
    pub http_only: bool,
    pub secure: bool,
    pub session: bool,
    pub same_site: Option<&'static str>,
    pub priority: &'static str,
    pub source_scheme: &'static str,
    pub source_port: i32,
    pub partition: Option<(String, bool)>,
}

/// Cookie commands delivered to the browser owner.
pub enum CookieCommand {
    Get { urls: Vec<String>, page_url: String },
    Manage { method: CookieMethod, target: CookieTarget, message: Vec<u8> },
}

impl std::fmt::Debug for CookieCommand {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Get { urls, .. } => formatter.debug_struct("Get").field("url_count", &urls.len()).finish(),
            Self::Manage { method, .. } => formatter.debug_struct("Manage").field("method", method).finish(),
        }
    }
}

/// The target that issued a cookie command. Only the browser can name a browser context.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CookieTarget { Browser, Page }

/// Profile cookie management commands.
#[derive(Clone, Copy, Debug)]
pub enum CookieMethod { GetAll, Set, SetMany, Delete, Clear, StorageGet, StorageSet, StorageClear }

/// The result returned by the cookie authority.
pub enum CookieReply {
    Cookies(Vec<CookieDetails>),
    Success(bool),
    Done,
}

impl std::fmt::Debug for CookieReply {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cookies(cookies) => formatter.debug_struct("Cookies").field("count", &cookies.len()).finish(),
            Self::Success(success) => formatter.debug_tuple("Success").field(success).finish(),
            Self::Done => formatter.write_str("Done"),
        }
    }
}

/// A cookie command's protocol failure.
#[derive(Debug)]
pub enum CookieError {
    InvalidParameters(String),
    StoreUnavailable,
}

impl std::fmt::Display for CookieError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::InvalidParameters(message) => message,
            Self::StoreUnavailable => "Cookie store unavailable",
        })
    }
}

impl std::error::Error for CookieError {}

/// Cookie queries accepted from attached debugger sessions.
pub struct CookieQueries(Receiver<CookieQuery>);
impl CookieQueries {
    pub(crate) fn new(receiver: Receiver<CookieQuery>) -> Self { Self(receiver) }
    /// Receives a query until the endpoint shuts down.
    pub async fn recv(&self) -> Option<CookieQuery> { self.0.recv().await.ok() }
}
impl Drop for CookieQueries {
    fn drop(&mut self) { self.0.close(); while self.0.try_recv().is_ok() {} }
}

/// A request associated with one page's current top-level URL.
pub struct CookieQuery {
    command: CookieCommand,
    id: i32,
    sink: Weak<SessionSink>,
    closed: Receiver<()>,
    session_closed: Receiver<()>,
    answered: bool,
}
impl CookieQuery {
    /// The operation and target context requested by the debugger.
    pub fn command(&self) -> &CookieCommand { &self.command }
    /// Waits until the page owning the query closes.
    pub async fn wait_closed(&self) {
        smol::future::or(async { let _ = self.closed.recv().await; }, async { let _ = self.session_closed.recv().await; }).await;
    }
    /// Completes the query if its target still exists.
    pub fn complete(mut self, result: Result<CookieReply, CookieError>) {
        self.answered = true;
        if self.closed.is_closed() || self.session_closed.is_closed() { return; }
        let reply = match result {
            Ok(CookieReply::Cookies(cookies)) => cookies_reply(self.id, &cookies),
            Ok(CookieReply::Success(success)) => format!("{{\"id\":{},\"result\":{{\"success\":{success}}}}}", self.id).into_bytes(),
            Ok(CookieReply::Done) => format!("{{\"id\":{},\"result\":{{}}}}", self.id).into_bytes(),
            Err(CookieError::InvalidParameters(message)) => error(self.id, -32602, &message, None),
            Err(CookieError::StoreUnavailable) => error(self.id, -32000, "Cookie store unavailable", None),
        };
        if let Some(sink) = self.sink.upgrade() { sink.push(&reply); }
    }
}
impl Drop for CookieQuery {
    fn drop(&mut self) {
        if !self.answered && let Some(sink) = self.sink.upgrade() { sink.push(&error(self.id, -32000, "Cookie store unavailable", None)); }
    }
}

fn error(id: i32, code: i32, message: &str, data: Option<&str>) -> Vec<u8> {
    let mut out = format!("{{\"id\":{id},\"error\":{{\"code\":{code},\"message\":");
    crate::json::protocol_string(message, &mut out);
    if let Some(data) = data { out.push_str(",\"data\":"); crate::json::protocol_string(data, &mut out); }
    out.push_str("}}");
    out.into_bytes()
}

fn cookies_reply(id: i32, cookies: &[CookieDetails]) -> Vec<u8> {
    use std::fmt::Write;
    let mut out = format!("{{\"id\":{id},\"result\":{{\"cookies\":[");
    for (index, cookie) in cookies.iter().enumerate() {
        if index != 0 { out.push(','); }
        out.push_str("{\"name\":"); crate::json::protocol_string(&cookie.name, &mut out);
        out.push_str(",\"value\":"); crate::json::protocol_string(&cookie.value, &mut out);
        out.push_str(",\"domain\":"); crate::json::protocol_string(&cookie.domain, &mut out);
        out.push_str(",\"path\":"); crate::json::protocol_string(&cookie.path, &mut out);
        write!(out, ",\"expires\":{},\"size\":{},\"httpOnly\":{},\"secure\":{},\"session\":{}", cookie.expires,
            cookie.name.len() + cookie.value.len(), cookie.http_only, cookie.secure, cookie.session).unwrap();
        if let Some(same_site) = cookie.same_site { out.push_str(",\"sameSite\":"); crate::json::protocol_string(same_site, &mut out); }
        out.push_str(",\"priority\":"); crate::json::protocol_string(cookie.priority, &mut out);
        out.push_str(",\"sourceScheme\":"); crate::json::protocol_string(cookie.source_scheme, &mut out);
        write!(out, ",\"sourcePort\":{}", cookie.source_port).unwrap();
        if let Some((site, cross)) = &cookie.partition {
            out.push_str(",\"partitionKey\":{\"topLevelSite\":"); crate::json::protocol_string(site, &mut out);
            write!(out, ",\"hasCrossSiteAncestor\":{cross}}}").unwrap();
        }
        out.push('}');
    }
    out.push_str("]}}");
    out.into_bytes()
}

impl CookieMethod {
    fn validate(self, params: Option<&[u8]>) -> Result<(), String> {
        use FieldKind::{ArrayOf, Bool, Double, Int, ObjectWith, String};
        const fn required(name: &'static str, kind: FieldKind) -> Field { Field { name, kind, optional: false } }
        const fn optional(name: &'static str, kind: FieldKind) -> Field { Field { name, kind, optional: true } }
        const LOCATION: [Field; 3] = [optional("url", String), optional("domain", String), optional("path", String)];
        const PARTITION: Field = optional("partitionKey", ObjectWith(&[
            required("hasCrossSiteAncestor", Bool), required("topLevelSite", String),
        ]));
        const SET: &[Field] = &[required("name", String), required("value", String), LOCATION[0], LOCATION[1], LOCATION[2],
            optional("secure", Bool), optional("httpOnly", Bool), optional("sameSite", String), optional("expires", Double),
            optional("priority", String), optional("sourceScheme", String), optional("sourcePort", Int), PARTITION];
        let context = optional("browserContextId", String);
        let cookies = required("cookies", ArrayOf(&ObjectWith(SET)));
        let delete = [required("name", String), LOCATION[0], LOCATION[1], LOCATION[2], PARTITION];
        let fields: &[Field] = match self {
            Self::GetAll | Self::Clear => return Ok(()),
            Self::Set => SET,
            Self::SetMany => &[cookies],
            Self::Delete => &delete,
            Self::StorageGet | Self::StorageClear => &[context],
            Self::StorageSet => &[cookies, context],
        };
        deserialize_params(params, fields).map(|_| ())
    }
}

impl Handler {
    pub(crate) fn handle_cookie_query(&self, session: &Session, sink: &Arc<SessionSink>, message: &[u8]) -> Option<Answer> {
        let sender = self.cookie_queries.get()?;
        if !sink.is_active() { return None; }
        let cbor = crate::json_parser::to_cbor(message).ok()?;
        let command = Dispatchable::parse(&cbor).ok()?;
        if sink.session_id().is_none() && !command.session_id().is_empty() { return None; }
        let id = command.call_id()?;
        let method = match command.method() {
            b"Network.getCookies" => None,
            b"Network.getAllCookies" => Some(CookieMethod::GetAll),
            b"Network.setCookie" => Some(CookieMethod::Set),
            b"Network.setCookies" => Some(CookieMethod::SetMany),
            b"Network.deleteCookies" => Some(CookieMethod::Delete),
            b"Network.clearBrowserCookies" => Some(CookieMethod::Clear),
            b"Storage.getCookies" => Some(CookieMethod::StorageGet),
            b"Storage.setCookies" => Some(CookieMethod::StorageSet),
            b"Storage.clearCookies" => Some(CookieMethod::StorageClear),
            _ => return None,
        };
        let session_closed = sink.closed();
        let (page_url, closed) = match session {
            Session::Page(target_id) => {
                let registry = self.registry();
                let target = registry.get(target_id)?;
                (target.url.clone(), target.closed())
            }
            Session::Browser if matches!(method, Some(CookieMethod::StorageGet | CookieMethod::StorageSet | CookieMethod::StorageClear)) =>
                (String::new(), session_closed.clone()),
            Session::Browser => return None,
        };
        if let Some(method) = method {
            if message.len() > MAX_COOKIE_MANAGEMENT_REQUEST {
                return Some(Answer { reply: error(id, -32602, "Cookie command exceeds the request limit", None), enabled_network: false });
            }
            if let Err(data) = method.validate(command.params()) {
                return Some(Answer { reply: error(id, -32602, "Invalid parameters", Some(&data)), enabled_network: false });
            }
            let target = match session { Session::Browser => CookieTarget::Browser, Session::Page(_) => CookieTarget::Page };
            let command = CookieCommand::Manage { method, target, message: message.to_vec() };
            drop(sender.try_send(CookieQuery { command, id, sink: Arc::downgrade(sink), closed, session_closed, answered: false }));
            return Some(Answer { reply: Vec::new(), enabled_network: false });
        }
        let fields = [Field { name: "urls", kind: FieldKind::ArrayOf(&FieldKind::String), optional: true }];
        let mut values = match deserialize_params(command.params(), &fields) {
            Ok(values) => values,
            Err(data) => return Some(Answer { reply: error(id, -32602, "Invalid parameters", Some(&data)), enabled_network: false }),
        };
        let urls = if let Some(FieldValue::List(items)) = values[0].take() {
            if items.len() > 64 {
                return Some(Answer { reply: error(id, -32602, "Too many cookie URLs", None), enabled_network: false });
            }
            items.into_iter().map(|item| {
                let FieldValue::String(url) = item else { unreachable!("the URL array has string items") };
                url
            }).collect()
        } else { vec![page_url.clone()] };
        let command = CookieCommand::Get { urls, page_url };
        let query = CookieQuery { command, id, sink: Arc::downgrade(sink), closed, session_closed, answered: false };
        drop(sender.try_send(query));
        Some(Answer { reply: Vec::new(), enabled_network: false })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{Registry, SequenceIds, Target, TargetKind};

    #[test]
    fn queries_are_bounded_and_session_detach_cancels_waiters() {
        let target = Target::new("a", TargetKind::Page, "", "http://a.test/");
        let registry = Registry::new(Box::new(SequenceIds::new()), None, vec![target]);
        let handler = Handler::new(crate::launch::config(), registry, "127.0.0.1:0".parse().unwrap());
        let (send, receive) = smol::channel::bounded(1);
        handler.cookie_queries.set(send).ok().unwrap();
        let (sink, _) = handler.open_session(Session::Page("a".into()));
        let session = Session::Page("a".into());
        let first = br#"{"id":1,"method":"Network.getCookies","params":{"urls":["http://a.test/"]}}"#;
        let second = br#"{"id":2,"method":"Network.getCookies"}"#;
        assert!(handler.handle_cookie_query(&session, &sink, first).unwrap().reply.is_empty());
        assert!(handler.handle_cookie_query(&session, &sink, second).unwrap().reply.is_empty());
        let pending = sink.take_pending();
        assert_eq!(pending.len(), 1);
        assert!(String::from_utf8_lossy(&pending[0]).contains("Cookie store unavailable"));
        let query = smol::block_on(receive.recv()).unwrap();
        assert!(matches!(query.command(), CookieCommand::Get { urls, .. } if urls == &["http://a.test/"]));
        sink.detach();
        smol::block_on(query.wait_closed());
        query.complete(Ok(CookieReply::Cookies(Vec::new())));
        assert!(sink.take_pending().is_empty());
    }
}
