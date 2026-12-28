use crate::document_body::StreamKind;
use std::io;
use std::net::SocketAddr;
use std::net::TcpListener as StdTcpListener;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::Weak;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::JoinHandle;
use base64::Engine as _;

use smol::{LocalExecutor, Task};
use smol::channel::Sender;
use smol::channel::Receiver;
use rustix::net::{self, AddressFamily, SocketType, ipproto};
use smol::Async;

use crate::cdp::UserAgentOverride;
pub use crate::downloads::DownloadCancellation;
pub use crate::fetch_interception::{
    AuthenticationResponse, AuthenticationScheme, DocumentDecision, DocumentInterception, DocumentRequest, FetchPriority,
    FetchRequest, FetchResource, FulfilledDocument,
};
use crate::connection::Connection;
use crate::connection::BrowserClose;
use crate::handler::Config;
use crate::handler::Handler;
use crate::handler::Session;
use crate::handler::SessionSink;
use crate::registry::{IdSource, RandomIds, Registry};
pub use crate::lifecycle::timestamp as monotonic_timestamp;

const READ_LIMIT: usize = 256 * 1024;
const NAVIGATION_CAPACITY: usize = 32;

/// Concurrent subresource streams retained per target in addition to a pending navigation.
pub const MAX_ACTIVE_SUBRESOURCES: usize = 4;
pub(crate) const RENDERER_CAPACITY: usize = 32;
const CONNECTION_CAPACITY: usize = 128;

/// Attachment handling for the appliance's default browser context.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DownloadBehavior {
    #[default]
    Default,
    HeadlessDefault,
    Deny,
    Allow,
    AllowAndName,
}

pub const DOWNLOAD_DIRECTORY: &str = "/home/browser/Downloads";

/// Result of a top-level page navigation.
#[derive(Debug)]
pub struct NavigationResult {
    /// The identifier of the top-level frame.
    pub frame_id: String,
    /// The loader identifier, if this navigation created a loader.
    pub loader_id: Option<String>,
    /// A user-facing navigation failure, if one occurred.
    pub error_text: Option<String>,
    /// Whether the navigation became a download.
    pub is_download: bool,
}

/// Cache policy selected by the active debugger sessions for a target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CachePolicy {
    /// Use the normal document request policy.
    Default,
    /// Revalidate a cached response before reloading the document.
    Validate,
    /// Bypass cache for the document request.
    Bypass,
}

/// Referrer policy carried by a `Page.navigate` command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavigationReferrerPolicy {
    NoReferrer,
    NoReferrerWhenDowngrade,
    Origin,
    OriginWhenCrossOrigin,
    SameOrigin,
    StrictOrigin,
    StrictOriginWhenCrossOrigin,
    UnsafeUrl,
}

/// An explicit DevTools navigation referrer and the policy that applies to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavigationReferrer {
    /// The raw referrer supplied by the debugger, awaiting network policy sanitation.
    pub url: String,
    /// The explicit policy or the Chromium navigation default when omitted.
    pub policy: NavigationReferrerPolicy,
}

#[derive(Default)]
pub(crate) struct NavigationHeaders {
    pub(crate) fields: Vec<(Vec<u8>, Vec<u8>)>,
    pub(crate) identity: Option<Arc<UserAgentOverride>>,
}

/// A target navigation, optionally carrying a single-use debugger response.
/// Dropping an unanswered debugger command reports an error to its session.
pub struct NavigationCommand {
    pub(crate) target_id: String,
    pub(crate) kind: crate::registry::NavigationKind,
    pub(crate) reload_script: Option<String>,
    pub(crate) url: String,
    pub(crate) referrer: Option<NavigationReferrer>,
    pub(crate) cache_policy: CachePolicy,
    pub(crate) extra_headers: NavigationHeaders,
    pub(crate) reply: Option<NavigationReply>,
    pub(crate) target_closed: Receiver<()>,
    pub(crate) stop: NavigationStop,
    pub(crate) registry: Weak<Mutex<Registry>>,
    pub(crate) admission: Option<NavigationAdmission>,
}

/// Observe cancellation of pending loads on one native target.
/// Page.stopLoading affects only earlier loads and leaves the tab open.
#[derive(Clone, Debug, Default)]
pub struct NavigationStop(Arc<AtomicBool>);

impl NavigationStop {
    /// True once the endpoint has accepted a stop for this load.
    pub fn requested(&self) -> bool { self.0.load(Ordering::Acquire) }

    pub(crate) fn cancel(&mut self) {
        std::mem::take(self).0.store(true, Ordering::Release);
    }
}

pub(crate) struct NavigationAdmission(Arc<AtomicUsize>);

impl Drop for NavigationAdmission {
    fn drop(&mut self) { self.0.fetch_sub(1, Ordering::Relaxed); }
}

/// A debugger's request to the page's navigation consumer, delivered in the order received.
#[derive(Debug)]
pub enum PageCommand {
    /// Start a navigation.
    Navigate(NavigationCommand),
    /// Interrupt the page's navigation.
    StopLoading(StopLoadingCommand),
}

/// A `Page.stopLoading` request, answered once the page's navigation has stopped.
pub struct StopLoadingCommand {
    pub(crate) target_id: String,
    pub(crate) reply: Option<(i32, Weak<SessionSink>)>,
    pub(crate) admission: Option<NavigationAdmission>,
}

impl std::fmt::Debug for StopLoadingCommand {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("StopLoadingCommand").field("target_id", &self.target_id).finish_non_exhaustive()
    }
}

impl StopLoadingCommand {
    /// The page whose navigation is to stop.
    pub fn target_id(&self) -> &str { &self.target_id }

    /// Acknowledges the command. Returns false if the socket is gone or its queue is full.
    pub fn respond(mut self) -> bool {
        let (id, sink) = self.reply.take().expect("a stop command is answered once");
        sink.upgrade().is_some_and(|sink| sink.push(&crate::cdp::discovery_reply(id)))
    }
}

impl Drop for StopLoadingCommand {
    fn drop(&mut self) {
        if let Some((id, sink)) = self.reply.take() && let Some(sink) = sink.upgrade() {
            sink.push(&crate::cdp::navigation_error(id));
        }
    }
}

enum PageHost { Network, Native }

