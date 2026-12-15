use std::cell::OnceCell;
use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::sync::{Arc, OnceLock};
use std::task::Poll;
use std::time::{Duration, Instant};

use devtools_endpoint::endpoint::{DocumentCapture, monotonic_timestamp};
use diagnostics::Collector;
use smol::channel::{Receiver, Sender};

use crate::network_role::{BODY_FRAME, BodyDelivery, ClientMessage, InboundResponse, MAX_ACTIVE_REQUESTS, NetworkContextHeaders, NetworkRole,
    ProcessFailure, ProcessResponse, Progress, RequestError, RequestParameters, SHUTDOWN_TIMEOUT, ServerMessage,
    Socket, TransportHead, close_file_broker, wait_for_worker_exit};
use crate::resource_fetch::HeadAction;
use crate::browser_log;
use crate::network_trace::browser_mark;
use crate::network_role::browser_binding::{BrowserNative, BrowserNavigation, NativeNotice, NavigationParcel};
use crate::network_role::cookie_persistence::{BrowserStore, ManagementRows, ResourceContext, ResourceCookies};
use crate::network_role::native_service::cookie_list::SameSiteContext;
use crate::network_role::{DocumentRedirect, DocumentResponseMetadata, InboundParcel, Supervision, storage};
use crate::debugger_cookies;

const MAX_QUEUED_DOCUMENTS: usize = 32;
const RESTARTS_IN_A_ROW: u32 = 16;
const SETTLED_SESSION: Duration = Duration::from_secs(10);
const RESTART_BACKOFF: Duration = Duration::from_millis(100);
const MAX_RESTART_BACKOFF: Duration = Duration::from_secs(1);

/// Bounds the replacement of a network process that keeps dying soon after it starts.
#[derive(Debug, Default)]
struct Restarts {
    in_a_row: u32,
}

impl Restarts {
    /// The wait before replacing a session that lasted `lived`, or `None` to give up.
    fn delay(&mut self, lived: Duration) -> Option<Duration> {
        if lived >= SETTLED_SESSION { self.in_a_row = 0; }
        if self.in_a_row == RESTARTS_IN_A_ROW { return None; }
        let delay = match self.in_a_row.checked_sub(1) {
            None => Duration::ZERO,
            Some(doublings) => (RESTART_BACKOFF * (1 << doublings.min(4))).min(MAX_RESTART_BACKOFF),
        };
        self.in_a_row += 1;
        Some(delay)
    }
}

/// The session closed before the network process had its cookie state.
#[derive(Debug)]
pub(crate) struct StartupCancelled;

impl std::fmt::Display for StartupCancelled {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("cookie startup cancelled")
    }
}

impl std::error::Error for StartupCancelled {}

fn startup_cancelled() -> io::Error { io::Error::new(io::ErrorKind::Interrupted, StartupCancelled) }
const EXIT_REPORT_GRACE: Duration = Duration::from_secs(1);

pub(crate) struct ProcessDocuments {
    pub(crate) headers: Option<NetworkContextHeaders>,
    requests: Sender<Request>,
    native: Sender<NativeRequest>,
    cookie_queries: Sender<CookieRequest>,
    controls: Sender<Control>,
    cookie_owner: bool,
}

struct CookieQuery {
    url: String,
    partition: Option<profile_cookies::PartitionKey>,
    context: SameSiteContext,
    result: Sender<io::Result<Vec<profile_cookies::CanonicalCookie>>>,
}

enum CookieRequest {
    Query(CookieQuery),
    Manage { operation: debugger_cookies::Operation, result: Sender<io::Result<debugger_cookies::Reply>> },
}

struct PendingCookieManagement {
    result: Sender<io::Result<debugger_cookies::Reply>>,
    rows: ManagementRows,
}

struct NativeRequest {
    target: String,
    payload: Vec<u8>,
    notices: Sender<NativeNotice>,
    result: Sender<Result<(DocumentResponseMetadata, Vec<u8>), RequestError>>,
}

struct Request {
    url: String,
    parameters: RequestParameters,
    notices: Sender<Notice>,
    result: Sender<Result<ProcessResponse, ProcessFailure>>,
    document_capture: Option<DocumentCapture>,
}

struct ActiveRequest<'a> {
    notices: Sender<Notice>,
    result: Sender<Result<ProcessResponse, ProcessFailure>>,
    response: InboundResponse,
    cancelled: bool,
    waits_for_decision: bool,
    navigation: bool,
    download: DownloadState,
    document_capture: Option<DocumentCapture>,
    trace: Option<&'a Collector>,
    native_info: Option<NativeResponseInfo>,
    cookie_snapshot_changed: bool,
    expects_cookie_snapshot: bool,
    observed_head: bool,
    upload: Option<bool>,
}

struct NativeResponseInfo {
    delivery: BodyDelivery,
    empty_body: bool,
    auth_preferences: Option<crate::http_auth::AuthPreferences>,
    filtered_headers: Vec<(usize, Vec<u8>, Vec<u8>)>,
}

#[derive(PartialEq, Eq)]
enum DownloadState {
    Unsupported,
    Available,
    Streaming,
    WaitingForCredit,
}

enum Notice {
    Head { response: TransportHead, decision_id: Option<u64> },
    DownloadData { id: u64, bytes: Vec<u8> },
    UploadNeeded { id: u64 },
}

enum Control {
    Decide { id: u64, action: HeadAction },
    DownloadCredit { id: u64 },
    NativeFollow { loader: u64 },
    UploadData { id: u64, chunk: Result<Vec<u8>, String> },
}

