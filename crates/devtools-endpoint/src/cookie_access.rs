//! Bounded debugger cookie queries delivered to the browser's cookie authority.

use std::sync::{Arc, Weak};
use smol::channel::Receiver;
use crate::cbor::{Token, Tokenizer};
use crate::cdp::Answer;
use crate::dispatchable::{Dispatchable, Field, FieldKind, FieldValue, deserialize_params};
use crate::handler::{Handler, Session, SessionSink};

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
    urls: Vec<String>,
    page_url: String,
    id: i32,
    sink: Weak<SessionSink>,
    closed: Receiver<()>,
    session_closed: Receiver<()>,
    answered: bool,
}
impl CookieQuery {
    /// The URLs requested by the debugger.
    pub fn urls(&self) -> &[String] { &self.urls }
    /// The top-level document URL used to select the partition.
    pub fn page_url(&self) -> &str { &self.page_url }
    /// Waits until the page owning the query closes.
    pub async fn wait_closed(&self) {
        smol::future::or(async { let _ = self.closed.recv().await; }, async { let _ = self.session_closed.recv().await; }).await;
    }
    /// Completes the query if its target still exists.
    pub fn complete(mut self, result: Result<Vec<CookieDetails>, ()>) {
        self.answered = true;
        let reply = if self.closed.is_closed() || self.session_closed.is_closed() || result.is_err() { error(self.id, -32000, "Cookie store unavailable", None) }
            else { cookies_reply(self.id, &result.expect("checked cookie query result")) };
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

impl Handler {
    pub(crate) fn handle_cookie_query(&self, session: &Session, sink: &Arc<SessionSink>, message: &[u8]) -> Option<Answer> {
        let sender = self.cookie_queries.get()?;
        let Session::Page(target_id) = session else { return None };
        if !sink.is_active() { return None; }
        let cbor = crate::json_parser::to_cbor(message).ok()?;
        let command = Dispatchable::parse(&cbor).ok()?;
        if sink.session_id().is_none() && !command.session_id().is_empty() { return None; }
        if command.method() != b"Network.getCookies" { return None; }
        let id = command.call_id()?;
        let fields = [Field { name: "urls", kind: FieldKind::Array, optional: true }];
        let values = match deserialize_params(command.params(), &fields) {
            Ok(values) => values,
            Err(data) => return Some(Answer { reply: error(id, -32602, "Invalid parameters", Some(&data)), enabled_network: false }),
        };
        let registry = self.registry();
        let target = registry.get(target_id)?;
        let page_url = target.url.clone();
        let closed = target.closed();
        let urls = if let Some(FieldValue::Array(bytes)) = &values[0] {
            let mut tokenizer = Tokenizer::new(bytes);
            tokenizer.enter_envelope();
            tokenizer.next();
            let mut urls = Vec::new();
            while tokenizer.token() != Token::Stop {
                let value = match tokenizer.token() {
                    Token::String8 => String::from_utf8_lossy(tokenizer.string8()).into_owned(),
                    Token::String16 => tokenizer.string16(),
                    _ => return Some(Answer { reply: error(id, -32602, "Invalid parameters", Some("urls must contain strings")), enabled_network: false }),
                };
                if urls.len() == 64 { return Some(Answer { reply: error(id, -32602, "Too many cookie URLs", None), enabled_network: false }); }
                urls.push(value);
                tokenizer.next();
            }
            urls
        } else { vec![page_url.clone()] };
        drop(registry);
        let query = CookieQuery { urls, page_url, id, sink: Arc::downgrade(sink), closed, session_closed: sink.closed(), answered: false };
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
        assert_eq!(query.urls(), ["http://a.test/"]);
        sink.detach();
        smol::block_on(query.wait_closed());
        query.complete(Ok(Vec::new()));
        assert!(sink.take_pending().is_empty());
    }
}