pub(crate) struct NavigationSender {
    host: PageHost,
    sender: Sender<PageCommand>,
    queued: Arc<AtomicUsize>,
}

impl NavigationSender {
    pub(crate) fn native(&self) -> bool { matches!(self.host, PageHost::Native) }

    pub(crate) fn needs_navigation(&self, url: &str) -> bool {
        self.native() || url.starts_with("http://") || url.starts_with("https://")
    }

    pub(crate) fn try_send(&self, mut command: PageCommand) -> bool {
        if self.queued.try_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
            (count < NAVIGATION_CAPACITY).then_some(count + 1)
        }).is_err() { return false; }
        let admission = Some(NavigationAdmission(Arc::clone(&self.queued)));
        match &mut command {
            PageCommand::Navigate(navigation) => navigation.admission = admission,
            PageCommand::StopLoading(stop) => stop.admission = admission,
        }
        self.sender.try_send(command).is_ok()
    }
}

pub(crate) enum NavigationReply {
    Command { id: i32, sink: Weak<SessionSink> },
    PageControl { id: i32, sink: Weak<SessionSink> },
    Initial,
    Local { commands: Arc<Sender<RendererCommand>>, input: Receiver<RendererCommand> },
}

/// Delivers eviction requests to the single owner of the browser HTTP cache.
pub struct CacheEvictions(Receiver<CacheClear>);

impl CacheEvictions {
    /// Acknowledges each debugger request after its eviction has completed.
    pub async fn serve(self, mut clear: impl FnMut() -> io::Result<()>) {
        while let Ok(request) = self.0.recv().await {
            if clear().is_ok() { request.complete(); }
        }
    }
}

impl Drop for CacheEvictions {
    fn drop(&mut self) {
        self.0.close();
        while self.0.try_recv().is_ok() {}
    }
}

pub(crate) struct CacheClear {
    pub(crate) id: i32,
    pub(crate) sink: Weak<SessionSink>,
}

impl CacheClear {
    fn complete(mut self) {
        if let Some(sink) = std::mem::take(&mut self.sink).upgrade() {
            sink.push(&crate::cdp::discovery_reply(self.id));
        }
    }
}

impl Drop for CacheClear {
    fn drop(&mut self) {
        if let Some(sink) = self.sink.upgrade() { sink.push(&crate::cdp::cache_unavailable(self.id)); }
    }
}

/// The lifetime of a page target, independent of its debugger sessions.
#[derive(Clone, Debug)]
pub struct TargetLifetime(Receiver<()>);

impl TargetLifetime {
    pub(crate) fn new(closed: Receiver<()>) -> Self { Self(closed) }

    /// Whether two lifetimes belong to the same page target.
    pub fn same_target(&self, other: &Self) -> bool { self.0.same_channel(&other.0) }

    /// Waits until the target is closed.
    pub async fn wait_closed(&self) { let _ = self.0.recv().await; }

    /// Whether the target has closed.
    pub fn is_closed(&self) -> bool { self.0.is_closed() }
}

/// A committed document and the lifetime of its loader within the page.
pub struct CommittedDocument {
    url: String,
    replaced: Receiver<()>,
    target: TargetLifetime,
}

impl std::fmt::Debug for CommittedDocument {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CommittedDocument").field("closed", &self.is_closed()).finish_non_exhaustive()
    }
}

impl CommittedDocument {
    /// The final network URL installed at commit.
    pub fn url(&self) -> &str { &self.url }

    /// Whether another loader replaced this document or the page was closed.
    pub fn is_closed(&self) -> bool { self.replaced.is_closed() || self.target.is_closed() }

    /// Waits until another loader replaces this document or the page closes.
    pub async fn wait_closed(&self) {
        smol::future::or(async { let _ = self.replaced.recv().await; }, self.target.wait_closed()).await;
    }
}

impl std::fmt::Debug for NavigationCommand {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("NavigationCommand").field("target_id", &self.target_id).field("url", &self.url).finish_non_exhaustive()
    }
}

impl NavigationCommand {
    /// Releases the bounded queue slot when the consumer starts this navigation.
    pub fn start(&mut self) { self.admission.take(); }

    /// Observe a stop during network or parser operations.
    /// Ignore the signal after commit.
    pub fn stop_signal(&self) -> NavigationStop { self.stop.clone() }

    /// The page target receiving the navigation.
    pub fn target_id(&self) -> &str { &self.target_id }
    /// The URL requested by the DevTools client.
    pub fn url(&self) -> &str { &self.url }
    /// The referrer supplied by the debugger, if one was supplied.
    pub fn referrer(&self) -> Option<&NavigationReferrer> { self.referrer.as_ref() }
    /// Script supplied to run in the newly reloaded document.
    pub fn reload_script(&self) -> Option<&str> { self.reload_script.as_deref() }
    /// The initiating target's current URL, if the target still exists.
    pub fn current_url(&self) -> Option<String> {
        let registry = self.registry.upgrade()?;
        let registry = registry.lock().expect("the target registry is not poisoned");
        if self.target_closed.is_closed() { return None; }
        registry.get(&self.target_id).map(|target| target.url.clone())
    }

    /// The target's cache policy at the time the navigation was requested.
    pub fn cache_policy(&self) -> CachePolicy { self.cache_policy }
    /// Header overrides captured from the target's active debugger sessions.
    pub fn extra_headers(&self) -> &[(Vec<u8>, Vec<u8>)] { &self.extra_headers.fields }
    /// The acknowledged identity selected in the same snapshot as the header overrides.
    pub fn user_agent_override(&self) -> Option<Arc<UserAgentOverride>> { self.extra_headers.identity.clone() }
    /// The page lifetime, which outlives a detached debugger session.
    pub fn target_lifetime(&self) -> TargetLifetime { TargetLifetime(self.target_closed.clone()) }

    /// Commits the final document URL if the original target still exists.
    pub fn commit_url(&self, url: &str) -> bool {
        self.commit_document(url, None)
    }

    /// Commits a document and the certificate chain verified for its connection.
    pub fn commit_document(&self, url: &str, chain: Option<Vec<Vec<u8>>>) -> bool {
        self.commit_loader(url, chain, &RandomIds.target_id())
    }

