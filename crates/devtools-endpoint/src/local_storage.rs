use std::fmt::Write as _;
use std::sync::{Arc, Mutex, Weak};
use std::sync::atomic::Ordering;

use smol::channel::Receiver;
use crate::cdp::Answer;
use crate::json::protocol_utf16;
use crate::dispatchable::{Dispatchable, Field, FieldKind, FieldValue, deserialize_params};
use crate::handler::{Handler, Session, SessionSink};
use crate::registry::Registry;

const FRAME_MISSING: &str = "Frame not found for the given storage id";

/// A first-party storage operation; names and values are JavaScript UTF-16 code units.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalStorageOperation {
    GetItems,
    Set { name: Vec<u16>, value: Vec<u16> },
    Remove { name: Vec<u16> },
    Clear,
}

/// The observable change produced by a successful mutation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalStorageEvent {
    Added { name: Vec<u16>, value: Vec<u16> },
    Updated { name: Vec<u16>, old_value: Vec<u16>, value: Vec<u16> },
    Removed { name: Vec<u16> },
    Cleared,
}

/// A read result or the observable effect of an atomic mutation.
#[derive(Debug)]
pub enum LocalStorageOutcome {
    Items(Vec<(Vec<u16>, Vec<u16>)>),
    Mutation(Option<LocalStorageEvent>),
}

/// A closed document or an unavailable storage owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalStorageError { TargetGone, Unavailable }

/// Bounded requests from debugger sessions; dropping the receiver rejects pending requests.
pub struct LocalStorageRequests(Receiver<LocalStorageCommand>);
impl LocalStorageRequests {
    pub(crate) fn new(receiver: Receiver<LocalStorageCommand>) -> Self { Self(receiver) }
    /// Waits for a request or endpoint shutdown.
    pub async fn recv(&self) -> Option<LocalStorageCommand> { self.0.recv().await.ok() }
}
impl Drop for LocalStorageRequests {
    fn drop(&mut self) {
        self.0.close();
        while self.0.try_recv().is_ok() {}
    }
}

/// A single request bound to the target and its committed document.
pub struct LocalStorageCommand {
    origin: String,
    is_local: bool,
    target_id: String,
    namespace: String,
    operation: LocalStorageOperation,
    id: i32,
    sink: Weak<SessionSink>,
    registry: Weak<Mutex<Registry>>,
    sessions: Weak<Mutex<Vec<(Session, Weak<SessionSink>)>>>,
    target_closed: Receiver<()>,
    document_replaced: Receiver<()>,
    answered: bool,
}

impl LocalStorageCommand {
    /// The canonical first-party origin for the storage area.
    pub fn storage_origin(&self) -> &str { &self.origin }
    /// Whether the operation addresses local storage.
    pub fn is_local(&self) -> bool { self.is_local }
    /// The target's persistent session-storage namespace.
    pub fn session_namespace(&self) -> &str { &self.namespace }
    /// The lifetime of the target owning a session storage namespace.
    pub fn target_lifetime(&self) -> crate::endpoint::TargetLifetime { crate::endpoint::TargetLifetime::new(self.target_closed.clone()) }
    /// The requested operation.
    pub fn operation(&self) -> &LocalStorageOperation { &self.operation }
    /// Whether the original target and committed document are still current.
    pub fn is_current(&self) -> bool { !self.target_closed.is_closed() && !self.document_replaced.is_closed() }