impl ProcessDocuments {
    pub(crate) fn start(executor: &smol::LocalExecutor<'_>, role: NetworkRole, diagnostics: Arc<OnceLock<Collector>>)
        -> (Self, smol::Task<io::Result<()>>) {
        Self::start_session(executor, role, diagnostics, None)
    }

    pub(crate) fn start_with_cookie_store(executor: &smol::LocalExecutor<'_>, role: NetworkRole, diagnostics: Arc<OnceLock<Collector>>,
        store: BrowserStore) -> (Self, smol::Task<io::Result<()>>) {
        Self::start_session(executor, role, diagnostics, Some(store))
    }

    fn start_session(executor: &smol::LocalExecutor<'_>, role: NetworkRole, diagnostics: Arc<OnceLock<Collector>>,
        store: Option<BrowserStore>) -> (Self, smol::Task<io::Result<()>>) {
        let (send, requests) = smol::channel::bounded(MAX_QUEUED_DOCUMENTS);
        let (native, native_requests) = smol::channel::bounded(MAX_QUEUED_DOCUMENTS);
        let (cookie_queries, cookie_requests) = smol::channel::bounded(MAX_QUEUED_DOCUMENTS);
        let (controls, receive) = smol::channel::bounded(MAX_ACTIVE_REQUESTS);
        let documents = Self { headers: role.context_headers().cloned(), requests: send, native, cookie_queries, controls, cookie_owner: store.is_some() };
        let worker = executor.spawn(serve(requests, native_requests, cookie_requests, receive, documents.controls.clone(), role, diagnostics, store));
        (documents, worker)
    }

    pub(crate) fn uses_cookie_owner(&self) -> bool { self.cookie_owner }

    pub(crate) async fn navigation_cookie_header(&self, url: &str) -> io::Result<String> {
        let parsed = url::Url::parse(url).map_err(|_| protocol("invalid navigation cookie URL"))?;
        let site = net_policy::site::SchemefulSite::of_url(&parsed).ok_or_else(|| protocol("invalid navigation cookie site"))?;
        let partition = profile_cookies::PartitionKey { top_level_site: format!("{}://{}", site.scheme(), site.host()), has_cross_site_ancestor: false };
        self.cookie_header(url, Some(partition), SameSiteContext::Strict, false).await
    }

    pub(crate) async fn resource_cookie_header(&self, url: &str, context: &ResourceContext) -> io::Result<String> {
        let site = if context.same_site { SameSiteContext::Strict } else { SameSiteContext::CrossSite };
        let partition = context.partition.as_ref().map(|(site, cross_site)| profile_cookies::PartitionKey {
            top_level_site: site.clone(), has_cross_site_ancestor: *cross_site,
        });
        self.cookie_header(url, partition, site, context.partitioned_only).await
    }

    async fn cookie_header(&self, url: &str, partition: Option<profile_cookies::PartitionKey>, context: SameSiteContext, partitioned_only: bool)
        -> io::Result<String> {
        let mut cookies = self.cookie_list_with_context(url, partition, context).await?;
        if partitioned_only { cookies.retain(|cookie| cookie.partition_key.is_some()); }
        let mut header = String::new();
        for cookie in cookies {
            if !header.is_empty() { header.push_str("; "); }
            if !cookie.name.is_empty() { header.push_str(&cookie.name); header.push('='); }
            header.push_str(&cookie.value);
        }
        Ok(header)
    }

    pub(crate) async fn cookie_list(&self, url: &str, partition: Option<profile_cookies::PartitionKey>) -> io::Result<Vec<profile_cookies::CanonicalCookie>> {
        self.cookie_list_with_context(url, partition, SameSiteContext::Strict).await
    }

    async fn cookie_list_with_context(&self, url: &str, partition: Option<profile_cookies::PartitionKey>, context: SameSiteContext)
        -> io::Result<Vec<profile_cookies::CanonicalCookie>> {
        if !self.cookie_owner { return Err(protocol("network cookie owner is not active")); }
        let (result, receive) = smol::channel::bounded(1);
        self.cookie_queries.send(CookieRequest::Query(CookieQuery { url: url.to_owned(), partition, context, result })).await.map_err(|_| service_closed())?;
        receive.recv().await.map_err(|_| service_closed())?
    }

    pub(crate) async fn manage_cookies(&self, operation: debugger_cookies::Operation) -> io::Result<debugger_cookies::Reply> {
        if !self.cookie_owner { return Err(protocol("network cookie owner is not active")); }
        let (result, receive) = smol::channel::bounded(1);
        self.cookie_queries.send(CookieRequest::Manage { operation, result }).await
            .map_err(|_| cookie_management_unacknowledged(io::ErrorKind::Interrupted))?;
        receive.recv().await.map_err(|_| cookie_management_unacknowledged(io::ErrorKind::Interrupted))?
    }

    pub(crate) async fn request(&self, url: &str, parameters: RequestParameters, mut observe: impl FnMut(TransportHead) -> io::Result<HeadAction>)
        -> Result<ProcessResponse, RequestError> {
        self.request_with_body(url, parameters, None, |response| std::future::ready(observe(response)), |_| async { Err(protocol("unexpected streamed body data")) })
            .await.map_err(|failure| failure.error)
    }

    pub(crate) async fn request_with_body<H, B>(&self, url: &str, parameters: RequestParameters, document_capture: Option<DocumentCapture>,
        mut observe: impl FnMut(TransportHead) -> H, mut consume: impl FnMut(Vec<u8>) -> B)
        -> Result<ProcessResponse, ProcessFailure>
    where H: Future<Output = io::Result<HeadAction>>, B: Future<Output = io::Result<()>> {
        self.request_exchange(url, parameters, document_capture, &mut observe, &mut consume, None).await
    }

    pub(crate) async fn request_upload(&self, url: &str, fields: crate::network_role::RequestFields,
        pool_key: Option<crate::resource_fetch::ResourcePoolKey>, cookie_policy: Option<crate::network_role::cookie_persistence::ResourceCookies>,
        upload: &mut (dyn futures_io::AsyncRead + Send + Unpin),
        mut observe: impl FnMut(TransportHead) -> io::Result<HeadAction>) -> Result<ProcessResponse, RequestError> {
        self.request_exchange(url, RequestParameters::ResourceUpload { fields, pool_key, cookie_policy }, None,
            &mut |head| std::future::ready(observe(head)), &mut |_| async { Err(protocol("unexpected streamed response")) }, Some(upload))
            .await.map_err(|failure| failure.error)
    }

    async fn request_exchange<H, B>(&self, url: &str, parameters: RequestParameters, document_capture: Option<DocumentCapture>,
        observe: &mut impl FnMut(TransportHead) -> H, consume: &mut impl FnMut(Vec<u8>) -> B,
        mut upload: Option<&mut (dyn futures_io::AsyncRead + Send + Unpin)>) -> Result<ProcessResponse, ProcessFailure>
    where H: Future<Output = io::Result<HeadAction>>, B: Future<Output = io::Result<()>> {
        let (send, notices) = smol::channel::bounded(2);
        let (result, completed) = smol::channel::bounded(1);
        self.requests.send(Request { url: url.into(), parameters, notices: send, result, document_capture }).await.map_err(|_| service_closed())?;
        loop {
            let incoming = smol::future::or(async { Ok(notices.recv().await) }, async { Err(completed.recv().await) }).await;
            let notice = match incoming {
                Ok(Ok(notice)) => notice,
                Ok(Err(_)) => return completed.recv().await.map_err(|_| service_closed())?,
                Err(result) => {
                    if let Ok(Notice::Head { response, .. }) = notices.try_recv() {
                        self.until_close(observe(response)).await?;
                    }
                    return result.map_err(|_| service_closed())?;
                }
            };
            let control = match notice {
                Notice::Head { response, decision_id } => {
                    let action = self.until_close(observe(response)).await?;
                    decision_id.map(|id| Control::Decide { id, action })
                }
                Notice::DownloadData { id, bytes } => {
                    self.until_close(consume(bytes)).await.map_err(|error| {
                        match error.get_ref().and_then(|cause| cause.downcast_ref::<http1::net_error::NetError>()) {
                            Some(code) => RequestError::Network(code.code() as i32),
                            None => RequestError::Control(error),
                        }
                    })?;
                    Some(Control::DownloadCredit { id })
                }
                Notice::UploadNeeded { id } => {
                    use smol::io::AsyncReadExt;
                    let reader = upload.as_deref_mut().ok_or_else(|| protocol("unexpected upload request"))?;
                    let mut bytes = vec![0; 16 * 1024];
                    let read = smol::future::or(async { Ok(reader.read(&mut bytes).await) }, async { Err(completed.recv().await) }).await;
                    let chunk = match read {
                        Err(result) => return result.map_err(|_| service_closed())?,
                        Ok(result) => match result {
                        Ok(count) => { bytes.truncate(count); Ok(bytes) }
                        Err(error) => Err(error.to_string()),
                        },
                    };
                    Some(Control::UploadData { id, chunk })
                }
            };
            if let Some(control) = control {
                self.controls.send(control).await.map_err(|_| service_closed())?;
            }
        }
    }

    pub(crate) async fn native_document(&self, target: &str, payload: Vec<u8>, mut observe_cookies: impl FnMut(&str, &[Vec<u8>]), mut redirect: impl FnMut(&DocumentRedirect) -> std::ops::ControlFlow<()>,
        observe: impl FnOnce(&DocumentResponseMetadata)) -> Result<(DocumentResponseMetadata, Vec<u8>), RequestError> {
        let (send, notices) = smol::channel::bounded(2);
        let (result, completed) = smol::channel::bounded(1);
        self.native.send(NativeRequest { target: target.into(), payload, notices: send, result }).await.map_err(|_| service_closed())?;
        let mut observe = Some(observe);
        let mut response_url = target.to_owned();
        loop {
            let notice = smol::future::or(async { Ok(notices.recv().await) }, async { Err(completed.recv().await) }).await;
            match notice {
                Ok(Ok(NativeNotice::Redirect(loader, hop, cookies))) => {
                    observe_cookies(&response_url, &cookies);
                    response_url.clone_from(&hop.destination);
                    if redirect(&hop).is_break() { return Err(RequestError::Cancelled); }
                    self.controls.send(Control::NativeFollow { loader }).await.map_err(|_| service_closed())?;
                }
                Ok(Ok(NativeNotice::Head(head, cookies))) => {
                    observe_cookies(&response_url, &cookies);
                    if let Some(observe) = observe.take() { observe(&head); }
                }
                Ok(Err(_)) => return completed.recv().await.map_err(|_| service_closed())?,
                Err(result) => return result.map_err(|_| service_closed())?,
            }
        }
    }

    pub(crate) fn close(&self) { self.requests.close(); self.native.close(); self.cookie_queries.close(); self.controls.close(); }

    async fn until_close<T>(&self, future: impl Future<Output = io::Result<T>>) -> io::Result<T> {
        smol::future::or(async { self.controls.closed().await; Err(service_closed()) }, future).await
    }
}

impl Drop for ProcessDocuments {
    fn drop(&mut self) { self.close(); }
}

async fn serve(requests: Receiver<Request>, native: Receiver<NativeRequest>, cookie_queries: Receiver<CookieRequest>, controls: Receiver<Control>,
    control_sender: Sender<Control>, mut role: NetworkRole,
    diagnostics: Arc<OnceLock<Collector>>, mut store: Option<BrowserStore>) -> io::Result<()> {
    let supervision = role.take_supervision();
    let mut sequence = 0;
    let deadline = OnceCell::new();
    let mut restarts = Restarts::default();
    let (result, process, broker) = loop {
        let started = Instant::now();
        let pid = role.pid();
        let storage = role.storage_client();
        let (socket, process, broker, launched_at) = role.into_session();
        sequence = sequence.max(launched_at);
        let initialized = if let Some(owner) = &store {
            let cancelled = async {
                control_sender.closed().await;
                Err(startup_cancelled())
            };
            smol::future::or(owner.initialize(&socket), cancelled).await
        } else { Ok(()) };
        let mut active = HashMap::new();
        let mut management_pending = HashMap::new();
        let result = if let Err(error) = initialized { Err(error) } else {
            let executor = smol::LocalExecutor::new();
            let (send, replies) = smol::channel::bounded(1);
            let read = executor.spawn(socket.forward(send));
            let watch_shutdown = async {
                control_sender.closed().await;
                smol::Timer::at(*deadline.get_or_init(|| Instant::now() + SHUTDOWN_TIMEOUT)).await;
                Err(io::Error::new(io::ErrorKind::TimedOut, "network control session did not shut down"))
            };
            executor.run(async {
                let dispatch = dispatch(&socket, &requests, &native, &cookie_queries, &controls, &control_sender, replies, &mut sequence, pid,
                    &diagnostics, store.as_ref(), &mut active, &mut management_pending, &deadline);
                let result = smol::future::or(dispatch, watch_shutdown).await;
                read.cancel().await;
                result
            }).await
        };
        let lost = supervision.restarts() && result.as_ref().is_err_and(peer_closed);
        if let Err(error) = &result {
            for pending in management_pending.into_values() {
                let kind = if error.kind() == io::ErrorKind::TimedOut { io::ErrorKind::TimedOut } else { io::ErrorKind::ConnectionAborted };
                let _ = pending.result.try_send(Err(cookie_management_unacknowledged(kind)));
            }
        }
        drop(socket);
        if !lost { break (result, process, broker); }
        // A process that closed its socket without exiting is terminated at the deadline.
        let _ = wait_for_worker_exit(process, Instant::now() + EXIT_REPORT_GRACE).await;
        let replacement = match close_file_broker(broker).await {
            Ok(()) if !control_sender.is_closed() => {
                restart(&supervision, &mut restarts, started.elapsed(), storage, active, &control_sender).await
            }
            closed => closed.map(|()| None),
        };
        match replacement {
            Ok(Some(next)) if !control_sender.is_closed() => role = next,
            stopped => {
                if let Err(error) = &stopped {
                    browser_log::error(format_args!("Network service session failed: {error}"));
                }
                close_inboxes(&requests, &native, &cookie_queries, &controls);
                let deadline = *deadline.get_or_init(|| Instant::now() + SHUTDOWN_TIMEOUT);
                let closed = close_store(store, deadline).await;
                stopped.map(drop)?;
                return closed;
            }
        }
    };
    close_inboxes(&requests, &native, &cookie_queries, &controls);
    let result = match result {
        Ok(deadline) => close_store(store.take(), deadline).await.map(|()| deadline),
        Err(error) => Err(error),
    };
    drop(store);
    let exited = match result {
        Ok(deadline) => wait_for_worker_exit(process, deadline).await,
        Err(error) => {
            report_failed_session(process, &error).await;
            Err(error)
        }
    };
    let closed = close_file_broker(broker).await;
    let status = exited?;
    closed?;
    // A shutdown signal sent to the process group ends both processes at once.
    if status.success() || status.signal().is_some_and(|signal| crate::termination::SHUTDOWN_SIGNALS.contains(&signal)) { Ok(()) }
    else { Err(io::Error::other(format!("network process exited with {status}"))) }
}

/// Fails what the lost session was carrying and replaces it, unless the browser closes first.
async fn restart(supervision: &Supervision, restarts: &mut Restarts, lived: Duration, storage: Option<storage::Client>,
    active: HashMap<u64, ActiveRequest<'_>>, control_sender: &Sender<Control>) -> io::Result<Option<NetworkRole>> {
    for request in active.into_values() {
        let code = if request.navigation && !request.observed_head { crate::cdp::ERR_ABORTED } else { crate::cdp::ERR_FAILED };
        let _ = request.result.try_send(Err(RequestError::Network(code).into()));
    }
    let mut delay = restarts.delay(lived);
    loop {
        let wait = delay.ok_or_else(|| io::Error::other("the network process keeps dying"))?;
        browser_log::error(format_args!("Network service crashed or was terminated, restarting service."));
        let closed = async { control_sender.closed().await; true };
        if smol::future::or(closed, async { smol::Timer::after(wait).await; false }).await { return Ok(None); }
        match supervision.replace(storage.clone()).await {
            Ok(next) => return Ok(Some(next)),
            Err(error) => browser_log::error(format_args!("Network service failed to restart: {error}")),
        }
        delay = restarts.delay(Duration::ZERO);
    }
}

fn close_inboxes(requests: &Receiver<Request>, native: &Receiver<NativeRequest>, cookie_queries: &Receiver<CookieRequest>, controls: &Receiver<Control>) {
    crate::close_inbox(requests);
    crate::close_inbox(native);
    crate::close_inbox(cookie_queries);
    crate::close_inbox(controls);
}

async fn close_store(store: Option<BrowserStore>, deadline: Instant) -> io::Result<()> {
    let Some(mut store) = store else { return Ok(()) };
    let timeout = async { smol::Timer::at(deadline).await; Err(io::Error::new(io::ErrorKind::TimedOut, "cookie profile close timed out")) };
    smol::future::or(store.close(), timeout).await
}

fn peer_closed(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::BrokenPipe | io::ErrorKind::UnexpectedEof
        | io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted)
}