    /// Installs the committed document and announces its loader to lifecycle subscribers.
    pub fn commit_loader(&self, url: &str, chain: Option<Vec<Vec<u8>>>, loader: &str) -> bool {
        self.install(url, chain, loader, None).is_some()
    }

    /// Commit the URL, history, title and renderer under the target lock.
    /// The returned receiver includes commands admitted during the first
    /// native load. Replacements receive a fresh channel. A stopped load,
    /// closed target or obsolete history entry leaves the previous loader
    /// intact. Publish load events after the frame and its execution context.
    pub fn commit_rendered(&self, url: &str, chain: Option<Vec<Vec<u8>>>, loader: &str,
        title: String) -> Option<(CommittedDocument, Receiver<RendererCommand>)> {
        let (send, receive) = match &self.reply {
            Some(NavigationReply::Local { commands, input }) => (commands.as_ref().clone(), input.clone()),
            _ => smol::channel::bounded(RENDERER_CAPACITY),
        };
        let document = self.install(url, chain, loader, Some((send, title)))?;
        Some((document, receive))
    }

    fn install(&self, url: &str, chain: Option<Vec<Vec<u8>>>, loader: &str,
        rendered: Option<(Sender<RendererCommand>, String)>) -> Option<CommittedDocument> {
        let registry = self.registry.upgrade()?;
        let mut registry = registry.lock().expect("the target registry is not poisoned");
        if self.stop.requested() { return None; }
        let (target, mut changed) = registry.commit_navigation(
            &self.target_id, &self.target_closed, self.kind, url, &self.url, chain,
        )?;
        let commands = rendered.map(|(commands, title)| {
            changed |= target.set_title(title);
            commands
        });
        let (replaced, sinks) = target.lifecycle.replace(&self.target_id, loader, commands);
        let document = CommittedDocument { url: target.url.clone(), replaced, target: self.target_lifetime() };
        if changed { registry.publish_changed(&self.target_id); }
        drop(registry);
        drop(sinks);
        Some(document)
    }

    /// Commits the originally requested URL if the target remains open.
    pub fn commit(&self) -> bool { self.commit_url(&self.url) }

    /// Sends a command result to its requesting socket, or completes initial navigation.
    /// Returns false if the socket or target is gone, or the socket queue is full.
    pub fn respond(mut self, result: NavigationResult) -> bool {
        match self.reply.take().expect("a navigation can only be answered once") {
            NavigationReply::Command { id, sink } => sink.upgrade().is_some_and(|sink| sink.push(&crate::cdp::navigation_result(id, &result))),
            NavigationReply::PageControl { id, sink } => sink.upgrade().is_some_and(|sink| sink.push(&crate::cdp::discovery_reply(id))),
            NavigationReply::Initial | NavigationReply::Local { .. } => !self.target_closed.is_closed(),
        }
    }
}

impl Drop for NavigationCommand {
    fn drop(&mut self) {
        if let Some(NavigationReply::Command { id, sink } | NavigationReply::PageControl { id, sink }) = self.reply.take() && let Some(sink) = sink.upgrade() {
            sink.push(&crate::cdp::navigation_error(id));
        }
    }
}

/// Receives the endpoint's bounded stream of page navigation and stop requests.
/// Each request occupies a queue slot until it starts or is dropped.
/// Dropping the receiver rejects queued and subsequent requests.
#[derive(Debug)]
pub struct NavigationReceiver {
    commands: Receiver<PageCommand>,
    stopped: Receiver<()>,
}

impl NavigationReceiver {
    /// Whether the browser has been asked to stop, including while a page is busy.
    pub fn is_shutdown(&self) -> bool { self.stopped.is_closed() }

    /// Waits until the endpoint stops serving the browser.
    pub async fn wait_for_shutdown(&self) { let _ = self.stopped.recv().await; }

    /// Waits for a request, or returns `None` when the endpoint closes.
    pub async fn recv(&self) -> Option<PageCommand> {
        smol::future::or(async { self.wait_for_shutdown().await; None }, async { self.commands.recv().await.ok() }).await
    }
}

impl Drop for NavigationReceiver {
    fn drop(&mut self) {
        self.commands.close();
        while self.commands.try_recv().is_ok() {}
    }
}

/// A page and its persisted session state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionPage {
    /// Chromium's persisted session window identifier.
    pub window_id: i32,
    /// The current page URL.
    pub url: String,
    /// The tab's persisted storage namespace.
    pub namespace: String,
    /// The navigation entries and selected index at shutdown.
    pub history: profile_sessions::SessionHistory,
}

/// Pages in creation order and the selected page's index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionPages {
    /// Open pages in creation order.
    pub pages: Vec<SessionPage>,
    /// The selected page's index, or `None` if no pages remain.
    pub selected_index: Option<usize>,
    /// Selected tab index within each live window.
    pub selected_by_window: std::collections::BTreeMap<i32, usize>,
    /// Window containing the most recently activated target.
    pub active_window: Option<i32>,
    /// Persisted geometry and show state for each live window.
    pub window_bounds: std::collections::BTreeMap<i32, profile_sessions::WindowBounds>,
}

/// A running DevTools endpoint: an HTTP and WebSocket listener answering from a target registry.
/// Dropping it stops the listener and drops every open connection.
pub struct Endpoint {
    address: SocketAddr,
    handler: Arc<Handler>,
    stopped: Receiver<()>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for Endpoint {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Endpoint").field("address", &self.address).finish_non_exhaustive()
    }
}

/// A non-owning handle that publishes browser events to attached target sessions.
#[derive(Clone)]
pub struct EventPublisher(Weak<Handler>);

/// One inspector command bound to its originating DevTools session.
pub struct RendererCommand {
    pub id: i32,
    pub request: RendererRequest,
    pub(crate) pending_override: Option<crate::cdp::RendererOverride>,
    pub(crate) sink: Weak<SessionSink>,
}

/// A browser-validated document-start script registered by one DevTools session.
#[derive(Clone, Debug)]
pub struct DocumentScript {
    pub identifier: u32,
    pub source: String,
    pub world: String,
    pub command_line: bool,
}

/// The commands admitted to a live renderer.
#[derive(Debug)]
pub enum RendererRequest {
    Protocol { method: String, message: Vec<u8> },
    AddScript(DocumentScript),
}