    /// Selects subscribed sessions before acknowledging a mutation, then publishes
    /// to them after the reply. Subscriptions made in response apply to later writes.
    pub fn complete(mut self, result: Result<LocalStorageOutcome, LocalStorageError>) {
        let current = self.is_current();
        self.answered = true;
        let (reply, event) = if !current {
            let event = match result {
                Ok(LocalStorageOutcome::Mutation(event)) if !matches!(self.operation, LocalStorageOperation::GetItems) => event,
                _ => None,
            };
            (error(self.id, -32000, FRAME_MISSING, None), event)
        } else { match result {
            Ok(LocalStorageOutcome::Items(items)) if matches!(self.operation, LocalStorageOperation::GetItems) => (items_reply(self.id, &items), None),
            Ok(LocalStorageOutcome::Mutation(event)) if !matches!(self.operation, LocalStorageOperation::GetItems) => (reply(self.id, "{}"), event),
            Ok(_) | Err(LocalStorageError::Unavailable) => (error(self.id, -32000, self.unavailable_message(), None), None),
            Err(LocalStorageError::TargetGone) => (error(self.id, -32000, FRAME_MISSING, None), None),
        }};
        let change = event.map(|event| {
            let recipients = self.recipients((!current).then_some(self.target_id.as_str()));
            (event, recipients)
        });
        if let Some(sink) = self.sink.upgrade() { sink.push(&reply); }
        if let Some((event, recipients)) = change { publish(&self.origin, self.is_local, &event, recipients); }
    }

    fn unavailable_message(&self) -> &'static str {
        if self.is_local { "Local storage unavailable" } else { "Session storage unavailable" }
    }

    fn recipients(&self, exclude: Option<&str>) -> Vec<Arc<SessionSink>> {
        let (Some(registry), Some(sessions)) = (self.registry.upgrade(), self.sessions.upgrade()) else {
            return Vec::new();
        };
        recipients(&registry, &sessions, &self.origin, (!self.is_local).then_some(self.target_id.as_str()), exclude)
    }
}

fn recipients(
    registry: &Mutex<Registry>, sessions: &Mutex<Vec<(Session, Weak<SessionSink>)>>,
    area: &str, only: Option<&str>, exclude: Option<&str>,
) -> Vec<Arc<SessionSink>> {
    let registry = registry.lock().expect("target registry is not poisoned");
    let sessions = sessions.lock().expect("session registry is not poisoned");
    sessions.iter().filter_map(|(session, sink)| {
        let Session::Page(id) = session else { return None };
        if exclude == Some(id.as_str()) || only.is_some_and(|target| target != id) { return None; }
        let target = registry.get(id)?;
        if origin(&target.url).as_deref() != Some(area) { return None; }
        sink.upgrade().filter(|sink| sink.is_active() && sink.local_storage_enabled.load(Ordering::SeqCst))
    }).collect()
}

fn publish(origin: &str, is_local: bool, event: &LocalStorageEvent, sinks: Vec<Arc<SessionSink>>) {
    if sinks.is_empty() { return; }
    let message = event_message(origin, is_local, event);
    for sink in sinks { sink.push(&message); }
}

impl Drop for LocalStorageCommand {
    fn drop(&mut self) {
        if !self.answered && let Some(sink) = self.sink.upgrade() { sink.push(&error(self.id, -32000, self.unavailable_message(), None)); }
    }
}