async fn report_failed_session(process: services::ProcessGuard, error: &io::Error) {
    let exit = if peer_closed(error) {
        wait_for_worker_exit(process, Instant::now() + EXIT_REPORT_GRACE).await.ok()
    } else {
        let _ = smol::unblock(move || process.terminate()).await;
        None
    };
    match exit.filter(|status| !status.success()) {
        Some(status) => browser_log::error(format_args!("Network service crashed or was terminated ({status}), not restarting service.")),
        None if error.kind() == io::ErrorKind::Interrupted => (),
        None => browser_log::error(format_args!("Network service session failed: {error}")),
    }
}

enum Event {
    Requested(Result<Request, smol::channel::RecvError>),
    Native(Result<NativeRequest, smol::channel::RecvError>),
    CookieQuery(Result<CookieRequest, smol::channel::RecvError>),
    CancelNative(u64),
    Shutdown,
    Peer(io::Result<Option<ServerMessage>>),
    Cancel(u64),
    Control(Control),
    Persist(io::Result<()>),
}

async fn dispatch<'trace>(socket: &Socket, requests: &Receiver<Request>, native: &Receiver<NativeRequest>, cookie_queries: &Receiver<CookieRequest>,
    controls: &Receiver<Control>, control_sender: &Sender<Control>, replies: Receiver<io::Result<Option<ServerMessage>>>,
    sequence: &mut u64, pid: u32, diagnostics: &'trace OnceLock<Collector>, store: Option<&BrowserStore>,
    active: &mut HashMap<u64, ActiveRequest<'trace>>, management_pending: &mut HashMap<u64, PendingCookieManagement>,
    deadline: &OnceCell<Instant>) -> io::Result<Instant> {
    let mut documents = HashMap::<u64, BrowserNative>::new();
    let mut native_cookies = false;
    let mut navigations = HashMap::<u64, BrowserNavigation>::new();
    let mut persistence: Option<std::pin::Pin<Box<dyn Future<Output = io::Result<()>> + '_>>> = None;
    let manager = if store.is_some() {
        let cancelled = async {
            control_sender.closed().await;
            Err(startup_cancelled())
        };
        Some(smol::future::or(socket.bind_cookie_manager(), cancelled).await?)
    } else { None };
    let mut cookie_sequence = 0u64;
    let mut cookie_reply_sequence = 0u64;
    let mut cookie_pending: HashMap<u64, Sender<io::Result<Vec<profile_cookies::CanonicalCookie>>>> = HashMap::new();
    let mut management_id = 0u64;
    let mut shutdown_deadline = None;
    loop {
        if let Some(deadline) = shutdown_deadline && management_pending.is_empty() && persistence.is_none() {
            socket.close_writes()?;
            let drain = async {
                while replies.recv().await.map_err(|_| service_closed())??.is_some() {}
                Ok(deadline)
            };
            let timeout = async {
                smol::Timer::at(deadline).await;
                Err(io::Error::new(io::ErrorKind::TimedOut, "the network process did not close its socket"))
            };
            return smol::future::or(drain, timeout).await;
        }
        let queued = async {
            if shutdown_deadline.is_none() && active.len() + documents.len() < MAX_ACTIVE_REQUESTS {
                smol::future::or(async { Event::Requested(requests.recv().await) }, async { Event::Native(native.recv().await) }).await
            }
            else { std::future::pending().await }
        };
        let reply = async { Event::Peer(replies.recv().await.unwrap_or_else(|_| Err(service_closed()))) };
        let control = async {
            if let Some(deadline) = shutdown_deadline {
                smol::Timer::at(deadline).await;
                return Event::Shutdown;
            }
            if let Ok(control) = controls.recv().await { Event::Control(control) }
            else { Event::Shutdown }
        };
        let cancel = async {
            let mut waits: Vec<_> = active.iter().filter(|(_, request)| !request.cancelled)
                .map(|(&id, request)| (Event::Cancel(id), Box::pin(request.result.closed()) as std::pin::Pin<Box<dyn Future<Output = ()>>>))
                .chain(documents.iter().filter(|(_, doc)| !doc.loader_closed).map(|(&id, doc)| (Event::CancelNative(id), Box::pin(doc.result.closed()) as std::pin::Pin<Box<dyn Future<Output = ()>>>))).collect();
            std::future::poll_fn(|cx| {
                for index in 0..waits.len() {
                    if waits[index].1.as_mut().poll(cx).is_ready() { return Poll::Ready(waits.swap_remove(index).0); }
                }
                Poll::Pending
            }).await
        };
        let persist = async {
            match &mut persistence { Some(future) => Event::Persist(future.as_mut().await), None => std::future::pending().await }
        };
        let cookies = async {
            if shutdown_deadline.is_none() && cookie_pending.len() + management_pending.len() < MAX_ACTIVE_REQUESTS {
                Event::CookieQuery(cookie_queries.recv().await)
            }
            else { std::future::pending().await }
        };
        match smol::future::or(cancel, smol::future::or(control, smol::future::or(reply, smol::future::or(persist, smol::future::or(cookies, queued))))).await {
            Event::Persist(result) => { persistence = None; result?; }
            Event::Shutdown | Event::Requested(Err(_)) | Event::Native(Err(_)) | Event::CookieQuery(Err(_)) => {
                if shutdown_deadline.replace(*deadline.get_or_init(|| Instant::now() + SHUTDOWN_TIMEOUT)).is_some() {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "cookie persistence did not finish"));
                }
            }
            Event::CookieQuery(Ok(CookieRequest::Manage { operation, result })) => {
                if result.is_closed() { continue; }
                management_id = management_id.checked_add(1).ok_or_else(|| protocol("cookie management sequence exhausted"))?;
                management_pending.insert(management_id, PendingCookieManagement { result, rows: ManagementRows::default() });
                socket.send(&ClientMessage::ManageCookies { id: management_id, operation }).await?;
            }
            Event::CookieQuery(Ok(CookieRequest::Query(query))) => {
                if query.result.is_closed() { continue; }
                let manager = manager.ok_or_else(|| protocol("network cookie owner is not active"))?;
                use crate::network_role::native_service::cookie_list::{CookieListOptions, request};
                let options = CookieListOptions { exclude_http_only: false, update_access_time: false, return_excluded: false,
                    context: query.context, schemeful_context: query.context };
                let id = cookie_sequence.checked_add(1).ok_or_else(|| protocol("cookie query sequence exhausted"))?;
                let payload = request(&query.url, &options, query.partition.as_ref(), id)?;
                socket.send_cookie_query(manager, cookie_sequence, &payload).await?;
                cookie_sequence = id;
                cookie_pending.insert(id, query.result);
            }
            Event::Requested(Ok(Request { url, mut parameters, notices, result, document_capture })) => {
                if result.is_closed() { continue; }
                if store.is_some() && matches!(&parameters,
                    RequestParameters::Resource { cookie_policy: None, .. } | RequestParameters::StreamedResource { cookie_policy: None, .. }
                    | RequestParameters::ResourceUpload { cookie_policy: None, .. }) {
                    let error = io::Error::new(io::ErrorKind::PermissionDenied, "resource cookie policy is required for network ownership");
                    let _ = result.try_send(Err(error.into()));
                    continue;
                }
                if store.is_some() && let RequestParameters::Document { fields, .. } = &mut parameters { fields.use_cookie_owner(); }
                *sequence = sequence.checked_add(1).ok_or_else(|| io::Error::other("network request IDs exhausted"))?;
                let id = *sequence;
                let navigation = matches!(&parameters, RequestParameters::Document { .. });
                let waits_for_decision = parameters.waits_for_head_decision();
                let expects_cookie_snapshot = store.is_some() && matches!(&parameters,
                    RequestParameters::Document { fields, .. }
                    | RequestParameters::Resource { fields, cookie_policy: Some(ResourceCookies::Include(_)), .. }
                    if fields.cookie_expectation().is_some());
                let upload = matches!(&parameters, RequestParameters::ResourceUpload { .. }).then_some(false);
                let download = if parameters.has_stream_credit() { DownloadState::Available } else { DownloadState::Unsupported };
                let response = InboundResponse::for_request(&parameters);
                let trace = diagnostics.get();
                if let Some(collector) = trace { browser_mark(collector, id, "browser.request_submitted"); }
                let native = match (&parameters, socket.document_context()) {
                    (RequestParameters::Document { fields, transfer, capture_cache_body }, Some(context)) => fields.factory_payload(&url, context, *transfer)
                        .map(|payload| (payload, crate::network_role::DocumentCompanion { id, transfer: *transfer,
                            capture_cache_body: *capture_cache_body, cookie_line: fields.cookie_line().to_vec(), cookie_owner: store.is_some(),
                            cookie_expectation: fields.cookie_expectation(), trace: trace.is_some() })),
                    _ => None,
                };
                if let Some((payload, companion)) = native {
                    let (loader, client) = socket.start_document_with_companion(&payload, Some(companion)).await?;
                    navigations.insert(loader, BrowserNavigation::new(id, loader, client, url));
                } else {
                    socket.send(&ClientMessage::Fetch { id, url, parameters, trace: trace.is_some() }).await?;
                }
                active.insert(id, ActiveRequest { notices, result, response, cancelled: false,
                    waits_for_decision, navigation, download, document_capture, trace, native_info: None, cookie_snapshot_changed: false, expects_cookie_snapshot, observed_head: false, upload });
            }
            Event::Native(Ok(request)) => {
                if store.is_some() { return Err(protocol("standalone native cookie observer conflicts with owner")); }
                if request.result.is_closed() { continue; }
                if !native_cookies {
                    socket.send(&ClientMessage::SubscribeNativeCookies).await?;
                    native_cookies = true;
                }
                let (loader, client) = socket.start_document_payload(&request.payload).await?;
                documents.insert(loader, BrowserNative::new(loader, client, request.target, request.notices, request.result, true));
            }
            Event::CancelNative(loader) => {
                documents.get_mut(&loader).expect("active native request").cancel(socket).await?;
            }
            Event::Control(Control::NativeFollow { loader }) => {
                if let Some(doc) = documents.get_mut(&loader) && !doc.loader_closed { doc.follow(socket).await?; }
            }
            Event::Cancel(id) => {
                let request = active.get_mut(&id).expect("only active requests can be cancelled");
                request.cancelled = true;
                request.response = InboundResponse::default();
                request.mark(id, "browser.cancel_requested");
                socket.send(&ClientMessage::Cancel { id }).await?;
                if let Some(navigation) = navigations.values_mut().find(|navigation| navigation.id == id)
                    && navigation.has_pending_credit() { navigation.acknowledge(socket).await?; }
            }
            Event::Control(Control::Decide { id, action }) => {
                if let Some(request) = active.get_mut(&id) && request.waits_for_decision && !request.cancelled {
                    request.waits_for_decision = false;
                    socket.send(&ClientMessage::Decide { id, action }).await?;
                }
            }
            Event::Control(Control::DownloadCredit { id }) => {
                if let Some(request) = active.get_mut(&id) && !request.cancelled {
                    if request.download != DownloadState::WaitingForCredit { return Err(protocol("unexpected stream credit")); }
                    request.download = DownloadState::Streaming;
                    if let Some(navigation) = navigations.values_mut().find(|navigation| navigation.id == id) {
                        navigation.acknowledge(socket).await?;
                    } else { socket.send(&ClientMessage::DownloadCredit { id }).await?; }
                }
            }
            Event::Control(Control::UploadData { id, chunk }) => {
                if let Some(request) = active.get_mut(&id) && !request.cancelled {
                    if request.upload != Some(true) { return Err(protocol("unexpected upload data")); }
                    request.upload = if chunk.as_ref().is_ok_and(|bytes| !bytes.is_empty()) { Some(false) } else { None };
                    socket.send(&ClientMessage::UploadData { id, chunk }).await?;
                }
            }
            Event::Peer(reply) => {
                let mut message = reply?.ok_or_else(service_closed)?;
                if let ServerMessage::Native(parcel) = message {
                    let route = match &*parcel {
                        InboundParcel::Closed(close) => close.sublink,
                        InboundParcel::ClientNotification(parcel, _) => parcel.sublink,
                        InboundParcel::DocumentResponse(pipe) => pipe.routing.sublink,
                        _ => return Err(protocol("unexpected native browser message")),
                    };
                    if Some(route) == manager {
                        let InboundParcel::ClientNotification(parcel, bytes) = *parcel else { return Err(protocol("unexpected CookieManager closure")); };
                        if parcel.parcel_sequence != cookie_reply_sequence { return Err(protocol("unexpected CookieManager response sequence")); }
                        cookie_reply_sequence = cookie_reply_sequence.checked_add(1).ok_or_else(|| protocol("cookie response sequence exhausted"))?;
                        if bytes.len() < 32 { return Err(protocol("short CookieManager response")); }
                        let id = u64::from_le_bytes(bytes[24..32].try_into().unwrap());
                        let result = cookie_pending.remove(&id).ok_or_else(|| protocol("unknown cookie response"))?;
                        let cookies = crate::network_role::native_service::cookie_list::response_cookies(&bytes, id)?;
                        let _ = result.try_send(Ok(cookies));
                        continue;
                    }
                    if let Some((&loader, navigation)) = navigations.iter_mut().find(|(_, navigation)| navigation.contains(route)) {
                        let id = navigation.id;
                        let request = active.get_mut(&id);
                        let hold_credit = request.as_ref().is_some_and(|request| request.download == DownloadState::Streaming && !request.cancelled);
                        let event = navigation.accept(socket, *parcel, hold_credit).await?;
                        message = match event {
                            NavigationParcel::Head(metadata, redirect) => {
                                let request = request.ok_or_else(|| protocol("native head without active navigation"))?;
                                request.mark(id, if redirect { "browser.native_redirect" } else { "browser.native_response_head" });
                                let info = request.native_info.take().ok_or_else(|| protocol("missing native response information"))?;
                                ServerMessage::Head { id, response: native_transport_head(metadata, info)? }
                            }
                            NavigationParcel::Body(bytes) => {
                                if let Some(request) = request && navigation.first_body() { request.mark(id, "browser.native_body_read"); }
                                if hold_credit { ServerMessage::DownloadData { id, bytes } } else { ServerMessage::Data { id, bytes } }
                            }
                            NavigationParcel::Complete => continue,
                            NavigationParcel::Closed(done) => {
                                if !done { continue; }
                                let navigation = navigations.remove(&loader).expect("completed navigation");
                                let (error, total) = navigation.terminal();
                                navigation.finish(socket).await?;
                                if error == 0 { ServerMessage::Finished { id, encoded_length: usize::try_from(total).map_err(|_| protocol("native encoded length overflow"))? } }
                                else if error == crate::cdp::ERR_ABORTED && request.as_ref().is_some_and(|request| request.cancelled) { ServerMessage::Cancelled { id } }
                                else { ServerMessage::Failed { id, code: error } }
                            }
                        };
                    } else {
                    let document = documents.values_mut().find(|doc| doc.contains(route)).ok_or_else(|| protocol("unknown native document route"))?;
                    if document.accept(socket, *parcel).await? {
                        let loader = document.loader;
                        documents.remove(&loader).expect("completed native request").finish(socket).await?;
                    }
                    continue;
                    }
                }
                if let ServerMessage::CookiePersist { sequence, changes } = message {
                    let store = store.ok_or_else(|| protocol("unsolicited cookie persistence request"))?;
                    if persistence.is_some() { return Err(protocol("concurrent cookie persistence request")); }
                    persistence = Some(Box::pin(store.apply(socket, sequence, changes)));
                    continue;
                }
                if let ServerMessage::ManagedCookies { id, reply } = message {
                    let pending = management_pending.remove(&id).ok_or_else(|| protocol("unknown cookie management response"))?;
                    let reply = pending.rows.finish(reply)?.ok_or_else(|| io::Error::other("cookie management failed"));
                    let _ = pending.result.try_send(reply);
                    continue;
                }
                if let ServerMessage::ManagedCookieChunk { id, rows } = message {
                    let pending = management_pending.get_mut(&id).ok_or_else(|| protocol("unknown cookie management chunk"))?;
                    pending.rows.append(rows)?;
                    continue;
                }
                if let ServerMessage::CookieSnapshotChanged { id } = message {
                    let request = active.get_mut(&id).ok_or_else(|| protocol("unknown cookie snapshot request"))?;
                    if !request.expects_cookie_snapshot || request.cookie_snapshot_changed || request.native_info.is_some() || request.observed_head {
                        return Err(protocol("unexpected cookie snapshot change"));
                    }
                    request.cookie_snapshot_changed = true;
                    continue;
                }
                if let ServerMessage::NativeCookies { loader, target, values } = message {
                    documents.get_mut(&loader).ok_or_else(|| protocol("unknown native cookie observation route"))?.observe_cookies(loader, &target, values)?;
                    continue;
                }
                if let ServerMessage::NativeResponseInfo { id, delivery, empty_body, auth_preferences, filtered_headers } = message {
                    let request = active.get_mut(&id).ok_or_else(|| protocol("unknown native response information"))?;
                    if request.cookie_snapshot_changed || request.native_info.replace(NativeResponseInfo { delivery, empty_body, auth_preferences, filtered_headers }).is_some() {
                        return Err(protocol("duplicate native response information"));
                    }
                    continue;
                }
                let id = message.id();
                let request = active.get_mut(&id).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "wrong network request ID"))?;
                if matches!(message, ServerMessage::Failed { code: crate::network_role::ERR_COOKIE_SNAPSHOT_CHANGED, .. }) {
                    return Err(protocol("unmarked cookie snapshot failure"));
                }
                if request.cookie_snapshot_changed && !matches!(message, ServerMessage::Trace { .. } | ServerMessage::Failed { code: crate::cdp::ERR_ABORTED, .. })
                    && !(request.cancelled && matches!(message, ServerMessage::Cancelled { .. })) {
                    return Err(protocol("invalid cookie snapshot completion"));
                }
                if request.cookie_snapshot_changed && matches!(message, ServerMessage::Failed { code: crate::cdp::ERR_ABORTED, .. }) {
                    message = ServerMessage::Failed { id, code: crate::network_role::ERR_COOKIE_SNAPSHOT_CHANGED };
                }
                if let ServerMessage::Trace { phase, stamp, .. } = message {
                    let collector = request.trace.ok_or_else(|| protocol("unsolicited network trace"))?;
                    stamp.record(collector, pid, id, phase.name());
                    continue;
                }
                if request.cancelled {
                    if matches!(message, ServerMessage::Finished { .. } | ServerMessage::Failed { .. } | ServerMessage::Cancelled { .. }) {
                        request.mark(id, "browser.request_ended");
                        active.remove(&id);
                    }
                    continue;
                }
                if let ServerMessage::UploadNeeded { .. } = message {
                    if request.upload != Some(false) { return Err(protocol("unexpected upload request")); }
                    request.upload = Some(true);
                    request.notify(Notice::UploadNeeded { id })?;
                    continue;
                }
                if let ServerMessage::DownloadData { bytes, .. } = message {
                    if request.waits_for_decision || request.download != DownloadState::Streaming || bytes.is_empty() || bytes.len() > BODY_FRAME {
                        return Err(protocol("unexpected streamed body data"));
                    }
                    request.download = DownloadState::WaitingForCredit;
                    request.notify(Notice::DownloadData { id, bytes })?;
                    continue;
                }
                if request.download == DownloadState::WaitingForCredit
                    || (request.download == DownloadState::Streaming && matches!(message, ServerMessage::Data { .. })) {
                    return Err(protocol("unexpected response during download"));
                }
                match request.response.accept(message)? {
                    Progress::Head(response) => {
                        request.observed_head = true;
                        if matches!(response.delivery, BodyDelivery::Download | BodyDelivery::Resource) {
                            if request.download != DownloadState::Available { return Err(protocol("unexpected streaming response head")); }
                            request.download = DownloadState::Streaming;
                        }
                        request.mark(id, "browser.response_head");
                        request.notify(Notice::Head { response, decision_id: request.waits_for_decision.then_some(id) })?;
                    }
                    Progress::Body => (),
                    Progress::DocumentData(length) => {
                        if request.waits_for_decision { return Err(protocol("document data precedes its head decision")); }
                        if let Some(capture) = &request.document_capture {
                            capture.receive_chunk(request.response.document_tail(length), monotonic_timestamp());
                        }
                    }
                    Progress::Complete(Err(ProcessFailure { error: RequestError::Cancelled, .. })) => {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, "the network role cancelled without a request"));
                    }
                    Progress::Complete(result) => {
                        let request = active.remove(&id).expect("the completed request was active");
                        request.mark(id, "browser.request_ended");
                        let _ = request.result.try_send(result);
                    }
                }
            }
        }
    }
}