impl std::fmt::Debug for RendererCommand {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("RendererCommand").field("id", &self.id).finish_non_exhaustive()
    }
}

/// The CDP session owning a renderer inspector connection.
#[derive(Clone, Debug)]
pub struct RendererClient(Weak<SessionSink>);

impl RendererClient {
    /// Whether the originating session is still attached and can receive events.
    pub fn is_active(&self) -> bool { self.0.upgrade().is_some_and(|sink| sink.is_active()) }

    /// Checks whether both handles refer to the same CDP attachment.
    pub fn same_session(&self, other: &Self) -> bool { self.0.ptr_eq(&other.0) }

    /// Waits for the CDP attachment to close without retaining the attachment.
    pub async fn wait_closed(&self) {
        if let Some(closed) = self.0.upgrade().map(|sink| sink.closed()) {
            let _ = closed.recv().await;
        }
    }

    /// Routes an inspector notification through the originating session's event queue.
    pub fn notify(&self, message: &[u8]) {
        if let Some(sink) = self.0.upgrade() { sink.push(message); }
    }
}

impl RendererCommand {
    /// The proposed identity, pending a successful response from the renderer.
    pub fn user_agent_override(&self) -> Option<Arc<UserAgentOverride>> {
        match &self.pending_override {
            Some(crate::cdp::RendererOverride::UserAgent(agent)) => Some(agent.clone()),
            _ => None,
        }
    }

    /// Identifies the CDP attachment that supplied this command.
    pub fn client(&self) -> RendererClient { RendererClient(self.sink.clone()) }

    /// Routes a validated inspector reply and commits any pending script or override.
    pub fn respond(self, message: &[u8]) { self.finish(message, true); }

    /// Routes an inspector error and releases any pending script reservation.
    pub fn reject(self, message: &[u8]) { self.finish(message, false); }

    fn finish_script(&self, sink: &SessionSink, success: bool) {
        if let RendererRequest::AddScript(script) = &self.request {
            sink.scripts.lock().expect("document scripts are not poisoned").finish(script.identifier, success);
        }
    }

    fn finish(mut self, message: &[u8], success: bool) {
        if let Some(sink) = std::mem::take(&mut self.sink).upgrade() {
            if success && let Some(change) = self.pending_override.take() { sink.apply_override(change); }
            self.finish_script(&sink, success);
            sink.push(message);
        }
    }
}

impl Drop for RendererCommand {
    fn drop(&mut self) {
        if let Some(sink) = self.sink.upgrade() {
            self.finish_script(&sink, false);
            sink.push(format!(r#"{{"id":{},"error":{{"code":-32000,"message":"Renderer unavailable"}}}}"#, self.id).as_bytes());
        }
    }
}

impl std::fmt::Debug for EventPublisher {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("EventPublisher").finish_non_exhaustive()
    }
}

impl EventPublisher {
    /// Publish a committed script mutation to enabled DOMStorage sessions
    /// whose current document matches the browser-derived first-party origin.
    pub fn publish_local_storage(&self, origin: &str, event: &crate::local_storage::LocalStorageEvent) {
        if let Some(handler) = self.0.upgrade() { handler.publish_local_storage(origin, event); }
    }

    /// Select the last attached active session with an identity override.
    /// A proposed command participates only for its own session, before
    /// acknowledgement. With no proposal this observes committed state.
    pub fn selected_user_agent(&self, frame: &str, proposal: Option<&RendererCommand>) -> Option<Arc<UserAgentOverride>> {
        let handler = self.0.upgrade()?;
        let sessions = handler.sessions.lock().expect("no code panics while holding the session registry");
        Handler::selected_agent(&sessions, frame, proposal)
    }

    /// Returns session overrides to replay before the next document's scripts run.
    pub fn renderer_overrides(&self, frame: &str) -> Vec<(RendererClient, Vec<u8>)> {
        let Some(handler) = self.0.upgrade() else { return Vec::new(); };
        handler.subscribers(&Session::Page(frame.to_owned())).into_iter().filter(|sink| sink.is_active()).flat_map(|sink| {
            let agent = sink.user_agent.lock().expect("user-agent override is not poisoned").as_ref().map(|agent| agent.message.clone());
            let metrics = sink.device_metrics.lock().expect("device metrics are not poisoned").clone();
            let client = RendererClient(Arc::downgrade(&sink));
            [agent, metrics].into_iter().flatten().map(move |message| (client.clone(), message))
        }).collect()
    }

    /// Select the cache policy of the active sessions for a new page request.
    pub fn resource_cache_policy(&self, frame: &str) -> CachePolicy {
        self.0.upgrade().map_or(CachePolicy::Bypass, |handler| handler.cache_policy(frame))
    }

    /// Returns the current page's extra request headers for its renderer resource loader.
    pub fn renderer_resource_headers(&self, frame: &str) -> Vec<(Vec<u8>, Vec<u8>)> {
        self.0.upgrade().map_or_else(Vec::new, |handler| handler.extra_headers(frame).fields)
    }

    /// Snapshots the live attachments' scripts before starting the document's renderer.
    pub fn document_scripts(&self, frame: &str) -> Vec<(RendererClient, Vec<DocumentScript>)> {
        let Some(handler) = self.0.upgrade() else { return Vec::new(); };
        handler.subscribers(&Session::Page(frame.to_owned())).into_iter().filter_map(|sink| {
            if !sink.is_active() { return None; }
            let scripts = sink.scripts.lock().expect("document scripts are not poisoned").active();
            (!scripts.is_empty()).then(|| (RendererClient(Arc::downgrade(&sink)), scripts))
        }).collect()
    }

    /// Resolves a renderer request only while its page and loader are current.
    pub fn committed_document(&self, frame_id: &str, loader_id: &str) -> Option<CommittedDocument> {
        let handler = self.0.upgrade()?;
        let registry = handler.registry();
        let page = registry.get(frame_id)?;
        let target = TargetLifetime(page.closed());
        if target.is_closed() { return None; }
        let replaced = page.lifecycle.document_lifetime(loader_id)?;
        Some(CommittedDocument { url: page.url.clone(), replaced, target })
    }

