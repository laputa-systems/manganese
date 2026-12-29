//! Flattened page-to-worker sessions. A worker is discoverable, but never a window or a navigation target.
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Weak};
use std::task::{Context, Poll};

use smol::channel::{self, Receiver, Sender};
use smol::stream::Stream;

use crate::cdp::{self, SessionControl};
use crate::dispatchable::Dispatchable;
use crate::endpoint::{RendererCommand, RendererRequest};
use crate::json_parser::to_cbor;
use crate::registry::UniqueContextId;

use super::{Handler, Session, SessionSink};

fn quoted(text: &str) -> String {
    let mut output = String::new();
    crate::json::protocol_string(text, &mut output);
    output
}

struct Client {
    parent_id: Option<String>,
    sink: Arc<SessionSink>,
    hold: Option<Sender<()>>,
    runtime: bool,
}

impl Client {
    fn active(&self) -> bool { self.sink.is_active() }

    fn belongs_to(&self, connection: &SessionSink, id: &str) -> bool {
        self.active() && self.sink.session_id() == Some(id) && Arc::ptr_eq(&self.sink.queue, &connection.queue)
    }

    fn parent(&self, message: &str) {
        if self.sink.parent_closed.as_ref().is_some_and(|parent| !parent.is_closed()) {
            self.sink.queue.push_event(message.as_bytes(), self.parent_id.as_deref(), None);
        }
    }

    fn detach(self, target: &str) {
        if !self.sink.detach() { return; }
        let session = quoted(self.sink.session_id().expect("worker attachment has an id"));
        self.parent(&format!(r#"{{"method":"Target.detachedFromTarget","params":{{"sessionId":{session},"targetId":{}}}}}"#, quoted(target)));
    }
}

#[derive(Debug)]
pub enum Worker {
    Dedicated { frame: String, name: String },
    Service { frame: String },
    Extension { stop: Sender<()> },
}

impl Worker {
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Self::Dedicated { .. } => "worker",
            Self::Service { .. } | Self::Extension { .. } => "service_worker",
        }
    }

    fn frame(&self) -> Option<&str> {
        match self {
            Self::Dedicated { frame, .. } | Self::Service { frame } => Some(frame),
            Self::Extension { .. } => None,
        }
    }
}

pub(crate) struct Target {
    pub(crate) id: String,
    url: String,
    pub(crate) worker: Worker,
    unique: UniqueContextId,
    clients: Vec<Client>,
    commands: Sender<RendererCommand>,
    ready: bool,
}

impl Target {
    fn name(&self) -> &str {
        match &self.worker {
            Worker::Dedicated { name, .. } => name,
            Worker::Service { .. } | Worker::Extension { .. } => &self.url,
        }
    }