impl ActiveRequest<'_> {
    fn mark(&self, id: u64, name: &str) {
        if let Some(collector) = self.trace { browser_mark(collector, id, name); }
    }

    fn notify(&self, notice: Notice) -> io::Result<()> {
        if matches!(self.notices.try_send(notice), Err(smol::channel::TrySendError::Full(_))) {
            return Err(protocol("the request notice queue is full"));
        }
        Ok(())
    }
}

fn native_transport_head(metadata: DocumentResponseMetadata, info: NativeResponseInfo) -> io::Result<TransportHead> {
    let mut headers: Vec<_> = metadata.headers.header_lines().into_iter().map(|(name, value)| (name.to_vec(), value.to_vec())).collect();
    let mut previous = None;
    for (index, name, value) in info.filtered_headers {
        if !http1::response_headers::is_cookie_response_header(&name) || index > headers.len() || previous.is_some_and(|prior| index <= prior) {
            return Err(protocol("invalid filtered native response header"));
        }
        headers.insert(index, (name, value));
        previous = Some(index);
    }
    let version = metadata.headers.version();
    let protocol_name = metadata.alpn_negotiated_protocol.unwrap_or_else(|| format!("http/{}.{}", version.major, version.minor));
    let status_text = if protocol_name == "h2" { String::new() } else {
        String::from_utf8_lossy(metadata.headers.status_line().splitn(3, |byte| *byte == b' ').nth(2).unwrap_or_default()).into_owned()
    };
    let (verified_chain, tls, certificate_transparency) = match metadata.tls {
        Some(tls) => {
            let version = match (tls.connection_status >> 20) & 7 {
                5 => 0x0303,
                6 => 0x0304,
                _ => return Err(protocol("unsupported native TLS version")),
            };
            (tls.verified_chain, Some(crate::network_role::TlsParameters { version, suite: tls.connection_status as u16 }),
                Some(crate::network_role::ReportedCt(tls.certificate_transparency)))
        }
        None => (None, None, None),
    };
    Ok(TransportHead { head: crate::network_role::NetworkHead { status: metadata.headers.response_code(), status_text,
        protocol: protocol_name, mime_type: metadata.mime_type, headers, verified_chain, tls },
        delivery: info.delivery, empty_body: info.empty_body, auth_preferences: info.auth_preferences, certificate_transparency })
}