    /// Installs the inspector and publishes the title only for the current loader.
    /// Discovery falls back to the URL when the document has no title.
    pub fn rendered(&self, frame: &str, loader: &str, commands: Sender<RendererCommand>, times: [f64; 2],
        title: String) -> bool {
        let Some(handler) = self.0.upgrade() else { return false; };
        let mut registry = handler.registry();
        let Some(target) = registry.get_mut(frame) else { return false; };
        if !target.lifecycle.install(loader, commands) { return false; }
        if target.set_title(title) { registry.publish_changed(frame); }
        Self::announce(&handler, registry, frame, loader, times)
    }

    /// Announces DOM readiness and load once for the current, rendered document.
    pub fn publish_loaded(&self, frame: &str, loader: &str, times: [f64; 2]) -> bool {
        let Some(handler) = self.0.upgrade() else { return false; };
        Self::announce(&handler, handler.registry(), frame, loader, times)
    }

    fn announce(handler: &Handler, mut registry: std::sync::MutexGuard<'_, Registry>,
        frame: &str, loader: &str, times: [f64; 2]) -> bool {
        let page = Session::Page(frame.to_owned());
        let Some(target) = registry.get_mut(frame) else { return false; };
        let Some(sinks) = target.lifecycle.loaded(frame, loader, times) else { return false; };
        let clients = handler.subscribers(&page);
        for (name, time) in ["domContentEventFired", "loadEventFired"].into_iter().zip(times) {
            let event = format!(r#"{{"method":"Page.{name}","params":{{"timestamp":{time}}}}}"#);
            for client in &clients {
                if client.page_enabled() { client.push(event.as_bytes()); }
            }
        }
        drop(registry);
        drop(sinks);
        true
    }

    /// Waits for the first Fetch-enabled session on the target to continue this request.
    /// Disabling Fetch, detaching the session or closing the endpoint releases the pause.
    pub async fn pause_document_request(&self, request: DocumentRequest<'_>) -> DocumentDecision {
        self.pause_request(request.frame, FetchRequest {
            frame: request.frame, network_id: request.loader, resource: FetchResource::Document,
            priority: FetchPriority::VeryHigh, url: request.url, headers: request.headers,
        }).await
    }

    /// Offer a request to the first matching debugger. A matched pause that
    /// cannot be registered or published must never dispatch the request.
    pub async fn pause_request(&self, target: &str, request: FetchRequest<'_>) -> DocumentDecision {
        let paused = self.0.upgrade().and_then(|handler| {
            handler.subscribers(&Session::Page(target.to_owned())).iter().find_map(|sink| {
                crate::fetch_interception::PausedRequest::begin(sink, &handler.fetch_id, &request)
            })
        });
        match paused {
            Some(Ok(paused)) => paused.wait().await,
            Some(Err(())) => DocumentDecision::Fail(-12),
            None => DocumentDecision::Continue(None),
        }
    }

    /// The download override in effect for new attachments.
    pub fn download_behavior(&self) -> DownloadBehavior {
        self.0.upgrade().map_or(DownloadBehavior::Default, |handler| handler.download_behavior())
    }

    /// Makes terminal GUIDs from the profile's download history available to this browser.
    pub fn restore_downloads(&self, guids: impl IntoIterator<Item = String>) {
        if let Some(handler) = self.0.upgrade() { handler.restore_downloads(guids); }
    }

    /// Registers the GUID before the debugger can observe its first event.
    pub fn start_download(&self, guid: &str, cancellation: Arc<DownloadCancellation>) {
        if let Some(handler) = self.0.upgrade() { handler.start_download(guid, cancellation); }
    }

    /// Releases network control while retaining the most recent terminal GUIDs.
    pub fn end_download(&self, guid: &str) {
        if let Some(handler) = self.0.upgrade() { handler.end_download(guid); }
    }

    /// Cancels all outstanding downloads as part of the browser's orderly shutdown.
    pub fn cancel_downloads_for_shutdown(&self) {
        if let Some(handler) = self.0.upgrade() { handler.cancel_downloads_for_shutdown(); }
    }

    /// Delivers download notifications to debugger sessions that requested them.
    pub fn publish_download(&self, event: &str) {
        if let Some(handler) = self.0.upgrade() { handler.publish_download(event); }
    }

    /// Begins response-body capture for the Network sessions observing this document request.
    pub fn observe_document(&self, frame: &str, request: &str) -> DocumentCapture {
        self.observe(StreamKind::Document, frame, request, request)
    }

    /// Expire response bodies and streams when a local document replaces
    /// the current loader without starting a network request.
    pub fn commit_local_document(&self, frame: &str) {
        let Some(handler) = self.0.upgrade() else { return; };
        for sink in handler.subscribers(&Session::Page(frame.to_owned())) {
            if let Some(network) = sink.network.lock().expect("session network state is not poisoned").as_mut() {
                network.commit_local();
            }
        }
    }

    /// Observe a request on the current document. A request ID must be unique
    /// within the target and distinct from its loader for a subresource.
    /// A pending navigation can overlap up to [`MAX_ACTIVE_SUBRESOURCES`]
    /// subresources. Starting another evicts the oldest outstanding stream.
    ///
    /// # Errors
    /// Returns [io::ErrorKind::InvalidInput] for a document request ID.
    pub fn observe_resource(&self, frame: &str, loader: &str, request: &str) -> io::Result<DocumentCapture> {
        if request == loader { return Err(io::ErrorKind::InvalidInput.into()); }
        Ok(self.observe(StreamKind::Live, frame, loader, request))
    }

    /// Observe the parser's one blocking request during navigation.
    /// A new parser request replaces the previous parser stream without
    /// disturbing the current document's live subresources.
    ///
    /// # Errors
    /// Returns [io::ErrorKind::InvalidInput] for a document request ID.
    pub fn observe_parser_resource(&self, frame: &str, loader: &str, request: &str) -> io::Result<DocumentCapture> {
        if request == loader { return Err(io::ErrorKind::InvalidInput.into()); }
        Ok(self.observe(StreamKind::Parser, frame, loader, request))
    }

    fn observe(&self, kind: StreamKind, frame: &str, loader: &str, request: &str) -> DocumentCapture {
        let mut sessions = Vec::new();
        let progress = Arc::new(Mutex::new(crate::document_body::StreamProgress::new()));
        if let Some(handler) = self.0.upgrade() {
            for sink in handler.subscribers(&Session::Page(frame.to_owned())) {
                if let Some(network) = sink.network.lock().expect("session network state is not poisoned").as_mut() {
                    network.start(kind, request, loader, Arc::clone(&progress));
                    sessions.push(Arc::downgrade(&sink));
                }
            }
        }
        DocumentCapture { request: request.to_owned(), sessions, progress }
    }

    /// Delivers a Page notification to the enabled sessions attached to this target.
    pub fn publish_page(&self, target: &Session, event: &str) -> usize {
        self.0.upgrade().map_or(0, |handler| handler.publish_page(target, event))
    }

    /// Returns the number of Network-enabled sessions that accepted the event.
    pub fn publish(&self, session: &Session, event: &str) -> usize {
        self.0.upgrade().map_or(0, |handler| handler.publish(session, event))
    }
}

/// The observing sessions of one request, across its redirects.
#[derive(Clone)]
pub struct DocumentCapture {
    request: String,
    sessions: Vec<Weak<SessionSink>>,
    progress: Arc<Mutex<crate::document_body::StreamProgress>>,
}

impl std::fmt::Debug for DocumentCapture {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("DocumentCapture").finish_non_exhaustive()
    }
}

impl DocumentCapture {
    /// Retains document bytes and emits a data event to each observing Network session.
    ///
    /// # Panics
    /// Panics if `timestamp` is not finite.
    pub fn receive_chunk(&self, bytes: &[u8], timestamp: f64) {
        assert!(timestamp.is_finite(), "document event timestamps must be finite");
        if bytes.is_empty() { return; }
        let mut progress = self.progress.lock().expect("document stream state is not poisoned");
        if progress.status != crate::document_body::StreamStatus::Loading { return; }
        progress.receive(bytes);
        let mut request = String::new();
        crate::json::protocol_string(&self.request, &mut request);
        let prefix = format!("{{\"method\":\"Network.dataReceived\",\"params\":{{\"requestId\":{request},\"timestamp\":{timestamp},\"dataLength\":{},\"encodedDataLength\":0", bytes.len());
        let encoded = std::cell::OnceCell::new();
        for sink in self.sessions.iter().filter_map(Weak::upgrade) {
            let mut network = sink.network.lock().expect("session network state is not poisoned");
            if let Some(active) = network.as_mut().and_then(|network| network.receive(&self.request, &self.progress, &progress)) {
                let event = if active {
                    let data = encoded.get_or_init(|| base64::engine::general_purpose::STANDARD.encode(bytes));
                    format!("{prefix},\"data\":\"{data}\"}}}}")
                } else { format!("{prefix}}}}}") };
                sink.push(event.as_bytes());
            }
        }
    }