fn reply(id: i32, result: &str) -> Vec<u8> { format!("{{\"id\":{id},\"result\":{result}}}").into_bytes() }
fn error(id: i32, code: i32, message: &str, data: Option<&str>) -> Vec<u8> {
    let mut out = format!("{{\"id\":{id},\"error\":{{\"code\":{code},\"message\":");
    crate::json::protocol_string(message, &mut out);
    if let Some(data) = data { out.push_str(",\"data\":"); crate::json::protocol_string(data, &mut out); }
    out.push_str("}}");
    out.into_bytes()
}
fn items_reply(id: i32, items: &[(Vec<u16>, Vec<u16>)]) -> Vec<u8> {
    let mut result = String::from("{\"entries\":[");
    for (index, (name, value)) in items.iter().enumerate() {
        if index > 0 { result.push(','); }
        result.push('['); protocol_utf16(name, &mut result); result.push(','); protocol_utf16(value, &mut result); result.push(']');
    }
    result.push_str("]}");
    reply(id, &result)
}
fn event_message(origin: &str, is_local: bool, event: &LocalStorageEvent) -> Vec<u8> {
    let method = match event {
        LocalStorageEvent::Added { .. } => "domStorageItemAdded",
        LocalStorageEvent::Updated { .. } => "domStorageItemUpdated",
        LocalStorageEvent::Removed { .. } => "domStorageItemRemoved",
        LocalStorageEvent::Cleared => "domStorageItemsCleared",
    };
    let mut out = format!("{{\"method\":\"DOMStorage.{method}\",\"params\":{{\"storageId\":{{\"securityOrigin\":");
    crate::json::protocol_string(origin, &mut out);
    out.push_str(",\"storageKey\":");
    crate::json::protocol_string(&format!("{origin}/"), &mut out);
    write!(out, ",\"isLocalStorage\":{is_local}}}").expect("writing to a string succeeds");
    match event {
        LocalStorageEvent::Added { name, value } => { out.push_str(",\"key\":"); protocol_utf16(name, &mut out); out.push_str(",\"newValue\":"); protocol_utf16(value, &mut out); }
        LocalStorageEvent::Updated { name, old_value, value } => { out.push_str(",\"key\":"); protocol_utf16(name, &mut out); out.push_str(",\"oldValue\":"); protocol_utf16(old_value, &mut out); out.push_str(",\"newValue\":"); protocol_utf16(value, &mut out); }
        LocalStorageEvent::Removed { name } => { out.push_str(",\"key\":"); protocol_utf16(name, &mut out); }
        LocalStorageEvent::Cleared => {}
    }
    out.push_str("}}");
    out.into_bytes()
}
fn nested_error(data: &str, params: Option<&[u8]>) -> String {
    let Some(params) = params else { return data.to_owned() };
    let mut tokenizer = crate::cbor::Tokenizer::new(params);
    tokenizer.enter_envelope();
    tokenizer.next();
    let mut offset = 0;
    while tokenizer.token() != crate::cbor::Token::Stop {
        let key = tokenizer.string8() == b"storageId";
        tokenizer.next();
        if key { offset = tokenizer.position(); }
        tokenizer.next();
    }
    let data = data.replacen("params.", "params.storageId.", 1);
    if let Some((message, position)) = data.rsplit_once(" at position ") && let Ok(position) = position.parse::<usize>() {
        return format!("{message} at position {}", position + offset);
    }
    data
}
fn field_string(value: &Option<FieldValue>) -> Option<&str> {
    match value { Some(FieldValue::String(value)) => Some(value.as_str()), _ => None }
}
fn frame_storage_key(url: &str) -> Option<String> {
    let url = url_parser::Url::parse(url).ok()?;
    match url.scheme() {
        "http" | "https" => Some(format!("{}/", url.origin().ascii_serialization())),
        "file" => Some("file:///".to_owned()),
        "chrome" => Some(format!("chrome://{}/", url.host_str()?)),
        _ => None,
    }
}
fn origin(url: &str) -> Option<String> {
    let url = url_parser::Url::parse(url).ok()?;
    matches!(url.scheme(), "http" | "https").then(|| url.origin().ascii_serialization())
}

impl Handler {
    pub(crate) fn publish_local_storage(&self, origin: &str, event: &LocalStorageEvent) {
        publish(origin, true, event, recipients(&self.registry, &self.sessions, origin, None, None));
    }