fn protocol(message: &'static str) -> io::Error { io::Error::new(io::ErrorKind::InvalidData, message) }

fn service_closed() -> io::Error { io::Error::new(io::ErrorKind::BrokenPipe, "the network document service closed") }

fn cookie_management_unacknowledged(kind: io::ErrorKind) -> io::Error {
    io::Error::new(kind, "cookie management was not acknowledged")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cdp, navigation_request_info};
    use crate::test_support::{RelayMode, fixture_tls, spawn_relay};
    use crate::network_role::{NetworkRole, RequestFields, RequestParameters};
    use std::io::Write as _;
    use std::process::Command;
    use std::time::Duration;

    #[test]
    fn a_network_process_that_keeps_dying_is_replaced_more_slowly_and_then_left_dead() {
        let mut restarts = Restarts::default();
        let mut delays = std::iter::from_fn(|| restarts.delay(Duration::ZERO)).take(100).collect::<Vec<_>>();
        assert_eq!(delays.len(), RESTARTS_IN_A_ROW as usize);
        assert_eq!(delays[..3], [Duration::ZERO, RESTART_BACKOFF, RESTART_BACKOFF * 2]);
        assert_eq!(delays.pop(), Some(MAX_RESTART_BACKOFF));
        assert_eq!(restarts.delay(SETTLED_SESSION), Some(Duration::ZERO), "a session that stayed up starts the count again");
    }

    #[test]
    fn native_head_restores_filtered_headers_in_their_original_order() {
        let metadata = || DocumentResponseMetadata {
            headers: http1::response_headers::HttpResponseHeaders::from_mojo(b"HTTP/1.1 200 Fine\0a:1\0b:2\0\0").unwrap(),
            mime_type: "text/plain".into(), charset: String::new(), content_length: None, encoded_data_length: None,
            alpn_negotiated_protocol: None, tls: None,
        };
        let info = || NativeResponseInfo { delivery: BodyDelivery::Buffered, empty_body: false, auth_preferences: None,
            filtered_headers: vec![(1, b"Set-Cookie".to_vec(), b"a=b".to_vec()), (3, b"Clear-Site-Data".to_vec(), b"\"cookies\"".to_vec())] };
        let head = native_transport_head(metadata(), info()).unwrap();
        assert_eq!(head.head.headers.iter().map(|(name, _)| name.as_slice()).collect::<Vec<_>>(),
            [b"a".as_slice(), b"Set-Cookie", b"b", b"Clear-Site-Data"]);
        assert_eq!(head.head.status_text, "Fine");
        let mut invalid = info();
        invalid.filtered_headers[0].1 = b"Content-Type".to_vec();
        assert!(native_transport_head(metadata(), invalid).is_err());
    }

    #[test]
    fn native_download_credit_does_not_block_a_sibling_and_cancel_retires_the_pipe() {
        let mut response = b"HTTP/1.1 200 OK\r\nContent-Disposition: attachment; filename=x\r\nContent-Length: 262144\r\nConnection: close\r\n\r\n".to_vec();
        response.extend(std::iter::repeat_n(b'x', 262144));
        let held = RelayMode::Replay { response, hold_open: true };
        let sibling = RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec() };
        let mut relay = spawn_relay(RelayMode::Concurrent(vec![held, sibling]));
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--ignored", "--exact", "network_role::document_lifetime_tests::native_child", "--nocapture"])
            .env("MANGANESE_RESOURCE_TEST_RELAY", relay.address().to_string());
        let network = NetworkRole::spawn_with_trust_anchor(command, crate::test_support::ROOT).unwrap();
        let executor = smol::LocalExecutor::new();
        smol::block_on(executor.run(smol::future::or(async {
            let (documents, worker) = ProcessDocuments::start(&executor, network, Arc::default());
            let url = "http://forms.test/download";
            let fields = || RequestFields::from_info(navigation_request_info(url), documents.headers.as_ref());
            let (chunks, observed) = smol::channel::bounded(1);
            let (release, blocked) = smol::channel::bounded::<()>(1);
            let request = documents.request_with_body(url, RequestParameters::Document { fields: fields(),
                transfer: crate::network_role::DocumentTransfer::Navigation, capture_cache_body: false }, None,
                |head| async move { assert_eq!(head.delivery, BodyDelivery::Download); Ok(HeadAction::Read) }, |bytes| {
                    let chunks = chunks.clone();
                    let blocked = blocked.clone();
                    async move { chunks.send(bytes).await.unwrap(); let _ = blocked.recv().await; Ok(()) }
                });
            let mut request = Box::pin(request);
            let bytes = smol::future::or(async { observed.recv().await.unwrap() }, async {
                let result = request.as_mut().await;
                panic!("download ended before its sink blocked: {:?}", result.err().map(|failure| failure.error));
            }).await;
            assert!(!bytes.is_empty() && bytes.len() <= BODY_FRAME && bytes.iter().all(|&byte| byte == b'x'));
            let next = documents.request(url, RequestParameters::Document { fields: fields(),
                transfer: crate::network_role::DocumentTransfer::Navigation, capture_cache_body: false }, |_| Ok(HeadAction::Read));
            let result = smol::future::or(next, async {
                let result = request.as_mut().await;
                panic!("blocked download ended during sibling: {:?}", result.err().map(|failure| failure.error));
            }).await.unwrap();
            assert_eq!(result.response.body, b"ok");
            assert!(observed.try_recv().is_err());
            drop(request);
            drop(release);
            documents.close();
            worker.await.unwrap();
        }, async { smol::Timer::after(Duration::from_secs(15)).await; panic!("native download did not drain"); })));
        relay.stop_and_join();
    }

    #[test]
    #[ignore = "runs only as the child network role"]
    fn resource_stream_child() {
        let relay = std::env::var("MANGANESE_RESOURCE_TEST_RELAY").unwrap().parse().unwrap();
        crate::network_role::serve(relay, fixture_tls()).unwrap();
    }

    fn role(address: std::net::SocketAddr) -> NetworkRole {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--ignored", "--exact", "process_documents::tests::resource_stream_child", "--nocapture"])
            .env("MANGANESE_RESOURCE_TEST_RELAY", address.to_string());
        NetworkRole::spawn(command).unwrap()
    }

    #[test]
    fn a_killed_network_process_is_replaced_despite_a_failed_attempt_and_keeps_serving_the_browser_storage() {
        let root = std::env::temp_dir().canonicalize().unwrap().join(format!("replaced-network-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let mut relay = spawn_relay(RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec() });
        let address = relay.address();
        let launched = Arc::new(std::sync::Mutex::new(Vec::new()));
        let processes = Arc::clone(&launched);
        let attempts = std::sync::atomic::AtomicUsize::new(0);
        let mut network = NetworkRole::supervised(move || {
            if attempts.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 1 { return Err(io::ErrorKind::BrokenPipe.into()); }
            let role = role(address);
            processes.lock().unwrap().push(role.pid());
            Ok(role)
        }).unwrap();
        let disk = network.disk_cache(&root).unwrap();
        let downloads = network.downloads(&root).unwrap();
        disk.write("kept", b"metadata", b"body").unwrap();
        let executor = smol::LocalExecutor::new();
        smol::block_on(executor.run(async {
            let (documents, worker) = ProcessDocuments::start(&executor, network, Arc::default());
            let first = launched.lock().unwrap()[0];
            // SAFETY: kill takes no pointer, and the child cannot be reaped before this runs.
            assert_eq!(unsafe { libc::kill(first as libc::pid_t, libc::SIGKILL) }, 0);
            smol::future::or(async {
                while launched.lock().unwrap().len() < 2 { smol::Timer::after(Duration::from_millis(10)).await; }
            }, async {
                smol::Timer::after(Duration::from_secs(10)).await;
                panic!("no replacement network process");
            }).await;
            let url = "http://forms.test/";
            let response = documents.request(url, parameters(url), |_| Ok(HeadAction::Finish)).await.unwrap();
            assert_eq!(response.response.status, 200);
            assert_eq!(disk.read("kept").unwrap().expect("the entry written before the kill").body, b"body");
            downloads.open().unwrap().create("after").unwrap().write_all(b"after").unwrap();
            assert_eq!(std::fs::read(root.join("after")).unwrap(), b"after");
            documents.close();
            worker.await.unwrap();
        }));
        relay.stop_and_join();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[ignore = "runs only as the stalled child network role"]
    fn socket_eof_without_process_exit_child() {
        use std::io::Read;
        let gate = std::env::var("MANGANESE_TEST_EXIT_GATE").unwrap();
        let mut gate = std::net::TcpStream::connect(gate).unwrap();
        let mut control = services::Channel::attach_stdin().unwrap();
        assert!(control.receive().unwrap().is_none());
        control.into_stream().shutdown(std::net::Shutdown::Both).unwrap();
        assert_eq!(gate.read(&mut [0]).unwrap(), 0);
    }

    #[test]
    fn the_shutdown_deadline_covers_process_exit_after_socket_eof() {
        let executor = smol::LocalExecutor::new();
        smol::block_on(executor.run(async {
            let address = std::net::SocketAddr::from(([127, 0, 0, 1], 0));
            let listener = smol::net::TcpListener::bind(address).await.unwrap();
            let mut command = Command::new(std::env::current_exe().unwrap());
            command.args(["--ignored", "--exact", "process_documents::tests::socket_eof_without_process_exit_child"])
                .env("MANGANESE_TEST_EXIT_GATE", listener.local_addr().unwrap().to_string());
            let role = NetworkRole::spawn(command).unwrap();
            let pid = role.pid();
            let (gate, _) = smol::future::or(listener.accept(), async {
                smol::Timer::after(Duration::from_secs(3)).await;
                Err(io::ErrorKind::TimedOut.into())
            }).await.unwrap();
            let (documents, mut worker) = ProcessDocuments::start(&executor, role, Arc::default());
            documents.close();
            let result = smol::future::or(async { Some((&mut worker).await) }, async {
                smol::Timer::after(SHUTDOWN_TIMEOUT + Duration::from_secs(2)).await;
                None
            }).await;
            drop(gate);
            let Some(result) = result else {
                let _ = worker.await;
                panic!("the browser waited for the worker after the shutdown deadline");
            };
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
            assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists(), "worker was not reaped");
        }));
    }

    #[test]
    #[ignore = "runs only as the child that stops reading the network channel"]
    fn blocked_control_write_child() {
        use std::io::{Read, Write};
        let gate = std::env::var("MANGANESE_TEST_EXIT_GATE").unwrap();
        let mut gate = std::net::TcpStream::connect(gate).unwrap();
        let mut control = services::Channel::attach_stdin().unwrap().into_stream();
        let mut length = [0; 4];
        control.read_exact(&mut length).unwrap();
        assert!(services::decode_length(length).unwrap() >= 4 * 1024 * 1024);
        gate.write_all(b"F").unwrap();
        assert_eq!(gate.read(&mut [0]).unwrap(), 0);
    }

    #[test]
    fn shutdown_interrupts_a_blocked_control_write() {
        use smol::io::AsyncReadExt;
        let executor = smol::LocalExecutor::new();
        smol::block_on(executor.run(async {
            let listener = smol::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut command = Command::new(std::env::current_exe().unwrap());
            command.args(["--ignored", "--exact", "process_documents::tests::blocked_control_write_child"])
                .env("MANGANESE_TEST_EXIT_GATE", listener.local_addr().unwrap().to_string());
            let role = NetworkRole::spawn(command).unwrap();
            let pid = role.pid();
            let (documents, worker) = ProcessDocuments::start(&executor, role, Arc::default());
            let url = "http://forms.test/".to_owned() + &"a".repeat(4 * 1024 * 1024);
            let mut request = std::pin::pin!(documents.request(&url, RequestParameters::Raw, |_| panic!("the child sent a response")));
            let gate = async {
                let (mut gate, _) = listener.accept().await.unwrap();
                let mut ready = [0];
                gate.read_exact(&mut ready).await.unwrap();
                assert_eq!(&ready, b"F");
                gate
            };
            let stopped_reading = smol::future::or(gate, async {
                let _ = request.as_mut().await;
                panic!("request finished before the child stopped reading");
            });
            let _gate = smol::future::or(stopped_reading, async {
                smol::Timer::after(Duration::from_secs(10)).await;
                panic!("child did not read the frame length");
            }).await;
            documents.close();
            let error = smol::future::or(worker, async {
                smol::Timer::after(SHUTDOWN_TIMEOUT + Duration::from_secs(2)).await;
                panic!("the blocked write outlived shutdown");
            }).await.unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
            assert!(matches!(request.await, Err(RequestError::Control(_))));
            assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists(), "worker was not reaped");
        }));
    }

    fn parameters(url: &str) -> RequestParameters {
        RequestParameters::StreamedResource { fields: RequestFields::from_info(navigation_request_info(url), None), pool_key: None, cookie_policy: None }
    }

    #[test]
    fn local_resource_stream_backpressures_and_reports_dropped_receiver() {
        smol::block_on(async {
            let (send, receive) = smol::channel::bounded(1);
            let cdp = Cdp::stream_resource(send);
            let mut buffered = Vec::new();
            cdp.receive_chunk(b"first", &mut buffered).await.unwrap();
            let mut next = Box::pin(cdp.receive_chunk(b"second", &mut buffered));
            assert!(smol::future::poll_once(next.as_mut()).await.is_none());
            assert_eq!(receive.recv().await.unwrap(), b"first");
            next.await.unwrap();
            assert_eq!(receive.recv().await.unwrap(), b"second");
            drop(receive);
            assert!(cdp.receive_chunk(b"next", &mut buffered).await.is_err());
            assert!(buffered.is_empty());
        });
    }

    #[test]
    fn child_streams_before_eof_and_cancel_stops_a_blocked_consumer() {
        let response = b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\nfirst".to_vec();
        let mut relay = spawn_relay(RelayMode::Replay { response, hold_open: true });
        let network = role(relay.address());
        let executor = smol::LocalExecutor::new();
        smol::block_on(executor.run(async {
            let (documents, worker) = ProcessDocuments::start(&executor, network, Arc::new(OnceLock::new()));
            let (chunks, observed) = smol::channel::bounded(1);
            let (release, blocked) = smol::channel::bounded::<()>(1);
            let url = "http://forms.test/stream";
            let request = documents.request_with_body(url, parameters(url), None, |head| async move {
                assert_eq!(head.head.status, 200);
                assert_eq!(head.delivery, BodyDelivery::Resource);
                Ok(HeadAction::Read)
            }, |bytes| {
                let chunks = chunks.clone();
                let blocked = blocked.clone();
                async move { chunks.send(bytes).await.unwrap(); let _ = blocked.recv().await; Ok(()) }
            });
            let mut request = Box::pin(request);
            let seen = smol::future::or(async { observed.recv().await.unwrap() }, async {
                let outcome = request.as_mut().await;
                panic!("stream finished before the held body: {:?}", outcome.err().map(|failure| failure.error));
            });
            let bytes = smol::future::or(seen, async { smol::Timer::after(Duration::from_secs(10)).await; panic!("held stream did not deliver data") }).await;
            assert_eq!(bytes, b"first");
            drop(request);
            drop(release);
            drop(observed);
            documents.close();
            worker.await.unwrap();
        }));
        relay.stop_and_join();
    }

    #[test]
    fn child_head_decision_can_finish_or_reject_without_delivering_body() {
        for accepted in [HeadAction::Finish, HeadAction::Reject] {
            let response = b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\nConnection: close\r\n\r\nfirst".to_vec();
            let mut relay = spawn_relay(RelayMode::Replay { response, hold_open: true });
            let network = role(relay.address());
            let executor = smol::LocalExecutor::new();
            smol::block_on(executor.run(async {
                let (documents, worker) = ProcessDocuments::start(&executor, network, Arc::new(OnceLock::new()));
                let url = "http://forms.test/stream";
                let outcome = documents.request_with_body(url, parameters(url), None, |_| async move { Ok(accepted) }, |_| async {
                    panic!("a denied body was delivered")
                }).await;
                match accepted {
                    HeadAction::Finish => assert!(outcome.ok().expect("the head-only request succeeds").response.body.is_empty()),
                    HeadAction::Reject => assert!(outcome.is_err()),
                    HeadAction::Read | HeadAction::ReadAvailable => unreachable!(),
                }
                documents.close();
                worker.await.unwrap();
            }));
            relay.stop_and_join();
        }
    }
    #[test]
    fn child_keeps_encoded_resource_bytes_and_completes_on_eof() {
        let payload = b"not-decoded-gzip";
        let mut response = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Encoding: gzip\r\nConnection: close\r\n\r\n", payload.len()).into_bytes();
        response.extend_from_slice(payload);
        let mut relay = spawn_relay(RelayMode::Capture { response });
        let network = role(relay.address());
        let executor = smol::LocalExecutor::new();
        smol::block_on(executor.run(async {
            let (documents, worker) = ProcessDocuments::start(&executor, network, Arc::new(OnceLock::new()));
            let received = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            let url = "http://forms.test/encoded";
            let result = documents.request_with_body(url, parameters(url), None, |_| async { Ok(HeadAction::Read) }, |bytes| {
                received.borrow_mut().extend(bytes);
                async { Ok(()) }
            }).await.ok().expect("the stream completes");
            assert!(result.response.body.is_empty());
            assert_eq!(&*received.borrow(), payload);
            documents.close();
            worker.await.unwrap();
        }));
        relay.stop_and_join();
    }

    #[test]
    fn child_streams_verified_https_before_origin_finishes() {
        let (head_sent, _head) = smol::channel::bounded(1);
        let (release, blocked) = std::sync::mpsc::sync_channel(1);
        let origin = crate::test_support::HttpsOrigin::new(crate::test_support::OriginScript::DeferredBody {
            partial: b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhi".to_vec(),
            rest: b"bye".to_vec(), head_sent, release: blocked,
        });
        let mut relay = spawn_relay(RelayMode::Https(origin));
        let network = role(relay.address());
        let executor = smol::LocalExecutor::new();
        smol::block_on(executor.run(async {
            let (documents, worker) = ProcessDocuments::start(&executor, network, Arc::new(OnceLock::new()));
            let received = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            let release = std::cell::RefCell::new(Some(release));
            let url = "https://verified.https.test/stream";
            let result = documents.request_with_body(url, parameters(url), None, |_| async { Ok(HeadAction::Read) }, |bytes| {
                received.borrow_mut().extend(bytes);
                if let Some(release) = release.borrow_mut().take() { release.send(()).unwrap(); }
                async { Ok(()) }
            }).await.ok().expect("the HTTPS stream completes");
            assert!(result.response.body.is_empty());
            assert_eq!(&*received.borrow(), b"hibye");
            documents.close();
            worker.await.unwrap();
        }));
        relay.stop_and_join();
    }

}