    /// Forgets a load that produced no document, so that its body is unknown rather than pending.
    pub fn discard(&self) {
        self.mark_failed();
        for sink in self.sessions.iter().filter_map(Weak::upgrade) {
            if let Some(network) = sink.network.lock().expect("session network state is not poisoned").as_mut() {
                network.discard(&self.request, &self.progress);
            }
        }
    }

    /// Marks an unsuccessful transfer while retaining any received bytes.
    pub fn fail(&self) {
        if !self.mark_failed() { return; }
        for sink in self.sessions.iter().filter_map(Weak::upgrade) {
            if let Some(network) = sink.network.lock().expect("session network state is not poisoned").as_mut() {
                network.fail_before_data(&self.request, &self.progress);
            }
        }
    }

    fn mark_failed(&self) -> bool {
        let mut progress = self.progress.lock().expect("document stream state is not poisoned");
        if progress.status != crate::document_body::StreamStatus::Loading { return false; }
        progress.status = crate::document_body::StreamStatus::Failed;
        progress.bytes.as_ref().is_some_and(Vec::is_empty)
    }

    /// Discards the previous loader's retained response when this document commits.
    pub fn commit(&self) {
        for sink in self.sessions.iter().filter_map(Weak::upgrade) {
            if let Some(network) = sink.network.lock().expect("session network state is not poisoned").as_mut() {
                network.commit(&self.request, &self.progress);
            }
        }
    }

