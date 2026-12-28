use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::Weak;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use smol::channel::Receiver;
use smol::channel::Sender;

use crate::cdp::Answer;
use crate::cdp::Identity;
use crate::json::Json;
use crate::json::escape_html;
use crate::json::pretty;
use crate::registry::Registry;
use crate::registry::Target;
use crate::registry::TargetKind;
use crate::endpoint::{NavigationCommand, PageCommand, StopLoadingCommand};
use crate::endpoint::NavigationReply;
use crate::endpoint::NavigationSender;
use crate::request::Request;
use crate::response::Response;
use crate::url::host_is_safe;
use crate::url::target_url;

const PAGE_PREFIX: &[u8] = b"/devtools/page/";
const BROWSER_PREFIX: &str = "/devtools/browser";
const JSON_TYPE: &str = "application/json; charset=UTF-8";
const UNSAFE_HOST: &[u8] = b"Host header is specified and is not an IP address or localhost.";

/// Where `/json/protocol` gets Chromium's protocol description.
#[derive(Clone, Debug)]
pub enum ProtocolSource {
    Bytes(Vec<u8>),
    File(PathBuf),
}

#[derive(Clone, Debug)]
pub struct Config {
    pub identity: Identity,
    pub frontend_host: String,
    pub discovery_page: String,
    pub allowed_origins: Vec<String>,
    pub user_agent_policy: crate::cdp::UserAgentPolicy,
    pub protocol: ProtocolSource,
}

/// Which target a WebSocket session talks to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Session {
    Browser,
    Page(String),
}

pub enum Route {
    Now(Response),
    Later,
}

/// How many events one connection may fall behind before it is closed for not reading them.
const MAX_PENDING_EVENTS: usize = 1024;
const MAX_PENDING_BYTES: usize = 64 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct DocumentScripts {
    last: u32,
    entries: Vec<ScriptEntry>,
}

struct ScriptEntry {
    script: crate::endpoint::DocumentScript,
    bytes: usize,
    pending: bool,
}

impl DocumentScripts {
    fn fits<'a>(batches: impl Iterator<Item = &'a Arc<SessionSink>>, mut bytes: usize) -> bool {
        let mut count = 1;
        for peer in batches.filter(|peer| peer.is_active()) {
            let stored = peer.scripts.lock().expect("document scripts are not poisoned");
            count += stored.entries.len();
            bytes += stored.entries.iter().map(|entry| entry.bytes).sum::<usize>();
            if count > 128 || bytes > 1 << 20 { return false; }
        }
        bytes <= 1 << 20
    }

    pub(crate) fn active(&self) -> Vec<crate::endpoint::DocumentScript> {
        self.entries.iter().filter(|entry| !entry.pending).map(|entry| entry.script.clone()).collect()
    }

    pub(crate) fn finish(&mut self, identifier: u32, success: bool) {
        if let Some(index) = self.entries.iter().position(|entry| entry.pending && entry.script.identifier == identifier) {
            if success { self.entries[index].pending = false; } else { self.entries.remove(index); }
        }
    }
}

/// The events one open WebSocket connection has not written yet. Publishing appends here and wakes
/// the connection, which drains the queue in publication order.
pub(crate) struct SessionSink {
    pub(crate) network: Mutex<Option<crate::document_body::NetworkSession>>,
    pub(crate) fetch: Mutex<crate::fetch_interception::FetchSession>,
    page_enabled: AtomicBool,
    pub(crate) local_storage_enabled: AtomicBool,
    download_events: AtomicBool,
    cache_disabled: AtomicBool,
    extra_headers: Mutex<Vec<(Vec<u8>, Vec<u8>)>>,
    pub(crate) user_agent: Mutex<Option<Arc<crate::cdp::UserAgentOverride>>>,
    pub(crate) device_metrics: Mutex<Option<Vec<u8>>>,
    pub(crate) scripts: Mutex<DocumentScripts>,
    active: AtomicBool,
    closed: Sender<()>,
    closed_receiver: Receiver<()>,
    session_id: Option<String>,
    attachment_count: Option<Arc<AtomicUsize>>,
    attachment_target: Option<(String, Weak<Mutex<Registry>>)>,
    queue: Arc<SessionQueue>,
    pub(crate) attachments: Mutex<HashMap<String, Attachment>>,
}

#[derive(Clone)]
pub(crate) struct Attachment {
    pub(crate) target: String,
    pub(crate) sink: Arc<SessionSink>,
    pub(crate) flattened: bool,
    auto: bool,
}

struct AutoSubscription {
    scope: Session,
    root: Weak<SessionSink>,
    filter: crate::registry::DiscoveryFilter,
    flattened: bool,
}

impl AutoSubscription {
    fn matches(&self, target: &Target) -> bool {
        let related = match self.scope {
            Session::Browser => true,
            Session::Page(_) => match target.kind {
                TargetKind::Page | TargetKind::BrowserUi => false,
            },
        };
        related && self.filter.matches(target)
    }
}

struct SessionQueue {
    pending: Mutex<PendingEvents>,
    wake: Sender<()>,
}

struct PendingEvents {
    events: VecDeque<Vec<u8>>,
    bytes: usize,
    overflowed: bool,
}

impl SessionSink {
    pub(crate) fn apply_override(&self, change: crate::cdp::RendererOverride) {
        use crate::cdp::RendererOverride;

        let metrics = match change {
            RendererOverride::UserAgent(agent) => {
                *self.user_agent.lock().expect("user-agent override is not poisoned") = Some(agent);
                return;
            }
            RendererOverride::Metrics(message) => Some(message),
            RendererOverride::ClearMetrics => None,
        };
        *self.device_metrics.lock().expect("device metrics are not poisoned") = metrics;
    }

    pub(crate) fn push(&self, event: &[u8]) -> bool {
        self.queue.push_event(event, self.session_id.as_deref(), Some(&self.active))
    }

    pub(crate) fn detach(&self) -> bool {
        let (active, changed) = {
            let _pending = self.queue.pending.lock().expect("no code panics while holding a session queue");
            let active = self.active.swap(false, Ordering::SeqCst);
            let changed = active && self.attachment_count.as_ref().is_some_and(|count| count.fetch_sub(1, Ordering::SeqCst) == 1);
            (active, changed)
        };
        self.fetch.lock().expect("fetch session state is not poisoned").disable();
        self.closed.close();
        self.network.lock().expect("session network state is not poisoned").take();
        if changed && let Some((target, registry)) = &self.attachment_target && let Some(registry) = registry.upgrade() {
            registry.lock().expect("no code panics while holding the registry").publish_changed(target);
        }
        active
    }

    pub(crate) fn session_id(&self) -> Option<&str> { self.session_id.as_deref() }
    pub(crate) fn closed(&self) -> Receiver<()> { self.closed_receiver.clone() }