    pub(crate) fn handle_local_storage(&self, session: &Session, sink: &Arc<SessionSink>, message: &[u8]) -> Option<Answer> {
        let sender = self.local_storage.get()?;
        let Session::Page(target_id) = session else { return None };
        if !sink.is_active() { return None; }
        let cbor = crate::json_parser::to_cbor(message).ok()?;
        let command = Dispatchable::parse(&cbor).ok()?;
        if sink.session_id().is_none() && !command.session_id().is_empty() { return None; }
        let id = command.call_id()?;
        let method = command.method();
        let answer = |reply| Some(Answer { reply, enabled_network: false });
        if method == b"Storage.getStorageKeyForFrame" {
            let fields = [Field { name: "frameId", kind: FieldKind::String, optional: false }];
            let values = match deserialize_params(command.params(), &fields) {
                Ok(values) => values,
                Err(data) => return answer(error(id, -32602, "Invalid parameters", Some(&data))),
            };
            let requested = field_string(&values[0]).expect("the frame ID was validated");
            let registry = self.registry();
            let target = registry.get(target_id)?;
            if requested != target_id || target.closed().is_closed() || target.lifecycle.current_document().is_none() {
                return answer(error(id, -32602, "Frame tree node for given frame not found", None));
            }
            let Some(key) = frame_storage_key(&target.url) else {
                return answer(error(id, -32000, "Frame corresponds to an opaque origin and its storage key cannot be serialized", None));
            };
            let mut result = String::from("{\"storageKey\":");
            crate::json::protocol_string(&key, &mut result);
            result.push('}');
            return answer(reply(id, &result));
        }
        if !method.starts_with(b"DOMStorage.") { return None; }
        if matches!(method, b"DOMStorage.enable" | b"DOMStorage.disable") {
            sink.local_storage_enabled.store(method == b"DOMStorage.enable", Ordering::SeqCst);
            return answer(reply(id, "{}"));
        }
        let (need_name, need_value) = match method {
            b"DOMStorage.getDOMStorageItems" | b"DOMStorage.clear" => (false, false),
            b"DOMStorage.removeDOMStorageItem" => (true, false),
            b"DOMStorage.setDOMStorageItem" => (true, true),
            _ => return None,
        };
        let fields = [Field { name: "storageId", kind: FieldKind::Object, optional: false }, Field { name: "key", kind: FieldKind::Utf16, optional: !need_name }, Field { name: "value", kind: FieldKind::Utf16, optional: !need_value }];
        let values = match deserialize_params(command.params(), &fields) {
            Ok(values) => values,
            Err(data) => return answer(error(id, -32602, "Invalid parameters", Some(&data))),
        };
        let Some(FieldValue::Object(storage_id)) = &values[0] else { unreachable!() };
        let fields = [Field { name: "securityOrigin", kind: FieldKind::String, optional: true }, Field { name: "storageKey", kind: FieldKind::String, optional: true }, Field { name: "isLocalStorage", kind: FieldKind::Bool, optional: false }];
        let storage = match deserialize_params(Some(storage_id), &fields) {
            Ok(values) => values,
            Err(data) => return answer(error(id, -32602, "Invalid parameters", Some(&nested_error(&data, command.params())))),
        };
        let is_local = storage[2] == Some(FieldValue::Bool(true));
        let key = field_string(&storage[1]);
        let selected = if let Some(key) = key { key.strip_suffix('/') } else { field_string(&storage[0]) };
        let registry = self.registry();
        let target = registry.get(target_id)?;
        let actual_origin = origin(&target.url);
        if selected != actual_origin.as_deref() || actual_origin.is_none() { return answer(error(id, -32000, FRAME_MISSING, None)); }
        let Some(document_replaced) = target.lifecycle.current_document() else { return answer(error(id, -32000, FRAME_MISSING, None)); };
        let operation = match method {
            b"DOMStorage.getDOMStorageItems" => LocalStorageOperation::GetItems,
            b"DOMStorage.clear" => LocalStorageOperation::Clear,
            b"DOMStorage.removeDOMStorageItem" => LocalStorageOperation::Remove { name: match &values[1] { Some(FieldValue::Utf16(name)) => name.clone(), _ => unreachable!() } },
            _ => LocalStorageOperation::Set { name: match &values[1] { Some(FieldValue::Utf16(name)) => name.clone(), _ => unreachable!() }, value: match &values[2] { Some(FieldValue::Utf16(value)) => value.clone(), _ => unreachable!() } },
        };
        let request = LocalStorageCommand { origin: actual_origin.expect("a selected origin"), is_local, target_id: target_id.clone(), namespace: target.session_namespace().to_owned(), operation, id, sink: Arc::downgrade(sink), registry: Arc::downgrade(&self.registry), sessions: Arc::downgrade(&self.sessions), target_closed: target.closed(), document_replaced, answered: false };
        drop(registry);
        drop(sender.try_send(request));
        answer(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{SequenceIds, Target, TargetKind};

    fn setup() -> (Handler, LocalStorageRequests, Arc<SessionSink>, Arc<SessionSink>, Arc<SessionSink>) {
        let mut a = Target::new("a", TargetKind::Page, "", "http://a.test/");
        let mut b = Target::new("b", TargetKind::Page, "", "http://b.test/");
        a.lifecycle.replace("a", "loader-a", None);
        b.lifecycle.replace("b", "loader-b", None);
        let registry = Registry::new(Box::new(SequenceIds::new()), None, vec![a, b]);
        let handler = Handler::new(crate::launch::config(), registry, "127.0.0.1:0".parse().unwrap());
        let (send, recv) = smol::channel::bounded(32);
        handler.local_storage.set(send).ok().unwrap();
        let (first, _) = handler.open_session(Session::Page("a".into()));
        let (same, _) = handler.open_session(Session::Page("a".into()));
        let (other, _) = handler.open_session(Session::Page("b".into()));
        (handler, LocalStorageRequests::new(recv), first, same, other)
    }

    fn request(handler: &Handler, session: &str, sink: &Arc<SessionSink>, message: &str) -> Vec<u8> {
        handler.handle_local_storage(&Session::Page(session.into()), sink, message.as_bytes()).expect("recognized command").reply
    }

    #[test]
    fn local_storage_replies_then_notifies_same_origin_sessions_and_keeps_utf16() {
        let (handler, receiver, first, same, other) = setup();
        for (target, sink) in [("a", &first), ("a", &same), ("b", &other)] {
            assert_eq!(request(&handler, target, sink, r#"{"id":1,"method":"DOMStorage.enable"}"#), br#"{"id":1,"result":{}}"#);
        }
        let set = r#"{"id":2,"method":"DOMStorage.setDOMStorageItem","params":{"storageId":{"securityOrigin":"http://a.test","isLocalStorage":true},"key":"\ud800","value":"\udfff"}}"#;
        assert!(request(&handler, "a", &first, set).is_empty());
        let command = smol::block_on(receiver.recv()).unwrap();
        assert!(command.is_current());
        assert_eq!(command.storage_origin(), "http://a.test");
        assert_eq!(command.operation(), &LocalStorageOperation::Set { name: vec![0xd800], value: vec![0xdfff] });
        command.complete(Ok(LocalStorageOutcome::Mutation(Some(LocalStorageEvent::Added { name: vec![0xd800], value: vec![0xdfff] }))));
        let messages = first.take_pending();
        assert_eq!(messages[0], br#"{"id":2,"result":{}}"#);
        let event = String::from_utf8(messages[1].clone()).unwrap();
        assert!(event.contains(r#""key":"\ud800","newValue":"\udfff""#), "{event}");
        assert_eq!(same.take_pending(), vec![messages[1].clone()]);
        assert!(other.take_pending().is_empty());
        let wrong = r#"{"id":3,"method":"DOMStorage.getDOMStorageItems","params":{"storageId":{"securityOrigin":"http://b.test","isLocalStorage":true}}}"#;
        assert!(String::from_utf8(request(&handler, "a", &first, wrong)).unwrap().contains(FRAME_MISSING));
    }

    #[test]
    fn script_changes_reach_only_enabled_current_origin_subscribers() {
        let (handler, _requests, first, same, other) = setup();
        for (id, sink) in [("a", &first), ("b", &other)] {
            assert_eq!(request(&handler, id, sink, r#"{"id":1,"method":"DOMStorage.enable"}"#), br#"{"id":1,"result":{}}"#);
        }
        handler.publish_local_storage("http://a.test", &LocalStorageEvent::Cleared);
        assert_eq!(first.take_pending(), vec![event_message("http://a.test", true, &LocalStorageEvent::Cleared)]);
        assert!(same.take_pending().is_empty());
        assert!(other.take_pending().is_empty());
        handler.publish_local_storage("http://a.test:8080", &LocalStorageEvent::Cleared);
        assert!(first.take_pending().is_empty());
    }

    #[test]
    fn storage_replies_and_events_preserve_hydrogen_wire_spelling() {
        let key: Vec<_> = "ascii".encode_utf16().collect();
        let mut value: Vec<_> = "az\"\\/\n\u{7f}é😀".encode_utf16().collect();
        value.push(0xd800);
        let quoted = concat!(r#""az\"\\/\n"#, "\u{7f}", r#"\u00e9\ud83d\ude00\ud800""#);
        let items = items_reply(7, &[(key.clone(), value.clone())]);
        assert_eq!(items, format!(r#"{{"id":7,"result":{{"entries":[["ascii",{quoted}]]}}}}"#).as_bytes());
        let event = event_message("http://a.test", false, &LocalStorageEvent::Added { name: key, value });
        assert!(String::from_utf8(event).unwrap().ends_with(&format!(r#","key":"ascii","newValue":{quoted}}}}}"#)));
    }

    #[test]
    fn session_storage_events_stay_with_the_target() {
        let (handler, receiver, first, same, _) = setup();
        let other_id = {
            let mut registry = handler.registry();
            let target = registry.create("about:blank");
            let entry = registry.get_mut(&target.id).unwrap();
            entry.url = "http://a.test/".to_owned();
            entry.lifecycle.replace(&target.id, "loader-peer", None);
            target.id
        };
        let (peer, _) = handler.open_session(Session::Page(other_id.clone()));
        for (target, sink) in [("a", &first), ("a", &same), (other_id.as_str(), &peer)] {
            request(&handler, target, sink, r#"{"id":1,"method":"DOMStorage.enable"}"#);
        }
        let set = r#"{"id":2,"method":"DOMStorage.setDOMStorageItem","params":{"storageId":{"securityOrigin":"http://a.test","isLocalStorage":false},"key":"\ud800","value":"\udfff"}}"#;
        assert!(request(&handler, "a", &first, set).is_empty());
        let command = smol::block_on(receiver.recv()).unwrap();
        assert!(!command.is_local());
        command.complete(Ok(LocalStorageOutcome::Mutation(Some(LocalStorageEvent::Added { name: vec![0xd800], value: vec![0xdfff] }))));
        let messages = first.take_pending();
        assert_eq!(messages[0], br#"{"id":2,"result":{}}"#);
        assert!(String::from_utf8_lossy(&messages[1]).contains(r#""isLocalStorage":false"#));
        assert_eq!(same.take_pending(), vec![messages[1].clone()]);
        assert!(peer.take_pending().is_empty());
    }

    #[test]
    fn storage_key_for_frame_checks_target_document_and_origin() {
        let (handler, _receiver, first, _, _) = setup();
        let get = |id: &str| format!(r#"{{"id":7,"method":"Storage.getStorageKeyForFrame","params":{{"frameId":"{id}"}}}}"#);
        assert_eq!(request(&handler, "a", &first, &get("a")), br#"{"id":7,"result":{"storageKey":"http://a.test/"}}"#);
        for id in ["b", "missing", ""] {
            assert_eq!(request(&handler, "a", &first, &get(id)), br#"{"id":7,"error":{"code":-32602,"message":"Frame tree node for given frame not found"}}"#);
        }
        for (url, expected) in [("file:///etc/hosts", Some("file:///")), ("chrome://version/", Some("chrome://version/")), ("data:text/html,hello", None), ("about:blank", None)] {
            handler.registry().get_mut("a").unwrap().url = url.to_owned();
            let answer = String::from_utf8(request(&handler, "a", &first, &get("a"))).unwrap();
            if let Some(key) = expected { assert!(answer.contains(key), "{answer}"); }
            else { assert!(answer.contains("Frame corresponds to an opaque origin and its storage key cannot be serialized"), "{answer}"); }
        }
        handler.registry().get_mut("a").unwrap().lifecycle = crate::lifecycle::Lifecycle::new(None);
        assert_eq!(request(&handler, "a", &first, &get("a")), br#"{"id":7,"error":{"code":-32602,"message":"Frame tree node for given frame not found"}}"#);
        let missing = r#"{"id":8,"method":"Storage.getStorageKeyForFrame","params":{}}"#;
        let response = String::from_utf8(request(&handler, "a", &first, missing)).unwrap();
        assert!(response.contains("params.frameId - BINDINGS: mandatory field missing at position 8"), "{response}");
        let invalid = r#"{"id":9,"method":"Storage.getStorageKeyForFrame","params":{"frameId":1}}"#;
        let response = String::from_utf8(request(&handler, "a", &first, invalid)).unwrap();
        assert!(response.contains("params.frameId - BINDINGS: string value expected at position 16"), "{response}");
    }

    #[test]
    fn malformed_ids_and_saturated_queue_fail_without_losing_requests() {
        let (handler, receiver, first, _, _) = setup();
        let invalid = r#"{"id":5,"method":"DOMStorage.getDOMStorageItems","params":{"storageId":{"securityOrigin":"http://a.test"}}}"#;
        let response = String::from_utf8(request(&handler, "a", &first, invalid)).unwrap();
        assert!(response.contains(r#""code":-32602"#), "{response}");
        assert!(response.contains("params.storageId.isLocalStorage - BINDINGS: mandatory field missing at position 55"), "{response}");
        let get = r#"{"id":6,"method":"DOMStorage.getDOMStorageItems","params":{"storageId":{"securityOrigin":"http://a.test","isLocalStorage":true}}}"#;
        for _ in 0..33 { assert!(request(&handler, "a", &first, get).is_empty()); }
        let response = first.take_pending();
        assert_eq!(response.len(), 1);
        assert!(String::from_utf8_lossy(&response[0]).contains("Local storage unavailable"));
        for _ in 0..32 {
            smol::block_on(receiver.recv()).unwrap().complete(Ok(LocalStorageOutcome::Items(vec![])));
        }
        assert_eq!(first.take_pending().len(), 32);
    }

    #[test]
    fn committed_mutation_notifies_other_targets_after_source_document_replacement() {
        let (handler, receiver, first, same, _) = setup();
        let other_id = {
            let mut registry = handler.registry();
            let target = registry.create("about:blank");
            let entry = registry.get_mut(&target.id).unwrap();
            entry.url = "http://a.test/".to_owned();
            entry.lifecycle.replace(&target.id, "loader-peer", None);
            target.id
        };
        let (peer, _) = handler.open_session(Session::Page(other_id.clone()));
        for (target, sink) in [("a", &first), ("a", &same), (other_id.as_str(), &peer)] {
            request(&handler, target, sink, r#"{"id":1,"method":"DOMStorage.enable"}"#);
        }
        let set = r#"{"id":2,"method":"DOMStorage.setDOMStorageItem","params":{"storageId":{"securityOrigin":"http://a.test","isLocalStorage":true},"key":"x","value":"y"}}"#;
        assert!(request(&handler, "a", &first, set).is_empty());
        let pending = smol::block_on(receiver.recv()).unwrap();
        handler.registry().get_mut("a").unwrap().lifecycle.replace("a", "loader-new", None);
        assert!(!pending.is_current());
        pending.complete(Ok(LocalStorageOutcome::Mutation(Some(LocalStorageEvent::Added { name: vec![120], value: vec![121] }))));
        let response = String::from_utf8(first.take_pending().remove(0)).unwrap();
        assert!(response.contains(FRAME_MISSING), "{response}");
        assert!(same.take_pending().is_empty());
        let event = String::from_utf8(peer.take_pending().remove(0)).unwrap();
        assert!(event.contains("DOMStorage.domStorageItemAdded"), "{event}");
    }

    #[test]
    fn replaced_document_and_owner_shutdown_reject_requests() {
        let (handler, receiver, first, _, _) = setup();
        let get = r#"{"id":4,"method":"DOMStorage.getDOMStorageItems","params":{"storageId":{"storageKey":"http://a.test/","isLocalStorage":true}}}"#;
        assert!(request(&handler, "a", &first, get).is_empty());
        let pending = smol::block_on(receiver.recv()).unwrap();
        handler.registry().get_mut("a").unwrap().lifecycle.replace("a", "loader-new", None);
        assert!(!pending.is_current());
        pending.complete(Ok(LocalStorageOutcome::Items(vec![])));
        assert!(String::from_utf8(first.take_pending().remove(0)).unwrap().contains(FRAME_MISSING));
        drop(receiver);
        assert!(request(&handler, "a", &first, get).is_empty());
        assert!(String::from_utf8(first.take_pending().remove(0)).unwrap().contains("Local storage unavailable"));
    }
}