    /// Makes the received, decompressed document available before loadingFinished is delivered.
    pub fn finish(&self, content_type: &[u8], bytes: &[u8]) {
        {
            let mut progress = self.progress.lock().expect("document stream state is not poisoned");
            progress.status = crate::document_body::StreamStatus::Finished;
            progress.bytes = None;
        }
        let body = std::cell::OnceCell::new();
        for sink in self.sessions.iter().filter_map(Weak::upgrade) {
            if let Some(network) = sink.network.lock().expect("session network state is not poisoned").as_mut() {
                network.finish(&self.request, &self.progress, bytes, || Arc::clone(body.get_or_init(|| Arc::new(crate::document_body::Body::new(content_type, bytes)))));
            }
        }
    }
}

enum Arrival {
    Read(io::Result<usize>),
    Wake,
}

fn nonblocking(socket: std::os::fd::OwnedFd) -> io::Result<Async<std::os::fd::OwnedFd>> {
    rustix::io::fcntl_setfd(&socket, rustix::io::FdFlags::CLOEXEC)?;
    rustix::fs::fcntl_setfl(&socket, rustix::fs::fcntl_getfl(&socket)? | rustix::fs::OFlags::NONBLOCK)?;
    Async::new_nonblocking(socket)
}

async fn read_socket(stream: &Async<std::os::fd::OwnedFd>, buffer: &mut [u8]) -> io::Result<usize> {
    stream.read_with(|fd| Ok(rustix::io::retry_on_intr(|| rustix::io::read(fd, &mut *buffer))?)).await
}

async fn write_socket(stream: &Async<std::os::fd::OwnedFd>, bytes: &[u8]) -> io::Result<usize> {
    stream.write_with(|fd| Ok(rustix::io::retry_on_intr(|| net::send(fd, bytes, net::SendFlags::NOSIGNAL))?)).await
}

async fn serve_connection(stream: Async<std::os::fd::OwnedFd>, handler: Arc<Handler>, shutdown: Option<Sender<()>>) {
    let mut connection = Connection::new();
    if shutdown.is_some() { connection.browser_close = BrowserClose::Available; }
    let mut buffer = vec![0u8; 1024];
    loop {
        let Some(room) = connection.prepare_read() else {
            return;
        };
        let size = room.min(READ_LIMIT);
        if buffer.len() < size {
            buffer.resize(size, 0);
        }
        let arrival = match connection.wake() {
            None => Arrival::Read(read_socket(&stream, &mut buffer[..size]).await),
            Some(wake) => {
                let read = async { Arrival::Read(read_socket(&stream, &mut buffer[..size]).await) };
                let woken = async {
                    let _ = wake.recv().await;
                    Arrival::Wake
                };
                smol::future::or(read, woken).await
            }
        };
        let mut outcome = match arrival {
            Arrival::Read(Ok(0)) | Arrival::Read(Err(_)) => return,
            Arrival::Read(Ok(read)) => connection.receive(&handler, &buffer[..read]),
            Arrival::Wake => connection.deliver(),
        };
        loop {
            let mut written = 0;
            let mut write_failed = false;
            let mut woken = false;
            while written < outcome.send.len() {
                let arrival = match connection.wake() {
                    None => Arrival::Read(write_socket(&stream, &outcome.send[written..]).await),
                    Some(wake) => smol::future::or(
                        async { Arrival::Read(write_socket(&stream, &outcome.send[written..]).await) },
                        async { let _ = wake.recv().await; Arrival::Wake },
                    ).await,
                };
                match arrival {
                    Arrival::Read(Ok(0)) | Arrival::Read(Err(_)) => { write_failed = true; break; },
                    Arrival::Read(Ok(count)) => written += count,
                    Arrival::Wake if connection.has_overflowed() => { write_failed = true; break; },
                    Arrival::Wake => woken = true,
                }
            }
            if connection.browser_close == BrowserClose::Requested && let Some(stop) = &shutdown {
                stop.close();
                return;
            }
            if write_failed || outcome.close { return; }
            if !woken { break; }
            outcome = connection.deliver();
        }
    }
}

async fn accept_loop(listener: Async<std::os::fd::OwnedFd>, handler: Arc<Handler>, executor: &LocalExecutor<'_>, shutdown: Option<Sender<()>>, stopped: Receiver<()>) {
    let mut connections = Vec::<Task<()>>::new();
    loop {
        let accepted = smol::future::or(async { let _ = stopped.recv().await; None },
            async { listener.read_with(|fd| {
                let (stream, _) = rustix::io::retry_on_intr(|| net::acceptfrom(fd))?;
                nonblocking(stream)
            }).await.ok() }).await;
        let Some(stream) = accepted else { break; };
        while let Some(index) = connections.iter().position(Task::is_finished) {
            connections.swap_remove(index).await;
        }
        if connections.len() < CONNECTION_CAPACITY {
            connections.push(executor.spawn(serve_connection(stream, Arc::clone(&handler), shutdown.clone())));
        }
    }
    drop(listener);
    for connection in connections { connection.cancel().await; }
}

impl Endpoint {
    /// Binds a loopback `address` and starts answering from `registry`.
    /// Returns `InvalidInput` for a non-loopback address.
    pub fn start(address: SocketAddr, config: Config, registry: Registry) -> io::Result<Self> {
        Self::start_inner(address, config, registry, None, BrowserClose::Disabled).map(|(endpoint, _)| endpoint)
    }

    /// Starts an endpoint that routes top-level URL navigation requests to a bounded mailbox.
    /// A full or closed mailbox produces an error response for the affected request.
    pub fn start_with_navigation(address: SocketAddr, config: Config, registry: Registry) -> io::Result<(Self, NavigationReceiver)> {
        Self::navigation_endpoint(address, config, registry, BrowserClose::Disabled, PageHost::Network)
    }

    /// Starts a browser endpoint whose Browser.close reply stops the listener and its navigation consumer.
    pub fn start_browser(address: SocketAddr, config: Config, registry: Registry) -> io::Result<(Self, NavigationReceiver)> {
        Self::navigation_endpoint(address, config, registry, BrowserClose::Available, PageHost::Network)
    }

    /// Route all initial pages, including about:blank, to a browser that owns a
    /// renderer per document. Only main-world initialization scripts without the
    /// command-line API are accepted. Browser.close stops the listener and consumer.
    ///
    /// # Errors
    /// Rejects non-loopback addresses and propagates listener and thread creation errors.
    pub fn start_browser_with_local_pages(
        address: SocketAddr, config: Config, registry: Registry,
    ) -> io::Result<(Self, NavigationReceiver)> {
        Self::navigation_endpoint(address, config, registry, BrowserClose::Available, PageHost::Native)
    }

    fn navigation_endpoint(address: SocketAddr, config: Config, registry: Registry, lifecycle: BrowserClose,
        host: PageHost) -> io::Result<(Self, NavigationReceiver)> {
        let (sender, receiver) = smol::channel::bounded(NAVIGATION_CAPACITY);
        let sender = NavigationSender { host, sender, queued: Arc::new(AtomicUsize::new(0)) };
        let (endpoint, stopped) = Self::start_inner(address, config, registry, Some(sender), lifecycle)?;
        Ok((endpoint, NavigationReceiver { commands: receiver, stopped }))
    }

    fn start_inner(address: SocketAddr, config: Config, registry: Registry, navigation: Option<NavigationSender>, lifecycle: BrowserClose) -> io::Result<(Self, Receiver<()>)> {
        if !address.ip().is_loopback() { return Err(io::Error::new(io::ErrorKind::InvalidInput, "DevTools address must be loopback")); }
        let family = if address.is_ipv4() { AddressFamily::INET } else { AddressFamily::INET6 };
        let socket = net::socket(family, SocketType::STREAM, Some(ipproto::TCP))?;
        net::sockopt::set_socket_reuseaddr(&socket, true)?;
        net::bind(&socket, &address)?;
        net::listen(&socket, 128)?;
        let std_listener = StdTcpListener::from(socket);
        let address = std_listener.local_addr()?;
        let listener = nonblocking(std_listener.into())?;
        let handler = Arc::new(Handler::with_navigation(config, registry, address, navigation));
        let (stop, stopped) = smol::channel::bounded::<()>(1);
        let shutdown = (lifecycle == BrowserClose::Available).then(|| stop.clone());
        let worker_handler = Arc::clone(&handler);
        let runner_stopped = stopped.clone();
        let thread = std::thread::Builder::new().name("devtools-endpoint".into()).spawn(move || {
            let executor = LocalExecutor::new();
            smol::block_on(executor.run(accept_loop(listener, worker_handler, &executor, shutdown, runner_stopped)));
            drop(stop);
        })?;
        Ok((Self { address, handler, stopped: stopped.clone(), thread: Some(thread) }, stopped))
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.address
    }