    pub(crate) fn page_enabled(&self) -> bool { self.page_enabled.load(Ordering::SeqCst) }

    pub(crate) fn is_active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }

    pub(crate) fn take_pending(&self) -> Vec<Vec<u8>> {
        let mut pending = self.queue.pending.lock().expect("no code panics while holding a session queue");
        pending.bytes = 0;
        pending.events.drain(..).collect()
    }

    pub(crate) fn has_overflowed(&self) -> bool {
        self.queue.pending.lock().expect("no code panics while holding a session queue").overflowed
    }

    pub(crate) fn enable_network(&self) {
        self.network.lock().expect("session network state is not poisoned").get_or_insert_with(|| crate::document_body::NetworkSession::new(None, None));
    }
}

impl Drop for SessionSink {
    fn drop(&mut self) { self.detach(); }
}

impl SessionQueue {
    fn push(&self, event: &[u8]) -> bool {
        self.push_event(event, None, None)
    }

    fn push_event(&self, event: &[u8], session: Option<&str>, active: Option<&AtomicBool>) -> bool {
        let size = session.map_or(event.len(), |id| crate::cdp::scoped_len(event, id));
        let mut pending = self.pending.lock().expect("no code panics while holding a session queue");
        if active.is_some_and(|active| !active.load(Ordering::SeqCst)) { return false; }
        let accepted = !pending.overflowed && pending.events.len() < MAX_PENDING_EVENTS
            && size <= MAX_PENDING_BYTES.saturating_sub(pending.bytes);
        if accepted {
            let event = session.map_or_else(|| event.to_vec(), |id| crate::cdp::scoped(event, id));
            pending.bytes += event.len();
            pending.events.push_back(event);
        } else {
            pending.overflowed = true;
        }
        drop(pending);
        let _ = self.wake.try_send(());
        accepted
    }

}

pub struct Handler {
    config: Config,
    pub(crate) registry: Arc<Mutex<Registry>>,
    address: SocketAddr,
    pub(crate) sessions: Arc<Mutex<Vec<(Session, Weak<SessionSink>)>>>,
    navigation: Option<NavigationSender>,
    pub(crate) fetch_id: std::sync::atomic::AtomicU64,
    download: Mutex<crate::endpoint::DownloadBehavior>,
    download_items: Mutex<crate::downloads::DownloadItems>,
    pub(crate) local_storage: std::sync::OnceLock<Sender<crate::local_storage::LocalStorageCommand>>,
    pub(crate) cache_clear: std::sync::OnceLock<Sender<crate::endpoint::CacheClear>>,
    pub(crate) cookie_queries: std::sync::OnceLock<Sender<crate::cookie_access::CookieQuery>>,
    auto: Mutex<Vec<AutoSubscription>>,
}

fn starts_with(haystack: &[u8], prefix: &[u8]) -> bool {
    haystack.starts_with(prefix)
}

fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn json_response(status: u16, value: Option<&Json>, message: &[u8]) -> Response {
    let mut body = value.map(|value| pretty(value).into_bytes()).unwrap_or_default();
    body.extend_from_slice(message);
    Response::new(status).header("Content-Security-Policy", "frame-ancestors 'none'").body(body, JSON_TYPE)
}

fn concat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

impl Handler {
    pub fn new(config: Config, registry: Registry, address: SocketAddr) -> Self {
        Self::with_navigation(config, registry, address, None)
    }

    pub(crate) fn with_navigation(config: Config, registry: Registry, address: SocketAddr, navigation: Option<NavigationSender>) -> Self {
        Self { config, registry: Arc::new(Mutex::new(registry)), address, sessions: Arc::new(Mutex::new(Vec::new())), download: Mutex::default(), download_items: Mutex::default(), local_storage: Default::default(), cache_clear: Default::default(), cookie_queries: Default::default(), navigation, fetch_id: std::sync::atomic::AtomicU64::new(1), auto: Mutex::new(Vec::new()) }
    }