    pub(crate) fn info(&self, context: &str) -> String {
        let (title, owner) = match &self.worker {
            Worker::Dedicated { name, frame } => {
                let parent = quoted(frame);
                (quoted(name), format!(r#","parentId":{parent},"parentFrameId":{parent}"#))
            }
            Worker::Service { .. } | Worker::Extension { .. } => (quoted(&format!("Service Worker {}", self.url)), String::new()),
        };
        format!(r#"{{"targetId":{},"type":{},"title":{title},"url":{},"attached":{}{owner},"canAccessOpener":false,"browserContextId":{}}}"#,
            quoted(&self.id), quoted(self.worker.kind()), quoted(&self.url), self.clients.iter().any(Client::active), quoted(context))
    }

    pub(crate) fn event(&self, method: &str, context: &str) -> String {
        format!(r#"{{"method":"{method}","params":{{"targetInfo":{}}}}}"#, self.info(context))
    }

    fn context(&self) -> String {
        format!(r#"{{"method":"Runtime.executionContextCreated","params":{{"context":{{"id":1,"origin":{},"name":{},"uniqueId":"{}"}}}}}}"#,
            quoted(&self.url), quoted(self.name()), self.unique)
    }

    fn attach(&mut self, host: &Handler, root: &SessionSink, context: &str, id: String, pause: bool) -> Option<Hold> {
        self.clients.retain(Client::active);
        let (hold, resume) = if pause {
            let (sender, receiver) = channel::bounded(1);
            (Some(sender), Some((receiver, root.closed())))
        } else {
            (None, None)
        };
        let sink = host.child_session(root, id.clone(), None);
        {
            let mut sessions = host.sessions.lock().expect("session registry is not poisoned");
            sessions.retain(|(_, sink)| sink.strong_count() > 0);
            sessions.push((Session::Page(self.id.clone()), Arc::downgrade(&sink)));
        }
        self.clients.push(Client {
            parent_id: root.session_id().map(str::to_owned), sink, hold, runtime: false,
        });
        let event = format!(r#"{{"method":"Target.attachedToTarget","params":{{"sessionId":{},"targetInfo":{},"waitingForDebugger":{pause}}}}}"#,
            quoted(&id), self.info(context));
        root.push(event.as_bytes());
        resume
    }

    fn detach(&mut self, root: &SessionSink, id: Option<&str>) -> bool {
        let Some(index) = self.clients.iter().position(|client| match id {
            Some(id) => client.belongs_to(root, id),
            None => client.parent_id.as_deref() == root.session_id() && Arc::ptr_eq(&client.sink.queue, &root.queue),
        }) else { return false; };
        self.clients.swap_remove(index).detach(&self.id);
        true
    }
}

type Hold = (Receiver<()>, Receiver<()>);

/// Observing the worker through this handle cannot keep its owner alive.
pub struct Registration {
    host: Weak<Handler>,
    id: String,
    unique: UniqueContextId,
    holds: Vec<Hold>,
    commands: Pin<Box<Receiver<RendererCommand>>>,
}

impl Registration {
    /// Destination for Network events generated by this worker.
    pub fn id(&self) -> &str { &self.id }

    /// Stable identifier for this process's sole execution context.
    pub fn unique(&self) -> UniqueContextId { self.unique }

    /// Resume when each initially paused attachment has continued or disconnected.
    pub async fn resume(&mut self) {
        for (resume, closed) in self.holds.drain(..) {
            let _ = smol::future::or(resume.recv(), closed.recv()).await;
        }
    }

    /// Publish the realm only after the process has acknowledged startup.
    pub fn ready(&self) {
        let Some(host) = self.host.upgrade() else { return; };
        let mut registry = host.registry();
        let Some(target) = registry.workers.iter_mut().find(|t| t.id == self.id) else { return; };
        target.ready = true;
        let context = target.context();
        for client in &target.clients {
            if client.active() && client.runtime { client.sink.push(context.as_bytes()); }
        }
    }

    /// Wait for an inspector command scoped to this worker.
    pub fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Option<RendererCommand>> {
        self.commands.as_mut().poll_next(cx)
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        let Some(host) = self.host.upgrade() else { return; };
        let mut registry = host.registry();
        if let Some(index) = registry.workers.iter().position(|target| target.id == self.id) {
            registry.retire_worker(index);
        }
    }
}

impl crate::registry::Registry {
    pub(crate) fn close_extension_worker(&mut self, id: &str) -> bool {
        let Some(index) = self.workers.iter().position(|t| t.id == id && matches!(t.worker, Worker::Extension { .. })) else {
            return false;
        };
        self.retire_worker(index);
        true
    }

    fn retire_worker(&mut self, index: usize) {
        let target = self.workers.swap_remove(index);
        if let Worker::Extension { stop } = target.worker { stop.close(); }
        for client in target.clients { client.detach(&target.id); }
        self.publish_destroyed(&target.id);
    }
}

impl Handler {
    pub(crate) fn register_worker(self: &Arc<Self>, url: String, worker: Worker) -> io::Result<Registration> {
        let subscriptions = self.auto.lock().expect("auto attachment registry is not poisoned");
        let parents: Vec<_> = subscriptions.iter().filter_map(|subscription| {
            if !subscription.flattened || !subscription.filter.allows(worker.kind())
                || !matches!(&subscription.scope, Session::Page(owner) if worker.frame() == Some(owner))
            {
                return None;
            }
            Some((subscription.root.upgrade()?, subscription.wait))
        }).collect();
        let mut registry = self.registry();
        if let Some(frame) = worker.frame() {
            if registry.get(frame).is_none() || registry.workers.iter().any(|target| target.worker.frame() == Some(frame)) {
                return Err(io::ErrorKind::NotFound.into());
            }
        } else if registry.workers.iter().any(|target| target.worker.frame().is_none() && target.url == url) {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let id = registry.session_id();
        let (commands, receiver) = channel::bounded(16);
        let mut target = Target { id: id.clone(), url, worker, unique: UniqueContextId::random(),
            clients: Vec::new(), commands, ready: false };
        registry.publish_worker_created(&target);
        let mut holds = Vec::new();
        for (parent, wait) in &parents {
            if !parent.is_active() { continue; }
            let session = registry.session_id();
            if let Some(hold) = target.attach(self, parent, registry.context_id(), session, *wait) { holds.push(hold); }
        }
        let unique = target.unique;
        if !target.clients.is_empty() { registry.publish_worker_changed(&target); }
        registry.workers.push(target);
        Ok(Registration { host: Arc::downgrade(self), id, unique, holds, commands: Box::pin(receiver) })
    }

    pub(super) fn update_worker_attachments(&self, scope: &Session, root: &SessionSink, request: &cdp::AutoAttachRequest) {
        let Session::Page(frame) = scope else { return; };
        let mut registry = self.registry();
        let Some(index) = registry.workers.iter().position(|target| target.worker.frame() == Some(frame)) else { return; };
        if !request.enabled || !request.flattened || !request.filter.allows(registry.workers[index].worker.kind()) {
            if !registry.workers[index].detach(root, None) { return; }
        } else {
            if registry.workers[index].clients.iter().any(|client| client.active()
                && client.parent_id.as_deref() == root.session_id() && Arc::ptr_eq(&client.sink.queue, &root.queue))
            {
                return;
            }
            let session = registry.session_id();
            let context = registry.context_id().to_owned();
            registry.workers[index].attach(self, root, &context, session, false);
        }
        registry.publish_worker_changed(&registry.workers[index]);
    }

    pub(crate) fn attach_extension_worker(&self, root: &SessionSink, target: &str) -> Option<String> {
        let mut registry = self.registry();
        let index = registry.workers.iter().position(|item| item.id == target && matches!(item.worker, Worker::Extension { .. }))?;
        let session = registry.session_id();
        let context = registry.context_id().to_owned();
        let worker = &mut registry.workers[index];
        worker.clients.retain(Client::active);
        if worker.clients.len() >= 16 { return None; }
        worker.attach(self, root, &context, session.clone(), false);
        registry.publish_worker_changed(&registry.workers[index]);
        Some(session)
    }

    pub(crate) fn detach_worker(&self, root: &SessionSink, id: &str) -> bool {
        let mut registry = self.registry();
        let Some(index) = registry.workers.iter_mut().position(|target| target.detach(root, Some(id))) else { return false; };
        registry.publish_worker_changed(&registry.workers[index]);
        true
    }

    pub(crate) fn worker_command(&self, root: &SessionSink, session: &str, message: &[u8]) -> Option<Vec<u8>> {
        let mut registry = self.registry();
        let (target, index) = registry.workers.iter_mut().find_map(|target| {
            let index = target.clients.iter().position(|client| client.belongs_to(root, session))?;
            Some((target, index))
        })?;
        let cbor = to_cbor(message).ok()?;
        let command = Dispatchable::parse(&cbor).ok()?;
        let id = command.call_id()?;
        let client = &mut target.clients[index];
        let method = std::str::from_utf8(command.method()).ok()?;
        let invalid = || cdp::attachment_error(id, "Invalid worker parameters");
        match method {
            "Runtime.enable" => {
                if !client.runtime {
                    client.runtime = true;
                    if target.ready {
                        let event = target.context();
                        target.clients[index].sink.push(event.as_bytes());
                    }
                }
            }
            "Runtime.disable" => client.runtime = false,
            "Runtime.runIfWaitingForDebugger" => { client.hold.take(); }
            "Target.setAutoAttach" => {
                let scope = Session::Page(target.id.clone());
                if let Err(error) = cdp::auto_attach_request(message, &scope, Some(session))? { return Some(error); }
            }
            method if method.starts_with("Fetch.") && matches!(target.worker, Worker::Service { .. } | Worker::Extension { .. }) => {
                if let Some(reply) = client.sink.fetch_control(message) { return Some(reply); }
                return Some(cdp::worker_unavailable(id, method));
            }
            _ if matches!(target.worker, Worker::Extension { .. }) && method != "Runtime.evaluate" => return Some(cdp::worker_unavailable(id, method)),
            "Network.enable" | "Network.disable" => {
                let mut network = client.sink.network.lock().expect("session network state is not poisoned");
                match cdp::session_control(message, true)? {
                    Ok((_, SessionControl::EnableNetwork { resource, total })) => {
                        if let Some(network) = network.as_mut() { network.configure(resource, total); }
                        else { *network = Some(crate::document_body::NetworkSession::new(resource, total)); }
                    }
                    Ok((_, SessionControl::DisableNetwork)) => { network.take(); }
                    Ok(_) => return Some(invalid()),
                    Err(error) => return Some(error),
                }
            }
            "Network.setUserAgentOverride" => match cdp::renderer_override(message, true, self.config.user_agent_policy)? {
                Ok((_, change @ cdp::RendererOverride::UserAgent(_))) => client.sink.apply_override(change),
                Ok(_) => return Some(invalid()),
                Err(error) => return Some(error),
            },
            "Runtime.evaluate" => {
                let request = RendererRequest::Protocol { method: method.into(), message: message.to_vec() };
                let command = RendererCommand { id, request, sink: Arc::downgrade(&client.sink), pending_override: None };
                if target.commands.try_send(command).is_err() {
                    return Some(cdp::attachment_error(id, "Worker inspector queue unavailable"));
                }
                return Some(Vec::new());
            }
            _ => return Some(cdp::worker_unavailable(id, method)),
        }
        Some(cdp::discovery_reply(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::DiscoveryFilter;
    use std::task::Waker;

    fn host() -> Arc<Handler> { Arc::new(super::super::tests::handler()) }

    fn subscribe(host: &Handler, parent: &Arc<SessionSink>, enabled: bool, wait: bool) {
        let request = cdp::AutoAttachRequest {
            id: 3, wait, enabled, flattened: true,
            filter: DiscoveryFilter(vec![(Some("worker".into()), false), (None, true)]),
        };
        host.set_auto_attach(&Session::Page("T1".into()), parent, request);
    }

    fn register(host: &Arc<Handler>) -> Registration {
        host.register_worker("http://127.0.0.1/task.js".into(), Worker::Dedicated { frame: "T1".into(), name: "leaf".into() }).unwrap()
    }

    fn pending(root: &SessionSink) -> String {
        let events = root.take_pending();
        assert_eq!(events.len(), 1);
        String::from_utf8(events.into_iter().next().unwrap()).unwrap()
    }

    #[test]
    fn a_service_registration_has_its_own_subscription_and_fetch_control() {
        let host = host();
        let (root, _wake) = host.open_session(Session::Browser);
        let (other, _other_wake) = host.open_session(Session::Browser);
        let (_, page, _) = host.attach(&root, "T1").unwrap();
        let (_, separate, _) = host.attach(&other, "T1").unwrap();
        subscribe(&host, &separate, true, false);
        let request = cdp::AutoAttachRequest {
            id: 1, wait: true, enabled: true, flattened: true,
            filter: DiscoveryFilter(vec![(Some("service_worker".into()), false), (None, true)]),
        };
        host.set_auto_attach(&Session::Page("T1".into()), &page, request);
        let registration = host.register_worker("http://127.0.0.1/sw.js".into(), Worker::Service { frame: "T1".into() }).unwrap();
        let event = pending(&root);
        assert!(event.contains(r#""type":"service_worker","title":"Service Worker http://127.0.0.1/sw.js""#));
        assert!(!event.contains("parentFrameId") && !event.contains("parentId"));
        assert!(event.contains(r#""waitingForDebugger":true"#));
        assert!(other.take_pending().is_empty());
        let session = host.registry().workers[0].clients[0].sink.session_id().unwrap().to_owned();
        let call = |sender: &SessionSink, method: &str| {
            let message = format!(r#"{{"sessionId":"{session}","id":23,"method":"{method}"}}"#);
            host.worker_command(sender, &session, message.as_bytes())
        };
        assert_eq!(call(&other, "Fetch.enable"), None);
        assert_eq!(call(&root, "Fetch.enable"), Some(cdp::discovery_reply(23)));
        assert_eq!(call(&root, "Fetch.disable"), Some(cdp::discovery_reply(23)));
        drop(registration);
        assert_eq!(call(&root, "Fetch.enable"), None);
        assert!(pending(&root).contains("Target.detachedFromTarget"));
        assert!(other.take_pending().is_empty());
    }

    #[test]
    fn an_installed_worker_has_bounded_fetch_sessions_and_no_owner_tab() {
        let host = host();
        let (root, _wake) = host.open_session(Session::Browser);
        let (other, _second) = host.open_session(Session::Browser);
        let url = "chrome-extension://orders/service-worker.js";
        let (stop, stopped) = channel::bounded(1);
        let worker = host.register_worker(url.into(), Worker::Extension { stop }).unwrap();
        worker.ready();
        let page = register(&host);
        assert!(host.attach_extension_worker(&root, page.id()).is_none());
        assert!(host.register_worker(url.into(), Worker::Extension { stop: channel::bounded(1).0 }).is_err());
        let id = host.attach_extension_worker(&root, worker.id()).unwrap();
        let event = pending(&root);
        assert!(event.contains(r#""type":"service_worker""#) && event.contains(url));
        assert!(!event.contains("parentFrameId") && !event.contains("parentId"));
        let call = |sender: &SessionSink, method: &str| {
            let message = format!(r#"{{"sessionId":"{id}","id":37,"method":"{method}"}}"#);
            host.worker_command(sender, &id, message.as_bytes())
        };
        assert_eq!(call(&other, "Fetch.enable"), None);
        assert_eq!(call(&root, "Fetch.enable"), Some(cdp::discovery_reply(37)));
        assert_eq!(call(&root, "Network.enable"), Some(cdp::worker_unavailable(37, "Network.enable")));
        for _ in 1..16 {
            host.attach_extension_worker(&other, worker.id()).unwrap();
        }
        assert!(host.attach_extension_worker(&root, worker.id()).is_none());
        assert!(!host.detach_worker(&other, &id));
        assert!(!host.registry().close_extension_worker(page.id()));
        assert!(!stopped.is_closed());
        assert!(host.registry().close_extension_worker(worker.id()));
        assert!(stopped.is_closed());
        assert!(!host.registry().close_extension_worker(worker.id()));
        assert!(pending(&root).contains("Target.detachedFromTarget"));
        assert!(call(&root, "Fetch.enable").is_none());
        let replacement = host.register_worker(url.into(), Worker::Extension { stop: channel::bounded(1).0 }).unwrap();
        assert_ne!(worker.id(), replacement.id());
        drop(worker);
        assert!(host.attach_extension_worker(&root, replacement.id()).is_some());
    }

    #[test]
    fn worker_sessions_apply_the_browser_user_agent_policy() {
        let mut handler = super::super::tests::handler();
        handler.config.user_agent_policy = cdp::UserAgentPolicy::NativeOnly;
        let host = Arc::new(handler);
        let (root, _wake) = host.open_session(Session::Browser);
        let (_, page, _) = host.attach(&root, "T1").unwrap();
        subscribe(&host, &page, true, false);
        let _worker = register(&host);
        let session = host.registry().workers[0].clients[0].sink.session_id().unwrap().to_owned();
        let request = format!(r#"{{"sessionId":"{session}","id":1,"method":"Network.setUserAgentOverride","params":{{"userAgent":"other"}}}}"#);
        let reply = host.worker_command(&root, &session, request.as_bytes()).unwrap();
        assert!(String::from_utf8(reply).unwrap().contains(r#""code":-32000"#));
        assert!(host.registry().workers[0].clients[0].sink.user_agent.lock().unwrap().is_none());
    }

    #[test]
    fn debugger_release_and_replies_belong_to_the_page_connection() {
        let host = host();
        let (root, _wake) = host.open_session(Session::Browser);
        let (other, _other_wake) = host.open_session(Session::Browser);
        let (page, attached, _) = host.attach(&root, "T1").unwrap();
        subscribe(&host, &attached, true, true);
        let mut worker = register(&host);
        let event = pending(&root);
        assert!(event.ends_with(&format!(r#","sessionId":"{page}"}}"#)));
        assert!(event.contains(r#""type":"worker","title":"leaf""#));
        assert!(event.contains(r#""waitingForDebugger":true"#));
        let session = host.registry().workers[0].clients[0].sink.session_id().unwrap().to_owned();
        let call = |root: &SessionSink, method: &str| {
            let message = format!(r#"{{"sessionId":"{session}","id":12,"method":"{method}"}}"#);
            host.worker_command(root, &session, message.as_bytes())
        };
        assert!(!host.detach_worker(&other, &session));
        assert!(call(&other, "Runtime.runIfWaitingForDebugger").is_none());
        let mut cx = Context::from_waker(Waker::noop());
        {
            let mut resume = std::pin::pin!(worker.resume());
            assert!(resume.as_mut().poll(&mut cx).is_pending());
            assert_eq!(call(&root, "Runtime.enable"), Some(cdp::discovery_reply(12)));
            assert!(root.take_pending().is_empty());
            assert_eq!(call(&root, "Runtime.runIfWaitingForDebugger"), Some(cdp::discovery_reply(12)));
            assert!(resume.poll(&mut cx).is_ready());
        }
        worker.ready();
        let created = pending(&root);
        assert!(created.contains("Runtime.executionContextCreated"));
        assert!(created.ends_with(&format!(r#","sessionId":"{session}"}}"#)));
        assert!(String::from_utf8(call(&root, "Page.navigate").unwrap()).unwrap().contains("-32601"));
        assert!(String::from_utf8(call(&root, "Fetch.enable").unwrap()).unwrap().contains("-32601"));
        assert_eq!(call(&root, "Runtime.evaluate"), Some(Vec::new()));
        let Poll::Ready(Some(command)) = worker.poll(&mut cx) else { panic!("worker command was lost"); };
        command.respond(&cdp::discovery_reply(12));
        assert!(pending(&root).ends_with(&format!(r#","sessionId":"{session}"}}"#)));
        drop(worker);
        let detached = pending(&root);
        assert!(detached.ends_with(&format!(r#","sessionId":"{page}"}}"#)));
        assert!(detached.contains("Target.detachedFromTarget"));
        assert!(call(&root, "Runtime.enable").is_none());
        assert!(host.registry().workers.is_empty());
        assert!(other.take_pending().is_empty());
    }

    #[test]
    fn detaching_the_parent_invalidates_already_queued_worker_commands() {
        let host = host();
        let (root, _wake) = host.open_session(Session::Browser);
        let (_, page, _) = host.attach(&root, "T1").unwrap();
        subscribe(&host, &page, true, false);
        let mut worker = register(&host);
        assert!(pending(&root).contains("Target.attachedToTarget"));
        let session = host.registry().workers[0].clients[0].sink.session_id().unwrap().to_owned();
        let message = format!(r#"{{"id":3,"method":"Runtime.evaluate","sessionId":"{session}"}}"#);
        assert_eq!(host.worker_command(&root, &session, message.as_bytes()), Some(Vec::new()));
        page.detach();
        let mut cx = Context::from_waker(Waker::noop());
        let Poll::Ready(Some(command)) = worker.poll(&mut cx) else { panic!("worker command was lost"); };
        assert!(!command.client().is_active());
        command.respond(&cdp::discovery_reply(3));
        drop(worker);
        assert!(root.take_pending().is_empty());
    }

    #[test]
    fn paused_worker_resumes_only_after_the_last_client_leaves() {
        let host = host();
        let page = Session::Page("T1".into());
        let (first, _a) = host.open_session(page.clone());
        let (second, _b) = host.open_session(page);
        subscribe(&host, &first, true, true);
        subscribe(&host, &second, true, true);
        let mut worker = register(&host);
        let mut cx = Context::from_waker(Waker::noop());
        let mut resume = std::pin::pin!(worker.resume());
        assert!(resume.as_mut().poll(&mut cx).is_pending());
        subscribe(&host, &first, false, false);
        assert!(resume.as_mut().poll(&mut cx).is_pending());
        drop(second);
        assert!(resume.poll(&mut cx).is_ready());
    }

    #[test]
    fn discovery_follows_the_worker_across_attachment_and_destruction() {
        let host = host();
        let (browser, _b) = host.open_session(Session::Browser);
        let (page, _p) = host.open_session(Session::Page("T1".into()));
        let (excluded, _e) = host.open_session(Session::Browser);
        let only_workers = DiscoveryFilter(vec![(Some("worker".into()), false), (None, true)]);
        let without_workers = DiscoveryFilter(vec![(Some("worker".into()), true), (None, false)]);
        host.registry().set_discovery(&excluded, Some(without_workers));
        excluded.take_pending();
        let worker = register(&host);
        host.registry().set_discovery(&browser, Some(only_workers.clone()));
        let created = pending(&browser);
        assert!(created.contains("Target.targetCreated") && created.contains(r#""attached":false"#));
        host.registry().set_discovery(&browser, Some(only_workers));
        assert!(browser.take_pending().is_empty());
        subscribe(&host, &page, true, false);
        let changed = pending(&browser);
        assert!(changed.contains("Target.targetInfoChanged") && changed.contains(r#""attached":true"#));
        subscribe(&host, &page, false, false);
        assert!(pending(&browser).contains(r#""attached":false"#));
        drop(worker);
        assert!(pending(&browser).contains("Target.targetDestroyed"));
        assert!(excluded.take_pending().is_empty());
    }

    #[test]
    fn late_subscription_reports_the_existing_worker_once_without_pausing_it() {
        let host = host();
        let (page, _wake) = host.open_session(Session::Page("T1".into()));
        let worker = register(&host);
        worker.ready();
        assert!(page.take_pending().is_empty());
        subscribe(&host, &page, true, true);
        assert!(pending(&page).contains(r#""waitingForDebugger":false"#));
        subscribe(&host, &page, true, true);
        assert!(page.take_pending().is_empty());
        subscribe(&host, &page, false, false);
        assert!(pending(&page).contains("Target.detachedFromTarget"));
        drop(worker);
        assert!(page.take_pending().is_empty());
    }
}