    /// The browser target's WebSocket URL on the listening address.
    pub fn browser_url(&self) -> String {
        self.handler.browser_url(self.address)
    }

    /// Waits until the endpoint stops serving the browser.
    pub async fn wait_for_shutdown(&self) { let _ = self.stopped.recv().await; }

    /// Stop accepting debugger connections and signal the navigation consumer to shut down.
    pub fn request_shutdown(&self) {
        self.stopped.close();
        if let Some(storage) = self.handler.local_storage.get() { storage.close(); }
    }

    /// Resolves the current committed document for this page and loader.
    pub fn committed_document(&self, frame_id: &str, loader_id: &str) -> Option<CommittedDocument> {
        self.event_publisher().committed_document(frame_id, loader_id)
    }

    /// Starts navigation for pages restored in the initial registry.
    ///
    /// # Errors
    /// Fails when the bounded navigation consumer cannot accept a page.
    pub fn navigate_initial_pages(&self) -> io::Result<()> {
        if self.handler.admit_initial_pages() { Ok(()) }
        else { Err(io::Error::other("could not admit restored page")) }
    }

    /// Returns live pages in creation order with window membership and per-window selection.
    ///
    /// # Errors
    /// Rejects a page whose history exceeds the supported snapshot size.
    pub fn session_pages(&self) -> io::Result<SessionPages> {
        let registry = self.handler.registry();
        let selected = registry.by_activity().into_iter().find(|target| target.kind == crate::registry::TargetKind::Page).map(|target| target.id.clone());
        let targets: Vec<_> = registry.targets().iter().filter(|target| target.kind == crate::registry::TargetKind::Page).collect();
        let selected_index = selected.and_then(|id| targets.iter().position(|target| target.id == id));
        let mut selected_by_window = std::collections::BTreeMap::new();
        for window in targets.iter().map(|target| target.window_id()).collect::<std::collections::BTreeSet<_>>() {
            let local_selected = registry.by_activity().into_iter().find(|target| target.kind == crate::registry::TargetKind::Page && target.window_id() == window)
                .and_then(|selected| targets.iter().filter(|target| target.window_id() == window).position(|target| target.id == selected.id))
                .unwrap_or(0);
            selected_by_window.insert(window, local_selected);
        }
        let pages = targets.into_iter().map(|target| {
            let history = target.session_history().ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "session navigation limit exceeded"))?;
            Ok(SessionPage { window_id: target.window_id(), url: target.url.clone(), namespace: target.session_namespace().to_owned(), history })
        }).collect::<io::Result<Vec<_>>>()?;
        let active_window = (!selected_by_window.is_empty()).then_some(registry.active_window());
        let window_bounds = selected_by_window.keys().filter_map(|window| registry.window_bounds(*window).map(|bounds| (*window, bounds))).collect();
        Ok(SessionPages { pages, selected_index, selected_by_window, active_window, window_bounds })
    }

    /// Connects the browser's local storage owner to bounded debugger requests.
    pub fn register_local_storage(&self) -> io::Result<crate::local_storage::LocalStorageRequests> {
        let (sender, receiver) = smol::channel::bounded(NAVIGATION_CAPACITY);
        self.handler.local_storage.set(sender).map_err(|_| io::Error::new(io::ErrorKind::AlreadyExists, "local storage owner already registered"))?;
        Ok(crate::local_storage::LocalStorageRequests::new(receiver))
    }

    /// Connects the browser's cache owner to page-session eviction requests.
    pub fn register_cache_owner(&self) -> io::Result<CacheEvictions> {
        let (sender, receiver) = smol::channel::bounded(NAVIGATION_CAPACITY);
        self.handler.cache_clear.set(sender).map_err(|_| io::Error::new(io::ErrorKind::AlreadyExists, "cache owner already registered"))?;
        Ok(CacheEvictions(receiver))
    }

    /// Connects debugger cookie queries to the browser's cookie authority.
    pub fn register_cookie_owner(&self) -> io::Result<crate::cookie_access::CookieQueries> {
        let (sender, receiver) = smol::channel::bounded(NAVIGATION_CAPACITY);
        self.handler.cookie_queries.set(sender).map_err(|_| io::Error::new(io::ErrorKind::AlreadyExists, "cookie owner already registered"))?;
        Ok(crate::cookie_access::CookieQueries::new(receiver))
    }

    /// Returns a publisher that does not keep the endpoint alive.
    pub fn event_publisher(&self) -> EventPublisher {
        EventPublisher(Arc::downgrade(&self.handler))
    }

    /// Publishes one CDP event message to every open connection for `session` that enabled the
    /// `Network` domain, in publication order, and returns how many connections received it.
    pub fn publish(&self, session: &Session, event: &str) -> usize {
        self.handler.publish(session, event)
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        self.request_shutdown();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod publisher_tests {
    use super::*;

    #[test]
    fn publisher_targets_network_enabled_sessions_and_does_not_keep_the_endpoint_alive() {
        let endpoint = Endpoint::start("127.0.0.1:0".parse().unwrap(), crate::launch::config(), crate::launch::random_registry()).unwrap();
        let publisher = endpoint.event_publisher();
        let target = Session::Page("target".into());
        let (sink, _wake) = endpoint.handler.open_session(target.clone());
        assert_eq!(publisher.publish(&target, "event"), 0);
        sink.enable_network();
        assert_eq!(publisher.publish(&Session::Page("other".into()), "event"), 0);
        assert_eq!(publisher.publish(&target, "event"), 1);
        assert_eq!(sink.take_pending(), [b"event".to_vec()]);
        drop(endpoint);
        assert_eq!(publisher.publish(&target, "event"), 0);
    }
}