    pub(crate) fn registry(&self) -> MutexGuard<'_, Registry> {
        self.registry.lock().expect("no code panics while holding the registry")
    }

    /// Registers one open WebSocket connection, returning the sink its session publishes to and the
    /// wake channel the connection waits on.
    pub(crate) fn open_session(&self, session: Session) -> (Arc<SessionSink>, Receiver<()>) {
        let (wake, waking) = smol::channel::bounded(1);
        let (closed, closed_receiver) = smol::channel::bounded(1);
        let sink = Arc::new(SessionSink {
            network: Mutex::new(None),
            fetch: Mutex::default(),
            page_enabled: AtomicBool::new(false), local_storage_enabled: AtomicBool::new(false), download_events: AtomicBool::new(false),
            cache_disabled: AtomicBool::new(false),
            extra_headers: Mutex::default(),
            user_agent: Mutex::default(),
            device_metrics: Mutex::default(),
            scripts: Mutex::default(),
            active: AtomicBool::new(true),
            closed, closed_receiver,
            session_id: None,
            attachment_count: None,
            attachment_target: None,
            queue: Arc::new(SessionQueue { pending: Mutex::new(PendingEvents { events: VecDeque::new(), bytes: 0, overflowed: false }), wake }),
            attachments: Mutex::new(HashMap::new()),
        });
        let mut sessions = self.sessions.lock().expect("no code panics while holding the session registry");
        sessions.retain(|(_, sink)| sink.strong_count() > 0);
        sessions.push((session, Arc::downgrade(&sink)));
        (sink, waking)
    }

    pub(crate) fn set_discovery(&self, sink: &Arc<SessionSink>, filter: Option<crate::registry::DiscoveryFilter>) {
        self.registry().set_discovery(sink, filter);
    }

    pub(crate) fn attach(&self, root: &Arc<SessionSink>, target: &str) -> Option<(String, Arc<SessionSink>, String)> {
        let mut registry = self.registry();
        let count = Arc::clone(&registry.get(target)?.attachments);
        let mut sessions = self.sessions.lock().expect("no code panics while holding the session registry");
        sessions.retain(|(_, sink)| sink.strong_count() > 0);
        let id = (0..1024).find_map(|_| {
            let id = registry.session_id();
            let exists = sessions.iter().any(|(_, sink)| sink.upgrade().is_some_and(|sink| sink.session_id.as_deref() == Some(&id)));
            (!exists).then_some(id)
        }).expect("the identifier source provides unique session ids");
        let changed = count.fetch_add(1, Ordering::SeqCst) == 0;
        let info = crate::cdp::target_info(registry.get(target)?, registry.context_id());
        let (closed, closed_receiver) = smol::channel::bounded(1);
        let sink = Arc::new(SessionSink {
            network: Mutex::new(None), fetch: Mutex::default(), page_enabled: AtomicBool::new(false), local_storage_enabled: AtomicBool::new(false), download_events: AtomicBool::new(false), cache_disabled: AtomicBool::new(false), extra_headers: Mutex::default(), user_agent: Mutex::default(), device_metrics: Mutex::default(), scripts: Mutex::default(), active: AtomicBool::new(true),
            session_id: Some(id.clone()), attachment_count: Some(count),
            closed, closed_receiver,
            attachment_target: Some((target.to_owned(), Arc::downgrade(&self.registry))), queue: Arc::clone(&root.queue),
            attachments: Mutex::new(HashMap::new()),
        });
        sessions.push((Session::Page(target.to_owned()), Arc::downgrade(&sink)));
        if changed { registry.publish_changed(target); }
        Some((id, sink, info))
    }

    pub(crate) fn store_attachment(&self, root: &Arc<SessionSink>, id: String, target: String, sink: Arc<SessionSink>, flattened: bool, auto: bool) {
        root.attachments.lock().expect("attachment registry is not poisoned").insert(id, Attachment { target, sink, flattened, auto });
    }

    fn auto_attach(&self, root: &Arc<SessionSink>, target: &str, flattened: bool) {
        if root.attachments.lock().expect("attachment registry is not poisoned").values().any(|attachment| attachment.auto && attachment.target == target && attachment.sink.is_active()) { return; }
        if let Some((id, sink, info)) = self.attach(root, target) {
            let mut event = String::from("{\"method\":\"Target.attachedToTarget\",\"params\":{\"sessionId\":");
            crate::json::protocol_string(&id, &mut event);
            event.push_str(",\"targetInfo\":");
            event.push_str(&info);
            event.push_str(",\"waitingForDebugger\":false}}");
            self.store_attachment(root, id, target.to_owned(), sink, flattened, true);
            root.push(event.as_bytes());
        }
    }

    fn set_auto_attach(&self, scope: &Session, root: &Arc<SessionSink>, request: crate::cdp::AutoAttachRequest) {
        let mut subscriptions = self.auto.lock().expect("auto attachment registry is not poisoned");
        subscriptions.retain(|subscription| subscription.root.strong_count() > 0 && !subscription.root.ptr_eq(&Arc::downgrade(root)));
        let removed = if request.enabled { Vec::new() } else {
            let mut attachments = root.attachments.lock().expect("attachment registry is not poisoned");
            let ids: Vec<_> = attachments.iter().filter(|(_, attachment)| attachment.auto).map(|(id, _)| id.clone()).collect();
            ids.into_iter().filter_map(|id| attachments.remove(&id).map(|attachment| (id, attachment))).collect::<Vec<_>>()
        };
        for (id, attachment) in removed {
            if !attachment.sink.detach() { continue; }
            let mut event = String::from("{\"method\":\"Target.detachedFromTarget\",\"params\":{\"sessionId\":");
            crate::json::protocol_string(&id, &mut event);
            event.push_str(",\"targetId\":");
            crate::json::protocol_string(&attachment.target, &mut event);
            event.push_str("}}");
            root.push(event.as_bytes());
        }
        if request.enabled {
            let subscription = AutoSubscription {
                scope: scope.clone(), root: Arc::downgrade(root), filter: request.filter, flattened: request.flattened,
            };
            let targets: Vec<_> = self.registry().targets().iter().filter(|target| subscription.matches(target)).map(|target| target.id.clone()).collect();
            for target in targets { self.auto_attach(root, &target, request.flattened); }
            subscriptions.push(subscription);
        }
    }

    fn auto_created(&self, target: &Target) {
        let mut subscriptions = self.auto.lock().expect("auto attachment registry is not poisoned");
        subscriptions.retain(|subscription| subscription.root.strong_count() > 0);
        for subscription in subscriptions.iter() {
            if subscription.matches(target) && let Some(root) = subscription.root.upgrade() {
                self.auto_attach(&root, &target.id, subscription.flattened);
            }
        }
    }

    fn invalidate_target(&self, target: &str, snapshot: Option<&Target>) {
        let mut sessions = self.sessions.lock().expect("no code panics while holding the session registry");
        sessions.retain(|(_, sink)| sink.strong_count() > 0);
        let affected: Vec<_> = sessions.iter().filter(|(session, _)| session == &Session::Page(target.to_owned()))
            .filter_map(|(_, sink)| sink.upgrade()).collect();
        drop(sessions);
        let mut was_attached = snapshot.is_some_and(Target::is_attached);
        for sink in affected {
            if !sink.detach() { continue; }
            if let Some(id) = &sink.session_id {
                let detached = crate::cdp::scoped(br#"{"method":"Inspector.detached","params":{"reason":"Render process gone."}}"#, id);
                sink.queue.push(&detached);
                if was_attached && let Some(target) = snapshot && !target.is_attached() {
                    self.registry().publish_detached(target);
                    was_attached = false;
                }
                let mut event = String::from("{\"method\":\"Target.detachedFromTarget\",\"params\":{\"sessionId\":");
                crate::json::protocol_string(id, &mut event);
                event.push_str(",\"targetId\":");
                crate::json::protocol_string(target, &mut event);
                event.push_str("}}");
                sink.queue.push(event.as_bytes());
            }
        }
    }

    /// Publishes one CDP event to every open connection for `session` that enabled the `Network`
    /// domain, in publication order, and returns how many connections queued it. A session that has
    /// not enabled `Network`, or has no open connection, drops the event as Chromium does.
    pub fn publish(&self, session: &Session, event: &str) -> usize {
        self.publish_subscribed(session, event, |sink| sink.network.lock().expect("session network state is not poisoned").is_some())
    }

    pub(crate) fn download_behavior(&self) -> crate::endpoint::DownloadBehavior {
        *self.download.lock().expect("the download policy is not poisoned")
    }

    pub(crate) fn restore_downloads(&self, guids: impl IntoIterator<Item = String>) {
        self.download_items.lock().expect("the download registry is not poisoned").restore(guids);
    }

    pub(crate) fn start_download(&self, guid: &str, cancellation: Arc<crate::endpoint::DownloadCancellation>) {
        self.download_items.lock().expect("the download registry is not poisoned").start(guid, cancellation);
    }

    pub(crate) fn end_download(&self, guid: &str) {
        self.download_items.lock().expect("the download registry is not poisoned").finish(guid);
    }

    pub(crate) fn cancel_downloads_for_shutdown(&self) {
        let active = self.download_items.lock().expect("the download registry is not poisoned").active();
        for cancellation in active { cancellation.cancel_for_shutdown(); }
    }

    pub(crate) fn publish_download(&self, event: &str) {
        let recipients: Vec<_> = self.sessions.lock().expect("the session registry is not poisoned").iter()
            .filter_map(|(_, sink)| sink.upgrade()).collect();
        for sink in recipients {
            if sink.download_events.load(Ordering::SeqCst) { sink.push(event.as_bytes()); }
        }
    }

    pub(crate) fn publish_page(&self, session: &Session, event: &str) -> usize {
        self.publish_subscribed(session, event, |sink| sink.page_enabled.load(Ordering::SeqCst))
    }

    fn publish_subscribed(&self, session: &Session, event: &str, enabled: impl Fn(&SessionSink) -> bool) -> usize {
        let recipients = self.subscribers(session);
        let mut delivered = 0;
        for sink in recipients {
            if enabled(&sink) && sink.push(event.as_bytes()) {
                delivered += 1;
            }
        }
        delivered
    }

    pub(crate) fn subscribers(&self, target: &Session) -> Vec<Arc<SessionSink>> {
        let mut sessions = self.sessions.lock().expect("no code panics while holding the session registry");
        sessions.retain(|(_, sink)| sink.strong_count() > 0);
        sessions.iter().filter(|(attached, _)| attached == target).filter_map(|(_, sink)| sink.upgrade()).collect()
    }

    pub fn is_safe_to_serve(&self, request: &Request) -> bool {
        host_is_safe(&lossy(request.header("host")))
    }

    fn descriptor(&self, target: &Target, host: &str) -> Json {
        let ws = format!("{host}/devtools/page/{}", target.id);
        Json::dict([
            ("description", Json::str(target.description.clone())),
            ("devtoolsFrontendUrl", Json::str(format!("https://{}/serve_rev/{}/inspector.html?ws={ws}", self.config.frontend_host, self.config.identity.revision))),
            ("id", Json::str(target.id.clone())),
            ("title", Json::str(escape_html(&target.title))),
            ("type", Json::str(target.kind.as_str())),
            ("url", Json::str(target.url.clone())),
            ("webSocketDebuggerUrl", Json::str(format!("ws://{ws}"))),
        ])
    }

    /// The part of net::HttpServer's delegate that runs on the IO thread: requests it can answer itself
    /// are answered at once, everything else is handed to the UI thread and answered later.
    pub fn route_http(&self, request: &Request) -> Route {
        if !self.is_safe_to_serve(request) {
            return Route::Now(Response::internal_error(UNSAFE_HOST));
        }
        let path = request.path();
        if starts_with(path, b"/json") || path.is_empty() || path == b"/" {
            return Route::Later;
        }
        Route::Now(Response::not_found())
    }

    pub fn serve_http(&self, request: &Request) -> Response {
        if starts_with(request.path(), b"/json") {
            return self.serve_json(request);
        }
        Response::new(200).header("X-Frame-Options", "DENY").body(self.config.discovery_page.clone().into_bytes(), "text/html; charset=UTF-8")
    }

    fn serve_json(&self, request: &Request) -> Response {
        let mut path = &request.path()[5..];
        let mut query: &[u8] = &[];
        if let Some(position) = path.iter().position(|byte| *byte == b'?') {
            query = &path[position + 1..];
            path = &path[..position];
        }
        if let Some(position) = path.iter().position(|byte| *byte == b'#') {
            path = &path[..position];
        }
        let (command, target_id): (&[u8], &[u8]) = if path.is_empty() {
            (b"list", b"")
        } else if path[0] != b'/' {
            let message = concat(&[b"Malformed query: ", request.path()]);
            return json_response(404, None, &message);
        } else {
            let view = &path[1..];
            match view.iter().position(|byte| *byte == b'/') {
                Some(position) => (&view[..position], &view[position + 1..]),
                None => (view, b""),
            }
        };
        let host = lossy(request.header("host"));
        match command {
            b"version" => self.version(&host),
            b"protocol" => self.protocol(),
            b"list" => {
                let registry = self.registry();
                let list = registry.by_activity().into_iter().map(|target| self.descriptor(target, &host)).collect();
                json_response(200, Some(&Json::List(list)), b"")
            }
            b"new" => self.new_target(request, query, &host),
            b"activate" | b"close" => self.activate_or_close(command == b"activate", target_id),
            _ => json_response(404, None, &concat(&[b"Unknown command: ", command])),
        }
    }

    pub(crate) fn browser_url(&self, host: impl std::fmt::Display) -> String {
        format!("ws://{host}{BROWSER_PREFIX}/{}", self.registry().browser_id())
    }

    fn version(&self, host: &str) -> Response {
        let identity = &self.config.identity;
        let value = Json::dict([
            ("Browser", Json::str(identity.product.clone())),
            ("File-Path-Style", Json::str("posix")),
            ("Protocol-Version", Json::str(identity.protocol_version.clone())),
            ("User-Agent", Json::str(identity.user_agent.clone())),
            ("V8-Version", Json::str(identity.js_version.clone())),
            ("WebKit-Version", Json::str(format!("537.36 ({})", identity.revision))),
            ("webSocketDebuggerUrl", Json::str(self.browser_url(host))),
        ]);
        json_response(200, Some(&value), b"")
    }

    fn protocol(&self) -> Response {
        let bytes = match &self.config.protocol {
            ProtocolSource::Bytes(bytes) => Ok(bytes.clone()),
            ProtocolSource::File(path) => std::fs::read(path).map_err(|error| format!("Could not read the protocol description {}: {error}", path.display())),
        };
        match bytes {
            Ok(bytes) => Response::new(200).body(bytes, JSON_TYPE),
            Err(message) => json_response(500, None, message.as_bytes()),
        }
    }

    fn new_target(&self, request: &Request, query: &[u8], host: &str) -> Response {
        if !request.method().eq_ignore_ascii_case(b"PUT") {
            let message = concat(&[b"Using unsafe HTTP verb ", request.method(), b" to invoke /json/new. This action supports only PUT verb."]);
            return json_response(405, None, &message);
        }
        let first = query.split(|byte| *byte == b'&').find(|component| !component.is_empty()).unwrap_or_default();
        let url = target_url(&lossy(first));
        let mut registry = self.registry();
        let target = registry.create(&url);
        if !self.admit_target(&mut registry, &target) {
            return json_response(503, None, b"Navigation consumer unavailable");
        }
        drop(registry);
        self.auto_created(&target);
        json_response(200, Some(&self.descriptor(&target, host)), b"")
    }

    pub(crate) fn admit_initial_pages(&self) -> bool {
        let mut registry = self.registry();
        let pages: Vec<_> = registry.targets().iter().filter(|target| target.kind == crate::registry::TargetKind::Page).cloned().collect();
        for target in pages {
            if !self.admit_target(&mut registry, &target) { return false; }
        }
        true
    }

    fn admit_target(&self, registry: &mut Registry, target: &Target) -> bool {
        if let Some(sender) = &self.navigation
            && sender.needs_navigation(&target.url)
        {
            let reply = if sender.native() {
                let (commands, input) = smol::channel::bounded(crate::endpoint::RENDERER_CAPACITY);
                let commands = Arc::new(commands);
                let Some(page) = registry.get_mut(&target.id) else { return false; };
                page.lifecycle.start(&commands);
                NavigationReply::Local { commands, input }
            } else { NavigationReply::Initial };
            let command = NavigationCommand { target_id: target.id.clone(), kind: crate::registry::NavigationKind::Initial(target.history.entries[target.history.current].id),
                reload_script: None,
                url: target.url.clone(), referrer: None, cache_policy: crate::endpoint::CachePolicy::Default, extra_headers: Default::default(),
                reply: Some(reply), target_closed: target.closed(), stop: target.lifecycle.stop.clone(),
                registry: Arc::downgrade(&self.registry), admission: None };
            if !sender.try_send(PageCommand::Navigate(command)) {
                registry.close(&target.id);
                return false;
            }
        }
        registry.publish_created(target);
        true
    }

    fn activate_or_close(&self, activate: bool, target_id: &[u8]) -> Response {
        let id = lossy(target_id);
        let mut registry = self.registry();
        let snapshot = registry.get(&id).cloned();
        let known = if activate { registry.activate(&id) } else { registry.close(&id) };
        if !known {
            return json_response(404, None, &concat(&[b"No such target id: ", target_id]));
        }
        drop(registry);
        if !activate { self.invalidate_target(&id, snapshot.as_ref()); self.registry().publish_destroyed(&id); }
        json_response(200, None, if activate { b"Target activated" } else { b"Target is closing" })
    }

    pub fn route_websocket(&self, request: &Request) -> Route {
        if self.is_safe_to_serve(request) {
            Route::Later
        } else {
            Route::Now(Response::internal_error(UNSAFE_HOST))
        }
    }

    fn same_origin(&self, origin: &str) -> bool {
        let Some(rest) = origin.strip_prefix("http://") else {
            return false;
        };
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default().to_ascii_lowercase();
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) => (host.to_owned(), port.parse::<u16>().ok()),
            None => (authority.clone(), Some(80)),
        };
        host == self.address.ip().to_string() && port == Some(self.address.port())
    }

    /// DevToolsHttpHandler::OnWebSocketRequest: pick the agent host the socket will talk to.
    pub fn open_websocket(&self, request: &Request) -> Result<Session, Response> {
        if request.has_header("origin") {
            let origin = lossy(request.header("origin"));
            let allowed = self.config.allowed_origins.iter().any(|allowed| allowed == "*" || allowed.eq_ignore_ascii_case(&origin));
            if !self.same_origin(&origin) && !allowed {
                let message = format!(
                    "Rejected an incoming WebSocket connection from the {origin} origin. Use the command line flag --remote-allow-origins={origin} to allow connections from this origin or --remote-allow-origins=* to allow all origins."
                );
                return Err(Response::new(403).body(message.into_bytes(), "text/html"));
            }
        }
        let path = request.path();
        let browser_path = format!("{BROWSER_PREFIX}/{}", self.registry().browser_id());
        if starts_with(path, browser_path.as_bytes()) {
            return Ok(Session::Browser);
        }
        if !starts_with(path, PAGE_PREFIX) {
            return Err(Response::not_found());
        }
        let id = &path[PAGE_PREFIX.len()..];
        match std::str::from_utf8(id).ok().filter(|id| self.registry().get(id).is_some()) {
            Some(id) => Ok(Session::Page(id.to_owned())),
            None => Err(Response::internal_error(&concat(&[b"No such target id: ", id]))),
        }
    }

    /// Answers one DevTools message for `session`; the connection applies an enabled `Network` domain.
    pub fn handle_message(&self, session: &Session, message: &[u8]) -> Answer {
        self.handle_scoped_message(session, message, false)
    }

    pub(crate) fn handle_scoped_message(&self, session: &Session, message: &[u8], attached: bool) -> Answer {
        let mut registry = self.registry();
        if let Session::Page(id) = session
            && registry.get(id).is_none()
        {
            return Answer { reply: Vec::new(), enabled_network: false };
        }
        let closed = crate::cdp::close_target(message);
        let closed_target = closed.as_ref().and_then(|id| registry.get(id)).cloned();
        let count = registry.targets().len();
        let current_target = match session { Session::Page(id) => Some(id.as_str()), Session::Browser => None };
        let mut answer = crate::cdp::handle_scoped_message(message, &mut registry, &self.config.identity, attached, current_target);
        let created = registry.targets().get(count).cloned();
        let created = created.filter(|target| {
            if self.admit_target(&mut registry, target) { true } else {
                let id = crate::cdp::create_target_call_id(message).expect("a created target has a command id");
                answer.reply = crate::cdp::navigation_error(id);
                false
            }
        });
        let removed = closed.filter(|id| registry.get(id).is_none());
        drop(registry);
        if let Some(target) = created { self.auto_created(&target); }
        if let Some(target) = removed { self.invalidate_target(&target, closed_target.as_ref()); self.registry().publish_destroyed(&target); }
        answer
    }

    pub(crate) fn cache_policy(&self, target: &str) -> crate::endpoint::CachePolicy {
        let mut sessions = self.sessions.lock().expect("no code panics while holding the session registry");
        sessions.retain(|(_, sink)| sink.strong_count() > 0);
        if sessions.iter().any(|(session, sink)| {
            matches!(session, Session::Page(id) if id == target)
                && sink.upgrade().is_some_and(|sink| sink.is_active() && sink.cache_disabled.load(Ordering::SeqCst))
        }) {
            crate::endpoint::CachePolicy::Bypass
        } else {
            crate::endpoint::CachePolicy::Default
        }
    }

    pub(crate) fn selected_agent(
        sessions: &[(Session, Weak<SessionSink>)], target: &str, proposal: Option<&crate::endpoint::RendererCommand>,
    ) -> Option<Arc<crate::cdp::UserAgentOverride>> {
        sessions.iter().rev().find_map(|(session, weak)| {
            if !matches!(session, Session::Page(id) if id == target) { return None; }
            let sink = weak.upgrade().filter(|sink| sink.is_active())?;
            if let Some(request) = proposal && weak.ptr_eq(&request.sink)
                && let Some(agent) = request.user_agent_override() {
                return Some(agent);
            }
            sink.user_agent.lock().expect("user-agent override is not poisoned").clone()
        })
    }

    pub(crate) fn extra_headers(&self, target: &str) -> crate::endpoint::NavigationHeaders {
        let mut sessions = self.sessions.lock().expect("no code panics while holding the session registry");
        sessions.retain(|(_, sink)| sink.strong_count() > 0);
        let mut headers: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        for (session, sink) in sessions.iter() {
            if !matches!(session, Session::Page(id) if id == target) { continue; }
            let Some(sink) = sink.upgrade().filter(|sink| sink.is_active()) else { continue; };
            for (name, value) in sink.extra_headers.lock().expect("extra headers are not poisoned").iter() {
                if let Some(entry) = headers.iter_mut().find(|(existing, _)| existing.eq_ignore_ascii_case(name)) {
                    *entry = (name.clone(), value.clone());
                } else {
                    headers.push((name.clone(), value.clone()));
                }
            }
        }
        let identity = Self::selected_agent(&sessions, target, None);
        if let Some(agent) = &identity {
            for (name, value) in [(b"User-Agent".as_slice(), Some(agent.agent.as_str())),
                                  (b"Accept-Language".as_slice(), agent.language.as_deref())] {
                if let Some(value) = value.filter(|value| !value.is_empty()) {
                    headers.retain(|(existing, _)| !existing.eq_ignore_ascii_case(name));
                    headers.push((name.to_vec(), value.as_bytes().to_vec()));
                }
            }
        }
        crate::endpoint::NavigationHeaders { fields: headers, identity }
    }

    pub(crate) fn handle_session_control(&self, session: &Session, sink: &Arc<SessionSink>, message: &[u8]) -> Option<Answer> {
        if sink.is_active() && let Some(result) = crate::cdp::auto_attach_request(message, session, sink.session_id()) {
            let reply = match result {
                Ok(request) => {
                    let id = request.id;
                    self.set_auto_attach(session, sink, request);
                    crate::cdp::discovery_reply(id)
                }
                Err(error) => error,
            };
            return Some(Answer { reply, enabled_network: false });
        }
        if self.navigation.is_some() && sink.is_active() && let Some(result) = crate::cdp::download_command(message, sink.session_id.is_some(), |id| id == self.registry().context_id()) {
            let reply = match result {
                Ok((id, crate::cdp::DownloadCommand::Set(policy, events))) => {
                    *self.download.lock().expect("the download policy is not poisoned") = policy;
                    sink.download_events.store(events, Ordering::SeqCst);
                    crate::cdp::discovery_reply(id)
                }
                Ok((id, crate::cdp::DownloadCommand::Cancel(guid))) => {
                    let item = self.download_items.lock().expect("the download registry is not poisoned").lookup(&guid);
                    match item {
                        Some(crate::downloads::DownloadItem::Active(cancellation)) => {
                            cancellation.cancel();
                            crate::cdp::discovery_reply(id)
                        }
                        Some(crate::downloads::DownloadItem::Finished) => crate::cdp::discovery_reply(id),
                        None => crate::cdp::unknown_download(id),
                    }
                }
                Err(reply) => reply,
            };
            return Some(Answer { reply, enabled_network: false });
        }
        let Session::Page(target) = session else { return None; };
        if !sink.is_active() || self.registry().get(target).is_none() { return None; }
        let renderer = self.registry().get(target)?.lifecycle.renderer();
        if let Some(result) = crate::cdp::renderer_override(message, sink.session_id.is_some(), self.config.user_agent_policy) {
            let reply = match result {
                Ok((id, change)) => Self::dispatch_renderer_override(sink, renderer, id, message, change),
                Err(reply) => reply,
            };
            return Some(Answer { reply, enabled_network: false });
        }
        if let Some(result) = crate::cdp::document_script(message, sink.session_id.is_some()) {
            let reply = match result {
                Ok((id, change)) => self.change_document_script(sink, target, id, change),
                Err(reply) => reply,
            };
            return Some(Answer { reply, enabled_network: false });
        }
        if let Some(sender) = renderer && let Some((id, method)) = crate::cdp::inspector_command(message) {
            let request = crate::endpoint::RendererRequest::Protocol { method, message: message.to_vec() };
            let command = crate::endpoint::RendererCommand { id, request, sink: Arc::downgrade(sink), pending_override: None };
            drop(sender.try_send(command));
            return Some(Answer { reply: Vec::new(), enabled_network: false });
        }
        if self.navigation.is_some() && self.registry().get(target).is_some_and(|target| target.kind == TargetKind::Page)
            && let Some(result) = crate::cdp::extra_headers_command(message, sink.session_id.is_some()) {
            let reply = match result {
                Ok((id, headers)) => {
                    *sink.extra_headers.lock().expect("extra headers are not poisoned") = headers;
                    crate::cdp::discovery_reply(id)
                }
                Err(reply) => reply,
            };
            return Some(Answer { reply, enabled_network: false });
        }
        if self.navigation.is_some() && let Some(command) = crate::cdp::fetch_command(message, sink.session_id.is_some()) {
            use crate::cdp::FetchCommand;
            let reply = match command {
                Ok((id, action)) => {
                    let mut fetch = sink.fetch.lock().expect("fetch session state is not poisoned");
                    match action {
                        FetchCommand::Enable(settings) => fetch.enable(settings),
                        FetchCommand::Disable => fetch.disable(),
                        FetchCommand::Resolve { request, decision } => {
                            if let Err(error) = fetch.resume(&request, decision) {
                                return Some(Answer { reply: crate::cdp::unresolved_interception(id, error), enabled_network: false });
                            }
                        }
                        FetchCommand::ContinueWithAuth { request, response } => {
                            if let Err(error) = fetch.respond_to_auth(&request, response) {
                                return Some(Answer { reply: crate::cdp::unresolved_interception(id, error), enabled_network: false });
                            }
                        }
                    }
                    crate::cdp::discovery_reply(id)
                }
                Err(reply) => reply,
            };
            return Some(Answer { reply, enabled_network: false });
        }
        use crate::cdp::SessionControl;
        let (id, action) = match crate::cdp::session_control(message, sink.session_id.is_some())? {
            Ok(action) => action,
            Err(reply) => return Some(Answer { reply, enabled_network: false }),
        };
        match action {
            SessionControl::CacheDisabled(disabled) => sink.cache_disabled.store(disabled, Ordering::SeqCst),
            SessionControl::ClearCache => {
                let sender = self.cache_clear.get()?;
                let request = crate::endpoint::CacheClear { id, sink: Arc::downgrade(sink) };
                drop(sender.try_send(request));
                return Some(Answer { reply: Vec::new(), enabled_network: false });
            }
            SessionControl::DisableNetwork => {
                sink.network.lock().expect("session network state is not poisoned").take();
                sink.cache_disabled.store(false, Ordering::SeqCst);
                sink.extra_headers.lock().expect("extra headers are not poisoned").clear();
            }
            SessionControl::EnableNetwork { resource, total } => {
                let mut network = sink.network.lock().expect("session network state is not poisoned");
                if let Some(network) = network.as_mut() { network.configure(resource, total); }
                else { *network = Some(crate::document_body::NetworkSession::new(resource, total)); }
            }
            SessionControl::LifecycleEnabled(enabled) => {
                if let Some(page) = self.registry().get_mut(target) { page.lifecycle.subscribe(target, sink, enabled); }
            }
            SessionControl::PageEnabled(enabled) => {
                let mut registry = self.registry();
                sink.page_enabled.store(enabled, Ordering::SeqCst);
                if !enabled && let Some(page) = registry.get_mut(target) {
                    page.lifecycle.subscribe(target, sink, false);
                }
            }
            SessionControl::ResponseBody(request) => {
                let result = sink.network.lock().expect("session network state is not poisoned").as_ref()
                    .ok_or(crate::document_body::UNKNOWN).and_then(|network| network.get(&request));
                return Some(Answer { reply: crate::cdp::body_reply(id, result), enabled_network: false });
            }
            SessionControl::StreamResource(request) => {
                let progress = sink.network.lock().expect("session network state is not poisoned").as_ref()
                    .ok_or(crate::document_body::STREAM_UNKNOWN).and_then(|network| network.stream_progress(&request));
                let progress = match progress {
                    Ok(crate::document_body::ReadStream::Live(progress)) => progress,
                    Ok(crate::document_body::ReadStream::FailedBeforeData) => {
                        return Some(Answer { reply: crate::cdp::stream_reply(id, Ok(String::new())), enabled_network: false });
                    }
                    Err(error) => return Some(Answer { reply: crate::cdp::stream_reply(id, Err(error)), enabled_network: false }),
                };
                let state = progress.lock().expect("document stream state is not poisoned");
                let mut network = sink.network.lock().expect("session network state is not poisoned");
                let result = network.as_mut().ok_or(crate::document_body::STREAM_UNKNOWN)
                    .and_then(|network| network.stream(&request, &progress, &state));
                sink.push(&crate::cdp::stream_reply(id, result));
                return Some(Answer { reply: Vec::new(), enabled_network: false });
            }
        }
        Some(Answer { reply: crate::cdp::discovery_reply(id), enabled_network: false })
    }

    pub(crate) fn handle_navigation(&self, session: &Session, sink: &Arc<SessionSink>, message: &[u8]) -> Option<Answer> {
        let (Some(sender), Session::Page(target_id)) = (&self.navigation, session) else { return None; };
        if let Some(command) = crate::cdp::history_command(message, sink.session_id.is_some()) {
            let reply = match command {
                Ok((id, command)) => self.handle_history(sender, target_id, sink, id, command)?,
                Err(reply) => reply,
            };
            return Some(Answer { reply, enabled_network: false });
        }
        let (target_closed, stop) = {
            let registry = self.registry();
            let target = registry.get(target_id)?;
            if target.kind != TargetKind::Page { return None; }
            (target.closed(), target.lifecycle.stop.clone())
        };
        if let Some(command) = crate::cdp::stop_loading_request(message, sink.session_id.is_some()) {
            let reply = match command {
                Ok(id) => {
                    let command = StopLoadingCommand { target_id: target_id.clone(), reply: Some((id, Arc::downgrade(sink))), admission: None };
                    if sender.native() {
                        let mut registry = self.registry();
                        let target = registry.get_mut(target_id)?;
                        if sender.try_send(PageCommand::StopLoading(command)) {
                            target.lifecycle.stop.cancel();
                        }
                    } else {
                        let _ = sender.try_send(PageCommand::StopLoading(command));
                    }
                    Vec::new()
                }
                Err(reply) => reply,
            };
            return Some(Answer { reply, enabled_network: false });
        }
        match crate::cdp::navigation_request(message, sink.session_id.is_some())? {
            Err(reply) => Some(Answer { reply, enabled_network: false }),
            Ok(crate::cdp::NavigateRequest { id, url, referrer }) => {
                let command = NavigationCommand { target_id: target_id.clone(), kind: crate::registry::NavigationKind::New,
                    reload_script: None, stop,
                    url, referrer, cache_policy: self.cache_policy(target_id), extra_headers: self.extra_headers(target_id), reply: Some(NavigationReply::Command { id, sink: Arc::downgrade(sink) }), target_closed,
                    registry: Arc::downgrade(&self.registry), admission: None };
                let _ = sender.try_send(PageCommand::Navigate(command));
                Some(Answer { reply: Vec::new(), enabled_network: false })
            }
        }
    }

    fn handle_history(&self, sender: &NavigationSender, target_id: &str, sink: &Arc<SessionSink>,
        id: i32, command: crate::cdp::HistoryCommand) -> Option<Vec<u8>> {
        use crate::{cdp::HistoryCommand, endpoint::CachePolicy, registry::NavigationKind};
        let peers;
        let registry = self.registry();
        let target = registry.get(target_id).filter(|target| target.kind == TargetKind::Page)?;
        let current = &target.history.entries[target.history.current];
        let (kind, entry, bypass, reload_script) = match command {
            HistoryCommand::Read => return Some(crate::cdp::history_reply(id, &target.history)),
            HistoryCommand::Traverse(entry) => {
                let Some(entry) = target.history.entries.iter().find(|item| item.id == entry) else {
                    return Some(crate::cdp::history_invalid(id, "No entry with passed id"));
                };
                if entry.id == current.id { return Some(crate::cdp::discovery_reply(id)); }
                (NavigationKind::Traverse(entry.id), entry, false, None)
            }
            HistoryCommand::Reload { bypass, loader, script } => {
                if loader.as_deref().is_some_and(|loader| target.lifecycle.loader() != Some(loader)) {
                    return Some(crate::cdp::history_invalid(id, "Reload was discarded because the page already navigated"));
                }
                if let Some(source) = script.as_ref().filter(|script| !script.is_empty()) {
                    let fits = if sender.native() {
                        peers = self.subscribers(&Session::Page(target_id.to_owned()));
                        DocumentScripts::fits(peers.iter(), source.encode_utf16().count() * 2)
                    } else {
                        source.len() <= 1 << 20
                    };
                    if !fits {
                        return Some(crate::cdp::history_invalid(id, "Reload script exceeds the document script limit"));
                    }
                }
                (NavigationKind::Reload(current.id), current, bypass, script.filter(|script| !script.is_empty()))
            }
        };
        let url = entry.url.clone();
        let target_closed = target.closed();
        let stop = target.lifecycle.stop.clone();
        drop(registry);
        let cache_policy = match self.cache_policy(target_id) {
            _ if bypass => CachePolicy::Bypass,
            CachePolicy::Default if matches!(kind, NavigationKind::Reload(_)) => CachePolicy::Validate,
            policy => policy,
        };
        let command = NavigationCommand { target_id: target_id.to_owned(), kind, reload_script, url, referrer: None, cache_policy,
            extra_headers: self.extra_headers(target_id), reply: Some(NavigationReply::PageControl { id, sink: Arc::downgrade(sink) }),
            target_closed, stop, registry: Arc::downgrade(&self.registry), admission: None };
        let _ = sender.try_send(PageCommand::Navigate(command));
        Some(Vec::new())
    }

    fn dispatch_renderer_override(sink: &Arc<SessionSink>, renderer: Option<Sender<crate::endpoint::RendererCommand>>,
        id: i32, message: &[u8], change: crate::cdp::RendererOverride) -> Vec<u8> {
        if let Some(sender) = renderer {
            let request = crate::endpoint::RendererRequest::Protocol { method: change.method().to_owned(), message: message.to_vec() };
            let command = crate::endpoint::RendererCommand {
                id, request, sink: Arc::downgrade(sink), pending_override: Some(change),
            };
            drop(sender.try_send(command));
            Vec::new()
        } else {
            sink.apply_override(change);
            crate::cdp::discovery_reply(id)
        }
    }

    fn change_document_script(&self, sink: &Arc<SessionSink>, frame: &str,
        id: i32, change: crate::cdp::ScriptCommand) -> Vec<u8> {
        use crate::cdp::{ScriptCommand, discovery_reply, document_script_reply, history_invalid};

        let (mut script, immediate) = match change {
            ScriptCommand::Add(script, immediate) => (script, immediate),
            ScriptCommand::Remove(identifier) => {
                let mut stored = sink.scripts.lock().expect("document scripts are not poisoned");
                let Some(index) = stored.entries.iter().position(|entry| {
                    !entry.pending && entry.script.identifier.to_string() == identifier
                }) else { return history_invalid(id, "Script not found"); };
                stored.entries.remove(index);
                return discovery_reply(id);
            }
        };
        let native = self.navigation.as_ref().is_some_and(|host| host.native());
        if native && (!script.world.is_empty() || script.command_line) {
            return history_invalid(id, "Only the main world without command-line bindings is supported");
        }
        let bytes = if native { script.source.encode_utf16().count() * 2 } else { script.source.len() + script.world.len() };
        let peers;
        let registry = self.registry();
        let Some(target) = registry.get(frame) else { return history_invalid(id, "Target closed"); };
        let renderer = target.lifecycle.renderer().filter(|_| immediate);
        let fits = if native {
            peers = self.subscribers(&Session::Page(frame.to_owned()));
            DocumentScripts::fits(peers.iter(), bytes)
        } else {
            DocumentScripts::fits(std::iter::once(sink), bytes)
        };
        if !fits { return history_invalid(id, "Document script limit exceeded"); }
        let mut stored = sink.scripts.lock().expect("document scripts are not poisoned");
        let Some(identifier) = stored.last.checked_add(1) else {
            return history_invalid(id, "Script identifier limit exceeded");
        };
        script.identifier = identifier;
        stored.last = identifier;
        let pending = renderer.is_some();
        stored.entries.push(ScriptEntry { script: script.clone(), bytes, pending });
        drop(stored);
        drop(registry);
        if let Some(renderer) = renderer {
            let request = crate::endpoint::RendererRequest::AddScript(script);
            let command = crate::endpoint::RendererCommand { id, request, sink: Arc::downgrade(sink), pending_override: None };
            drop(renderer.try_send(command));
            Vec::new()
        } else {
            document_script_reply(id, identifier)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::SequenceIds;
    use crate::registry::TargetKind;

    fn handler() -> Handler {
        let config = Config {
            identity: Identity { protocol_version: "1.3".into(), product: "Chrome/1".into(), revision: "@r".into(), user_agent: "UA".into(), js_version: "1".into() },
            frontend_host: "frontend.example".into(),
            discovery_page: String::new(),
            allowed_origins: Vec::new(),
            user_agent_policy: crate::cdp::UserAgentPolicy::Configurable,
            protocol: ProtocolSource::Bytes(b"{\"version\":{}}".to_vec()),
        };
        let registry = Registry::new(Box::new(SequenceIds::new()), Some("uuid".into()), vec![Target::new("T1", TargetKind::Page, "a<b", "about:blank")]);
        Handler::new(config, registry, "127.0.0.1:9221".parse().expect("an address"))
    }

    fn body(response: &Response) -> String {
        let bytes = response.serialize();
        let split = bytes.windows(4).position(|window| window == b"\r\n\r\n").expect("a header block") + 4;
        String::from_utf8(bytes[split..].to_vec()).expect("text")
    }

    #[test]
    fn a_connection_that_stops_reading_its_events_stops_being_queued_for() {
        let handler = handler();
        let page = Session::Page("T1".into());
        let (sink, _wake) = handler.open_session(page.clone());
        sink.enable_network();
        for _ in 0..MAX_PENDING_EVENTS {
            assert_eq!(handler.publish(&page, "{}"), 1);
        }
        assert_eq!(handler.publish(&page, "{}"), 0, "a full queue accepts no more events");
        assert!(sink.has_overflowed());
    }

    #[test]
    fn pending_events_have_a_byte_budget_and_release_it_when_drained() {
        let handler = handler();
        let (sink, _wake) = handler.open_session(Session::Page("T1".into()));
        let legal = vec![b'x'; 32 * 1024 * 1024];
        assert!(sink.push(&legal));
        assert_eq!(sink.take_pending(), vec![legal.clone()]);
        assert!(sink.push(&legal));
        assert!(sink.push(&legal));
        assert!(!sink.push(&legal));
        assert!(sink.has_overflowed());
    }

    #[test]
    fn json_endpoints_use_the_request_host_and_chromiums_layout() {
        let handler = handler();
        let version = handler.serve_http(&Request::new("GET", "/json/version").with_header("host", "relay:1"));
        assert!(body(&version).contains("\"webSocketDebuggerUrl\": \"ws://relay:1/devtools/browser/uuid\""));
        let list = body(&handler.serve_http(&Request::new("GET", "/json").with_header("host", "")));
        assert!(list.starts_with("[ {\n   \"description\": \"\","));
        assert!(list.contains("\"title\": \"a&lt;b\""));
        assert!(list.contains("ws=/devtools/page/T1"));
    }

    #[test]
    fn json_commands_answer_with_chromiums_messages() {
        let handler = handler();
        let ask = |method: &str, path: &str| body(&handler.serve_http(&Request::new(method, path)));
        assert_eq!(ask("GET", "/json/new"), "Using unsafe HTTP verb GET to invoke /json/new. This action supports only PUT verb.");
        assert_eq!(ask("GET", "/json/activate/nope"), "No such target id: nope");
        assert_eq!(ask("GET", "/json/activate/T1"), "Target activated");
        assert_eq!(ask("GET", "/json/close/T1"), "Target is closing");
        assert_eq!(ask("GET", "/json/close/T1"), "No such target id: T1");
        assert_eq!(ask("GET", "/json/x"), "Unknown command: x");
        assert_eq!(ask("GET", "/jsonx"), "Malformed query: /jsonx");
    }

    #[test]
    fn hundred_consecutive_protocol_requests_all_answer_and_the_endpoint_keeps_serving() {
        let handler = handler();
        for _ in 0..100 {
            let response = handler.serve_http(&Request::new("GET", "/json/protocol"));
            assert_eq!(response.status(), 200);
            assert_eq!(body(&response), "{\"version\":{}}");
        }
        assert_eq!(handler.serve_http(&Request::new("GET", "/json/version")).status(), 200);
    }
}
