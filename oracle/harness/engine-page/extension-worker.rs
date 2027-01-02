//! An installed module owns a single service process. Only the browser can
//! register a route. Document replies follow the original channel across tabs.
use std::cell::{OnceCell, RefCell};
use std::io;
use std::num::{NonZeroU32, NonZeroU64};
use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::task::{Context, Poll};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use devtools_endpoint::endpoint::EventPublisher;
use devtools_endpoint::registry::{ActionUpdate, TabChange, TabObserver};
use smol::channel::{self, Receiver, Sender};
use smol::stream::Stream;
use smol::future::or;
use smol::{Async, Timer};
use web_protocol::{ExtensionAction, ExtensionMessage, ExtensionPayload as Payload, ExtensionScript, FromPage, ServiceState, TabEvent, ToPage, WebsiteSender, WorkerAction, WorkerEvent, WorldSlot};

use crate::child::{Role, Worker};
use crate::extensions::{ExtensionPackage, permissions::{HostGrant, HostPrompt}};
use crate::identity::PageIdentity;
use crate::packet::{ExtensionArea, StorageTurn};
use crate::storage::Storage;
use profile_local_storage::StorageKey;
use super::{MAX_QUEUED, Turn, invalid};

const IDLE: Duration = Duration::from_secs(30);
const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, Eq, PartialEq)]
struct Alarm {
    name: String,
    scheduled_ms: u64,
    period_ms: u32,
}

#[derive(Default)]
struct Alarms(Vec<Alarm>);

impl Alarms {
    fn create(&mut self, granted: bool, now: u64, name: String, delay_ms: u32, period_ms: u32) -> io::Result<()> {
        if !granted || name.is_empty() || name.len() > 512 || delay_ms < 30_000
            || (period_ms != 0 && period_ms < 30_000) { return Err(invalid()); }
        let scheduled_ms = now.checked_add(u64::from(delay_ms)).ok_or_else(invalid)?;
        let alarm = Alarm { name, scheduled_ms, period_ms };
        if let Some(entry) = self.0.iter_mut().find(|entry| entry.name == alarm.name) {
            *entry = alarm;
        } else {
            if self.0.len() >= MAX_QUEUED { return Err(invalid()); }
            self.0.push(alarm);
        }
        Ok(())
    }

    fn get(&self, granted: bool, name: &str) -> io::Result<Option<&Alarm>> {
        if !granted || name.is_empty() || name.len() > 512 { return Err(invalid()); }
        Ok(self.0.iter().find(|alarm| alarm.name == name))
    }

    fn next(&self) -> Option<u64> {
        self.0.iter().map(|alarm| alarm.scheduled_ms).min()
    }

    fn take_due(&mut self, granted: bool, now: u64) -> Option<Alarm> {
        if !granted { return None; }
        let index = self.0.iter().enumerate().filter(|(_, alarm)| alarm.scheduled_ms <= now)
            .min_by_key(|(_, alarm)| alarm.scheduled_ms)?.0;
        let fired = self.0[index].clone();
        if fired.period_ms == 0 {
            self.0.swap_remove(index);
        } else {
            let period = u64::from(fired.period_ms);
            let next = (now - fired.scheduled_ms).checked_div(period)?.checked_add(1)?
                .checked_mul(period)?.checked_add(fired.scheduled_ms);
            if let Some(next) = next { self.0[index].scheduled_ms = next; }
            else { self.0.swap_remove(index); }
        }
        Some(fired)
    }
}

fn alarm_now() -> io::Result<u64> {
    SystemTime::now().duration_since(UNIX_EPOCH).map_err(|_| invalid())?
        .as_millis().try_into().map_err(|_| invalid())
}

pub(crate) fn alarm_json(label: &str, scheduled_ms: u64, period_ms: u32) -> String {
    let mut name = String::new();
    devtools_endpoint::json::protocol_string(label, &mut name);
    if period_ms == 0 {
        format!("{{\"name\":{name},\"scheduledTime\":{scheduled_ms}}}")
    } else {
        format!("{{\"name\":{name},\"scheduledTime\":{scheduled_ms},\"periodInMinutes\":{}}}",
            f64::from(period_ms) / 60_000.)
    }
}

#[derive(Debug, Eq, PartialEq)]
enum Caller {
    Extension(Option<NonZeroU32>),
    Website(WebsiteSender),
}

struct Call {
    caller: Caller,
    json: String,
    reply: Sender<Payload>,
}

pub(super) enum WorkerAsset {
    Script(Vec<u8>),
    Wasm(Vec<u8>),
    Json(Vec<u8>),
    OptionalJson(HostGrant, Vec<u8>),
    Png(url_parser::Origin, Vec<u8>),
}

impl WorkerAsset {
    fn permitted(self, events: &EventPublisher, extension: &str) -> Option<(web_protocol::ResponseFormat, Vec<u8>)> {
        use web_protocol::ResponseFormat;
        match self {
            Self::Script(bytes) => Some((ResponseFormat::Text, bytes)),
            Self::Wasm(bytes) if events.extension_enabled(extension) => Some((ResponseFormat::Wasm, bytes)),
            Self::Png(origin, bytes) if events.granted_origin(extension, &origin) => Some((ResponseFormat::Png, bytes)),
            Self::Json(bytes) if events.extension_enabled(extension) => Some((ResponseFormat::Json, bytes)),
            Self::OptionalJson(grant, bytes) if events.extension_enabled(extension) && !grant.revoked() =>
                Some((ResponseFormat::Json, bytes)),
            Self::Png(..) | Self::Json(_) | Self::OptionalJson(..) | Self::Wasm(_) => None,
        }
    }
}

enum Delivery {
    Alarm(Alarm),
    Command { tab: NonZeroU32, window: NonZeroU32, name: String },
    Inspect(devtools_endpoint::endpoint::RendererCommand),
    ClientReply(Vec<u8>),
    Fetched { serial: NonZeroU64, asset: Option<WorkerAsset> },
    Connect { tab: Option<NonZeroU32>, name: String, port: Sender<String> },
    Port { port: Sender<String>, data: Option<String> },
    Answer { serial: NonZeroU32, json: String },
    Message(Call),
    SentHeaders { tab: NonZeroU32, details: String },
    Tab { tab: NonZeroU32, window: NonZeroU32, event: TabEvent },
    Reset,
}

#[derive(Clone)]
pub(crate) struct Route(Sender<Delivery>, Option<String>);

impl TabObserver for Route {
    fn save_command(&self, tab: NonZeroU32, window: NonZeroU32) -> bool {
        let Some(name) = &self.1 else { return false; };
        // A full queue must not hand the shortcut to another installed package.
        let _ = self.0.try_send(Delivery::Command { tab, window, name: name.clone() });
        true
    }

    fn notify(&self, tab: NonZeroU32, window: NonZeroU32, change: TabChange) {
        let event = match change {
            TabChange::Loading => TabEvent::Loading,
            TabChange::Complete => TabEvent::Complete,
            TabChange::Removed => TabEvent::Removed,
        };
        self.enqueue(Delivery::Tab { tab, window, event });
    }
}

impl Route {
    fn enqueue(&self, delivery: Delivery) {
        if let Err(channel::TrySendError::Full(_)) = self.0.try_send(delivery) {
            // Dropping a disconnect or invalidation must not preserve stale state.
            let _ = self.0.force_send(Delivery::Reset);
        }
    }
}

struct Port {
    slot: Option<WorldSlot>,
    serial: NonZeroU32,
    route: Route,
    peer: channel::WeakSender<String>,
    incoming: Pin<Box<Receiver<String>>>,
}

impl Drop for Port {
    fn drop(&mut self) {
        if let Some(port) = self.peer.upgrade() {
            self.route.enqueue(Delivery::Port { port, data: None });
        }
    }
}

struct PageCall {
    json: String,
    reply: Sender<String>,
}

#[derive(Clone, Default)]
pub(crate) struct Documents {
    pages: Rc<RefCell<Vec<Weak<Sender<PageCall>>>>>,
    window: Rc<RefCell<Weak<ClientWindow>>>,
}

pub(crate) struct ClientWindow {
    pub(crate) client: web_protocol::OffscreenClient,
    outgoing: Sender<ClientPost>,
    replies: OnceCell<Sender<ClientReply>>,
}

impl ClientWindow {
    fn post(&self, source: &str, bytes: Vec<u8>, replies: &Sender<ClientReply>) -> io::Result<()> {
        if bytes.len() > web_protocol::MAX_WORKER_MESSAGE && !self.outgoing.is_empty() {
            return Err(invalid());
        }
        // The offscreen relay has one transferable port. Its return path
        // belongs to one worker generation, even across multiple posts.
        if replies.is_closed() || !self.replies.get_or_init(|| replies.clone()).same_channel(replies) {
            return Err(invalid());
        }
        let post = ClientPost { source: source.to_owned(), bytes };
        self.outgoing.try_send(post).map_err(|_| invalid())
    }

    pub(crate) fn retired(&self) -> bool {
        self.replies.get().is_some_and(Sender::is_closed)
    }

    pub(crate) fn reply(self: &Rc<Self>, data: Vec<u8>) -> io::Result<()> {
        let reply = (Rc::downgrade(self), data);
        self.replies.get().ok_or_else(invalid)?.try_send(reply).map_err(|_| invalid())
    }
}

pub(crate) struct ClientPost {
    source: String,
    bytes: Vec<u8>,
}

type ClientReply = (Weak<ClientWindow>, Vec<u8>);

async fn client_reply(incoming: &Receiver<ClientReply>) -> Option<Delivery> {
    while let Ok((source, data)) = incoming.recv().await {
        if source.upgrade().is_some() { return Some(Delivery::ClientReply(data)); }
    }
    None
}

impl ClientPost {
    pub(crate) fn dispatch(self, page: &mut crate::browser::Page) -> io::Result<()> {
        page.deliver_client(self.source, &self.bytes)
    }
}

type Answer<'a> = Pin<Box<dyn Future<Output = Delivery> + 'a>>;

impl Documents {
    pub(crate) fn expose(&self, client: web_protocol::OffscreenClient) -> (Rc<ClientWindow>, Receiver<ClientPost>) {
        // One structured clone plus the port's release message and close.
        let (outgoing, inbox) = channel::bounded(3);
        let window = Rc::new(ClientWindow { client, outgoing, replies: OnceCell::new() });
        *self.window.borrow_mut() = Rc::downgrade(&window);
        (window, inbox)
    }

    pub(crate) fn register(&self, page: &mut Mailbox) -> Option<()> {
        let mut live = self.pages.borrow_mut();
        live.retain(|sender| sender.upgrade().is_some());
        if live.len() >= MAX_QUEUED || page.document.is_some() { return None; }
        let (sender, calls) = channel::bounded(MAX_QUEUED);
        let sender = Rc::new(sender);
        live.push(Rc::downgrade(&sender));
        page.document = Some(Document { _owner: sender, calls: Box::pin(calls), sequence: 0, waiting: Vec::new() });
        Some(())
    }

    fn broadcast(&self, number: NonZeroU32, json: String) -> impl Future<Output = (NonZeroU32, String)> + use<> {
        let (reply, value) = channel::bounded(1);
        for document in self.pages.borrow().iter().filter_map(Weak::upgrade) {
            let _ = document.try_send(PageCall { json: json.clone(), reply: reply.clone() });
        }
        let deadline = Instant::now() + TIMEOUT;
        async move {
            let text = or(async { value.recv().await.unwrap_or_default() },
                async { Timer::at(deadline).await; String::new() }).await;
            (number, text)
        }
    }
}

struct Document {
    _owner: Rc<Sender<PageCall>>,
    calls: Pin<Box<Receiver<PageCall>>>,
    sequence: u32,
    waiting: Vec<(NonZeroU32, Sender<String>)>,
}

impl Document {
    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<ExtensionMessage> {
        self.waiting.retain(|(_, reply)| !reply.is_closed());
        while let Poll::Ready(Some(call)) = self.calls.as_mut().poll_next(cx) {
            if self.waiting.len() >= MAX_QUEUED || call.reply.is_closed() { continue; }
            let Some(next) = self.sequence.checked_add(1).and_then(NonZeroU32::new) else { continue };
            self.sequence = next.get();
            self.waiting.push((next, call.reply));
            return Poll::Ready(ExtensionMessage { slot: None, serial: next, payload: Payload::Broadcast(call.json) });
        }
        Poll::Pending
    }

    fn reply(&mut self, serial: NonZeroU32, json: String) -> io::Result<()> {
        if serial.get() > self.sequence { return Err(invalid()); }
        if let Some(index) = self.waiting.iter().position(|(id, _)| *id == serial) {
            let (_, sender) = self.waiting.swap_remove(index);
            if !json.is_empty() { let _ = sender.try_send(json); }
        }
        Ok(())
    }
}

pub(crate) struct CopyRequest {
    pub(crate) slot: WorldSlot,
    pub(crate) text: String,
    pub(crate) answer: Sender<bool>,
}

#[derive(Default)]
pub(crate) struct Mailbox {
    pub(crate) copy: Option<CopyRequest>,
    pub(crate) activation: Option<Instant>,
    pub(crate) host_prompt: Option<HostPrompt>,
    document: Option<Document>,
    routes: Vec<(Option<WorldSlot>, Route, u32)>,
    external: Vec<(String, Route)>,
    last_external: u32,
    observers: Vec<Route>,
    rules: Vec<crate::extensions::HeaderRule>,
    ports: Vec<Port>,
    replies: Vec<Pin<Box<dyn Future<Output = ExtensionMessage>>>>,
}

fn request(
    route: Option<&Route>, caller: Caller, slot: Option<WorldSlot>, serial: NonZeroU32, json: String,
) -> impl Future<Output = ExtensionMessage> + use<> {
    let (reply, result) = channel::bounded(1);
    if let Some(route) = route {
        // Both an absent destination and a full queue close only this response channel.
        let _ = route.0.try_send(Delivery::Message(Call { caller, json, reply }));
    }
    async move {
        let payload = result.recv().await.unwrap_or_else(|_| Payload::Message(String::new()));
        ExtensionMessage { slot, serial, payload }
    }
}

pub(crate) struct RequestObservers {
    tab: NonZeroU32,
    routes: Vec<Route>,
    pub(crate) rules: Vec<crate::extensions::HeaderRule>,
}

impl RequestObservers {
    pub(crate) fn sent(&self, details: String) {
        if details.len() > web_protocol::MAX_WORKER_MESSAGE { return; }
        for route in &self.routes {
            // Request observation is passive. A busy listener cannot stall the network.
            let _ = route.0.try_send(Delivery::SentHeaders { tab: self.tab, details: details.clone() });
        }
    }
}

impl Mailbox {
    pub(crate) fn add_rule(&mut self, rule: crate::extensions::HeaderRule) {
        self.rules.push(rule);
    }

    pub(crate) fn watch_requests(&mut self, route: &Route) {
        self.observers.push(route.clone());
    }

    pub(crate) fn observers(&self, tab: impl FnOnce() -> io::Result<Option<NonZeroU32>>) -> io::Result<Option<RequestObservers>> {
        if self.observers.is_empty() && self.rules.is_empty() { return Ok(None); }
        Ok(tab()?.map(|tab| RequestObservers { tab, routes: self.observers.clone(), rules: self.rules.clone() }))
    }

    pub(crate) fn bind(&mut self, slot: Option<WorldSlot>, route: &Route) {
        self.routes.push((slot, route.clone(), 0));
    }

    pub(crate) fn world(&self, route: &Route) -> Option<WorldSlot> {
        self.routes.iter().find(|(_, owner, _)| owner.0.same_channel(&route.0)).and_then(|entry| entry.0)
    }

    pub(crate) fn allow_external(&mut self, package: &str, route: &Route) {
        self.external.push((package.to_owned(), route.clone()));
    }

    pub(crate) fn externally_connectable(&self) -> bool {
        !self.external.is_empty()
    }

    pub(crate) fn from_website(&mut self, message: ExtensionMessage, tab: NonZeroU32, url: &str) -> io::Result<()> {
        let ExtensionMessage { slot: None, serial, payload: Payload::Message(text) } = message else { return Err(invalid()) };
        if !self.externally_connectable() || url.len() > web_protocol::MAX_EXTENSION_URL
            || self.replies.len() >= MAX_QUEUED || serial.get() <= self.last_external
        {
            return Err(invalid());
        }
        let (id, json) = text.split_at_checked(32).ok_or_else(invalid)?;
        if json.is_empty() || !id.bytes().all(|b| (b'a'..=b'p').contains(&b)) { return Err(invalid()); }
        self.last_external = serial.get();
        let route = self.external.iter().find(|(package, _)| package == id).map(|(_, route)| route);
        let caller = Caller::Website(WebsiteSender { tab, url: url.to_owned() });
        self.replies.push(Box::pin(request(route, caller, None, serial, json.to_owned())));
        Ok(())
    }

    pub(crate) fn host_operation(&mut self, package: &Rc<ExtensionPackage>, serial: NonZeroU32,
        action: web_protocol::ExtensionHostAction, pattern: String) -> io::Result<()>
    {
        let (_, _, last) = self.routes.iter_mut().find(|entry| entry.0.is_none())
            .ok_or(io::ErrorKind::PermissionDenied)?;
        if self.replies.len() >= MAX_QUEUED || serial.get() <= *last { return Err(invalid()); }
        *last = serial.get();
        let (answer, result) = channel::bounded(1);
        if action == web_protocol::ExtensionHostAction::Request {
            if self.activation.take().is_some_and(|at| at.elapsed() < Duration::from_secs(5))
                && self.host_prompt.is_none()
            {
                self.host_prompt = package.request_host(pattern, answer);
            }
        } else {
            let _ = answer.try_send(package.host_permission(action, pattern));
        }
        self.replies.push(Box::pin(async move {
            let allowed = result.recv().await.unwrap_or(false);
            ExtensionMessage { slot: None, serial, payload: Payload::Message(allowed.to_string()) }
        }));
        Ok(())
    }

    pub(crate) fn submit(&mut self, message: ExtensionMessage, tab: Option<NonZeroU32>) -> io::Result<()> {
        let ExtensionMessage { slot, serial, payload } = message;
        let (_, route, last) = self.routes.iter_mut().find(|entry| entry.0 == slot)
            .ok_or(io::ErrorKind::PermissionDenied)?;
        match payload {
            Payload::DocumentReply(json) if slot.is_none() => {
                self.document.as_mut().ok_or_else(invalid)?.reply(serial, json)?;
            }
            Payload::Unanswered | Payload::DocumentReply(_) | Payload::Broadcast(_)
            | Payload::HostPermission { .. } | Payload::AlarmGet(_) | Payload::AlarmCreate { .. } => return Err(invalid()),
            Payload::WriteClipboard(text) => {
                let slot = slot.ok_or_else(invalid)?;
                if self.replies.len() >= MAX_QUEUED || serial.get() <= *last { return Err(invalid()); }
                *last = serial.get();
                let (answer, result) = channel::bounded(1);
                if self.copy.is_none() { self.copy = Some(CopyRequest { slot, text, answer }); }
                self.replies.push(Box::pin(async move {
                    let copied = result.recv().await.unwrap_or(false);
                    ExtensionMessage { slot: Some(slot), serial, payload: Payload::Message(copied.to_string()) }
                }));
            }
            Payload::Message(json) => {
                if self.replies.len() >= MAX_QUEUED || json.is_empty() || serial.get() <= *last {
                    return Err(invalid());
                }
                *last = serial.get();
                self.replies.push(Box::pin(request(Some(route), Caller::Extension(tab), slot, serial, json)));
            }
            Payload::Connect(name) => {
                if self.ports.len() >= MAX_QUEUED || serial.get() <= *last { return Err(invalid()); }
                *last = serial.get();
                let (port, incoming) = channel::bounded(MAX_QUEUED);
                self.ports.push(Port {
                    slot, serial, route: route.clone(), peer: port.downgrade(), incoming: Box::pin(incoming),
                });
                let _ = route.0.try_send(Delivery::Connect { tab, name, port });
            }
            Payload::Post(json) => {
                let channel = self.ports.iter().find(|p| p.slot == slot && p.serial == serial).ok_or_else(invalid)?;
                if let Some(port) = channel.peer.upgrade() {
                    route.enqueue(Delivery::Port { port, data: Some(json) });
                }
            }
            Payload::Disconnect => {
                let index = self.ports.iter().position(|p| p.slot == slot && p.serial == serial).ok_or_else(invalid)?;
                self.ports.swap_remove(index);
            }
        }
        Ok(())
    }

    pub(crate) fn poll(&mut self, cx: &mut Context<'_>) -> Poll<ExtensionMessage> {
        if let Some(document) = &mut self.document && let Poll::Ready(call) = document.poll(cx) {
            return Poll::Ready(call);
        }
        for (index, result) in self.replies.iter_mut().enumerate() {
            if let Poll::Ready(message) = result.as_mut().poll(cx) {
                drop(self.replies.swap_remove(index));
                return Poll::Ready(message);
            }
        }
        for (index, port) in self.ports.iter_mut().enumerate() {
            if let Poll::Ready(data) = port.incoming.as_mut().poll_next(cx) {
                let payload = data.map_or(Payload::Disconnect, Payload::Post);
                let event = ExtensionMessage { slot: port.slot, serial: port.serial, payload };
                if matches!(event.payload, Payload::Disconnect) { self.ports.swap_remove(index); }
                return Poll::Ready(event);
            }
        }
        Poll::Pending
    }
}

fn action(events: &EventPublisher, package: &str, tab: NonZeroU32, request: ExtensionAction) -> Option<String> {
    use ExtensionAction::*;

    fn quoted(text: &str) -> Option<String> {
        let mut json = String::new();
        devtools_endpoint::json::protocol_string(text, &mut json);
        (json.len() <= web_protocol::MAX_WORKER_MESSAGE).then_some(json)
    }

    let update = match request {
        GetTab => return events.lookup_tab(package, tab).filter(|json| json.len() <= web_protocol::MAX_WORKER_MESSAGE),
        GetTitle => return quoted(&events.extension_action(package, tab, None)?.title),
        GetBadgeText => return quoted(&events.extension_action(package, tab, None)?.text),
        GetBadgeBackground => {
            let [r, g, b, a] = events.extension_action(package, tab, None)?.background;
            return Some(format!("[{r},{g},{b},{a}]"));
        }
        SetTitle(text) => { quoted(&text)?; ActionUpdate::Title(text) }
        SetBadgeText(text) => { quoted(&text)?; ActionUpdate::Text(text) }
        SetBadgeBackground(color) => ActionUpdate::Background(color),
    };
    events.extension_action(package, tab, Some(update))?;
    Some("null".into())
}

pub(crate) enum HostAction {
    Inject { tab: NonZeroU32, script: ExtensionScript },
    Offscreen(web_protocol::OffscreenRequest),
    Notify(web_protocol::BasicNotification),
}

pub(crate) struct HostCall {
    pub extension: String,
    pub action: HostAction,
    pub reply: Sender<String>,
}

pub(crate) struct Background {
    extension: String,
    json_origins: Vec<url_parser::Origin>,
    address: String,
    preload_bytes: u32,
    body: Vec<u8>,
    calls: Receiver<Delivery>,
    settings: Option<StorageKey>,
    package: Option<Rc<crate::extensions::ExtensionPackage>>,
    alarm_grant: bool,
    alarms: RefCell<Alarms>,
}

impl Background {
    pub(crate) fn module(extension: &str, path: &str, mut preload: String, source: &str,
        settings: Option<StorageKey>, package: Option<Rc<crate::extensions::ExtensionPackage>>,
        hosts: &[url_parser::Url], alarms: bool, command: Option<String>) -> io::Result<(Route, Self)> {
        let preload_bytes = preload.len().try_into().map_err(|_| invalid())?;
        if source.is_empty() || preload.len() + source.len() > web_protocol::MAX_SCRIPT {
            return Err(invalid());
        }
        preload.push_str(source);
        let (sender, calls) = channel::bounded(MAX_QUEUED);
        let address = format!("chrome-extension://{extension}/{path}");
        let json_origins = hosts.iter().filter(|url| url.scheme() == "https").map(url_parser::Url::origin).collect();
        Ok((Route(sender, command), Self { extension: extension.to_owned(), json_origins, address, preload_bytes, body: preload.into_bytes(), calls, settings, package, alarm_grant: alarms, alarms: RefCell::default() }))
    }

    async fn alarm_due(&self) -> io::Result<Delivery> {
        loop {
            let next = self.alarms.borrow().next();
            let Some(next) = next else { return std::future::pending().await };
            let now = alarm_now()?;
            Timer::after(Duration::from_millis(next.saturating_sub(now))).await;
            let now = alarm_now()?;
            if let Some(alarm) = self.alarms.borrow_mut().take_due(self.alarm_grant, now) {
                return Ok(Delivery::Alarm(alarm));
            }
        }
    }

    async fn serve(self, storage: &RefCell<Storage>, scripts: &Sender<HostCall>, events: &EventPublisher) -> io::Result<()> {
        let area = self.settings.as_ref().map(|key| ExtensionArea { key, storage });
        loop {
            let call = async {
                match self.calls.recv().await {
                    Ok(delivery) => Ok(delivery),
                    Err(_) => std::future::pending().await,
                }
            };
            let first = or(call, self.alarm_due()).await?;
            match &first {
                Delivery::Reset | Delivery::Port { .. } => continue,
                delivery if !self.granted(delivery, events) => continue,
                Delivery::Message(call) if call.reply.is_closed() => continue,
                Delivery::Connect { port, .. } if port.is_closed() => continue,
                _ => {}
            }
            if let Err(error) = self.run(first, area, scripts, events).await {
                eprintln!("manganese: extension worker stopped: {error}");
            }
        }
    }

    async fn sync_client(&self, worker: &mut Agent<'_>, window: &mut Weak<ClientWindow>) -> io::Result<()> {
        let current = self.package.as_ref().and_then(|p| p.listeners.window.borrow().upgrade());
        let next = current.as_ref().map(Rc::downgrade).unwrap_or_default();
        if !next.ptr_eq(window) {
            let client = current.map(|live| live.client.clone());
            worker.turn(ToPage::SetOffscreenClient { id: worker.next, client }, None).await?;
            *window = next;
        }
        Ok(())
    }

    async fn run(&self, first: Delivery, area: Option<ExtensionArea<'_>>, scripts: &Sender<HostCall>, events: &EventPublisher) -> io::Result<()> {
        let event = WorkerEvent::RunExtension {
            allow_wasm: self.package.as_ref().is_some_and(|package| package.allow_wasm),
            address: self.address.clone(), preload_bytes: self.preload_bytes, bytes: self.body.len() as u32,
        };
        let worker = or(
            Agent::start(event, &self.body, area),
            async { Timer::after(TIMEOUT).await; Err(io::ErrorKind::TimedOut.into()) },
        ).await?;
        let (stop, stopped) = channel::bounded(1);
        let target = events.script_worker(self.address.clone(), super::Target::Extension { stop })?;
        target.ready();
        or(async { let _ = stopped.recv().await; Ok(()) }, self.drive(worker, target, first, scripts, events)).await
    }

    fn granted(&self, delivery: &Delivery, events: &EventPublisher) -> bool {
        match delivery {
            Delivery::Alarm(_) => self.alarm_grant && events.extension_enabled(&self.extension),
            Delivery::Command { .. } => events.extension_enabled(&self.extension),
            _ => true,
        }
    }

    async fn drive(&self, mut worker: Agent<'_>, mut target: super::Registration, first: Delivery,
                   scripts: &Sender<HostCall>, events: &EventPublisher) -> io::Result<()> {
        let mut exception_id = 0;
        let (replies, incoming) = channel::bounded(MAX_QUEUED);
        let mut window = Weak::new();
        self.sync_client(&mut worker, &mut window).await?;
        if self.granted(&first, events) {
            worker.send(first).await?;
        }
        let mut last_request = 0;
        let mut answers: Vec<Answer<'_>> = Vec::new();
        let mut budget = crate::packet::Budget::new();
        loop {
            if Instant::now() >= worker.deadline {
                return if worker.pending.is_empty() { Ok(()) } else { Err(io::ErrorKind::TimedOut.into()) };
            }
            self.sync_client(&mut worker, &mut window).await?;
            let next = worker.next;
            let (message, attachment) = worker.exchange(ToPage::TakeRequest { id: next }, None).await?;
            if let FromPage::ClientPost { .. } = message {
                let bytes = attachment.ok_or_else(invalid)?;
                if let Some(destination) = window.upgrade() {
                    destination.post(&self.address, bytes, &replies)?;
                }
                continue;
            }
            if attachment.is_some() { return Err(invalid()); }
            if let FromPage::InjectScript { serial, .. } | FromPage::TabAction { serial, .. }
                | FromPage::ManageTabs { serial, .. } | FromPage::Offscreen { serial, .. }
                | FromPage::Notify { serial, .. }
                | FromPage::ExtensionMessage { message: ExtensionMessage { serial, payload: Payload::Broadcast(_) | Payload::HostPermission { .. } | Payload::AlarmGet(_) | Payload::AlarmCreate { .. }, .. }, .. } = &message
            {
                if serial.get() <= last_request { return Err(invalid()); }
                last_request = serial.get();
            }
            let intercept_only = matches!(message, FromPage::InterceptExtensionRead { .. });
            let wake = match message {
                FromPage::Request { serial, reference, kind: web_protocol::RequestKind::Fetch, .. }
                | FromPage::InterceptExtensionRead { serial, reference, .. } => {
                    budget.take(serial)?;
                    if answers.len() >= super::MAX_ACTIVE_SUBRESOURCES { return Err(invalid()); }
                    let deadline = worker.deadline.min(Instant::now() + TIMEOUT);
                    let worker_id = target.id().to_owned();
                    answers.push(Box::pin(async move {
                        let asset = if !intercept_only && reference.starts_with('/') {
                            self.package.as_ref().and_then(|package| package.worker_asset(&reference))
                                .map(|bytes| if reference.ends_with(".wasm") {
                                    WorkerAsset::Wasm(bytes.to_vec())
                                } else {
                                    WorkerAsset::Script(bytes.to_vec())
                                })
                        } else {
                            let fetch = super::extension_asset(events, &self.extension, &worker_id,
                                &reference, &self.json_origins, self.package.as_deref(), intercept_only, deadline);
                            or(async { fetch.await.ok() },
                                async { Timer::at(deadline).await; None }).await
                        };
                        Delivery::Fetched { serial, asset }
                    }));
                    continue;
                }
                FromPage::ManageTabs { serial, request, .. } => {
                    use web_protocol::{ExtensionTabs, MAX_WORKER_MESSAGE};
                    let json = match request {
                        ExtensionTabs::Query => events.list_tabs(&self.extension, MAX_WORKER_MESSAGE),
                        ExtensionTabs::OpenPage(url) => events.open_package_tab(&self.extension, &url),
                        ExtensionTabs::Activate(tab) => events.activate_tab(&self.extension, tab, MAX_WORKER_MESSAGE),
                        ExtensionTabs::FocusWindow(window) => events.focus_window(&self.extension, window),
                    }.unwrap_or_default();
                    worker.turn(ToPage::ExtensionResult { id: worker.next, serial, json }, None).await?;
                    continue;
                }
                FromPage::TabAction { serial, tab, action: request, .. } => {
                    let json = action(events, &self.extension, tab, request).unwrap_or_default();
                    worker.turn(ToPage::ExtensionResult { id: worker.next, serial, json }, None).await?;
                    continue;
                }
                FromPage::InjectScript { serial, .. } | FromPage::Offscreen { serial, .. }
                | FromPage::Notify { serial, .. } => {
                    let action = match message {
                        FromPage::InjectScript { tab, script, .. } => HostAction::Inject { tab, script },
                        FromPage::Offscreen { request, .. } => HostAction::Offscreen(request),
                        FromPage::Notify { notification, .. } => HostAction::Notify(notification),
                        _ => return Err(invalid()),
                    };
                    let inject = matches!(action, HostAction::Inject { .. });
                    let (reply, result) = channel::bounded(1);
                    let request = HostCall { extension: self.extension.clone(), action, reply };
                    let json = if (inject && answers.len() >= MAX_QUEUED) || scripts.try_send(request).is_err() {
                        String::new()
                    } else {
                        let deadline = worker.deadline;
                        let response = or(async move { result.recv().await.unwrap_or_default() }, async move {
                            Timer::at(deadline).await;
                            String::new()
                        });
                        // An injected promise can await a message to this same worker.
                        if inject {
                            answers.push(Box::pin(async move { Delivery::Answer { serial, json: response.await } }));
                            continue;
                        }
                        // Dropping the receiver withdraws a prompt opened for a worker that exits.
                        or(async { Ok(response.await) }, async { Err(worker.lost().await) }).await?
                    };
                    self.sync_client(&mut worker, &mut window).await?;
                    worker.turn(ToPage::ExtensionResult { id: worker.next, serial, json }, None).await?;
                    continue;
                }
                FromPage::ExtensionMessage { message: ExtensionMessage { slot: None, serial,
                    payload: Payload::HostPermission { action, pattern } }, .. } => {
                    let allowed = events.extension_enabled(&self.extension)
                        && self.package.as_ref().is_some_and(|package| package.host_permission(action, pattern));
                    worker.turn(ToPage::ExtensionResult { id: worker.next, serial, json: allowed.to_string() }, None).await?;
                    continue;
                }
                FromPage::ExtensionMessage { message: ExtensionMessage { slot: None, serial, payload: Payload::AlarmGet(name) }, .. } => {
                    let granted = self.alarm_grant && events.extension_enabled(&self.extension);
                    let json = match self.alarms.borrow().get(granted, &name) {
                        Ok(Some(alarm)) => alarm_json(&alarm.name, alarm.scheduled_ms, alarm.period_ms),
                        Ok(None) => "null".into(),
                        Err(_) => String::new(),
                    };
                    worker.turn(ToPage::ExtensionResult { id: worker.next, serial, json }, None).await?;
                    continue;
                }
                FromPage::ExtensionMessage { message: ExtensionMessage { slot: None, serial, payload: Payload::AlarmCreate { name, delay_ms, period_ms } }, .. } => {
                    let granted = self.alarm_grant && events.extension_enabled(&self.extension);
                    let result = self.alarms.borrow_mut().create(granted, alarm_now()?, name, delay_ms, period_ms);
                    let json = if result.is_ok() { "null".into() } else { String::new() };
                    worker.turn(ToPage::ExtensionResult { id: worker.next, serial, json }, None).await?;
                    continue;
                }
                FromPage::ExtensionMessage { message: ExtensionMessage { slot: None, serial, payload: Payload::Broadcast(json) }, .. } => {
                    if answers.len() >= MAX_QUEUED { return Err(invalid()); }
                    let answer = self.package.as_ref().map(|p| p.listeners.broadcast(serial, json));
                    answers.push(Box::pin(async move {
                        let json = match answer {
                            Some(reply) => reply.await.1,
                            None => String::new(),
                        };
                        Delivery::Answer { serial, json }
                    }));
                    continue;
                }
                FromPage::ExtensionMessage { message, .. } => {
                    worker.complete(message).await?;
                    continue;
                }
                FromPage::WakeAfter { milliseconds, .. } => {
                    Instant::now() + Duration::from_millis(milliseconds.get().into())
                }
                FromPage::Idle { .. } => worker.deadline,
                _ => return Err(invalid()),
            };
            let timer = async { Timer::at(wake.min(worker.deadline)).await; None };
            let answer = std::future::poll_fn(|cx| {
                for (index, future) in answers.iter_mut().enumerate() {
                    if let Poll::Ready(delivery) = future.as_mut().poll(cx) {
                        drop(answers.swap_remove(index));
                        return Poll::Ready(Some(delivery));
                    }
                }
                Poll::Pending
            });
            let call = or(client_reply(&incoming), async { self.calls.recv().await.ok() });
            let alarm = async { self.alarm_due().await.map(Some) };
            let inspect = async { std::future::poll_fn(|cx| target.poll(cx)).await.map(Delivery::Inspect) };
            let ordinary = async { Ok(or(answer, or(timer, or(call, inspect))).await) };
            let lost = async { Err(worker.lost().await) };
            if let Some(call) = or(or(alarm, ordinary), lost).await? {
                match call {
                    Delivery::Reset => return Ok(()),
                    ref delivery if !self.granted(delivery, events) => {},
                    Delivery::Inspect(command) => {
                        if !command.client().is_active() { continue; }
                        if let Some((evaluation, script)) = crate::devtools::WorkerEvaluation::start(command, target.unique()) {
                            let id = worker.next;
                            let request = ToPage::EvaluateByValue { id, bytes: script.len() as u32 };
                            let (reply, value) = worker.exchange(request, Some(&script)).await?;
                            evaluation.finish(crate::browser::Page::decode_evaluation(id, reply, value)?, &mut exception_id);
                        }
                    }
                    Delivery::Fetched { serial, asset } => {
                        let live = worker.turn(ToPage::CheckRequest { id: worker.next, serial }, None).await?;
                        let id = worker.next;
                        if let FromPage::RequestState { state: web_protocol::RequestState::Live, .. } = live
                            && let Some((format, data)) = asset.and_then(|a| a.permitted(events, &self.extension))
                            && budget.charge(data.len())
                        {
                            let bytes = data.len().try_into().map_err(|_| invalid())?;
                            worker.turn(ToPage::Response { id, serial, status: 200, format, bytes }, Some(&data)).await?;
                        } else {
                            worker.turn(ToPage::NetworkError { id, serial }, None).await?;
                        }
                    }
                    Delivery::Message(ref msg) if worker.pending.len() >= MAX_QUEUED || msg.reply.is_closed() => {}
                    _ => worker.send(call).await?,
                }
            } else if self.calls.is_closed() { return Ok(()); }
        }
    }
}

pub(crate) async fn serve(workers: Vec<Background>, storage: &RefCell<Storage>, scripts: &Sender<HostCall>, events: &EventPublisher) -> io::Result<()> {
    let mut tasks: Vec<_> = workers.into_iter().map(|worker| Box::pin(worker.serve(storage, scripts, events))).collect();
    std::future::poll_fn(|cx| {
        for task in &mut tasks {
            if let Poll::Ready(result) = task.as_mut().poll(cx) { return Poll::Ready(result); }
        }
        Poll::Pending
    }).await
}

struct Agent<'a> {
    area: Option<ExtensionArea<'a>>,
    process: Async<Worker>,
    next: NonZeroU64,
    sequence: u32,
    ports: Vec<(NonZeroU32, Sender<String>)>,
    pending: Vec<(NonZeroU32, Instant, Sender<Payload>)>,
    deadline: Instant,
}

impl<'a> Agent<'a> {
    async fn start(event: WorkerEvent, body: &[u8], area: Option<ExtensionArea<'a>>) -> io::Result<Self> {
        let process = Async::new(Worker::spawn(Role::Service)?)?;
        let mut this = Self {
            area, process, next: NonZeroU64::MIN, sequence: 0, ports: Vec::new(), pending: Vec::new(), deadline: Instant::now() + TIMEOUT,
        };
        let identity = PageIdentity::resolve(None).map_err(io::Error::other)?.navigator;
        this.turn(ToPage::SetIdentity { id: this.next, identity }, None).await?;
        this.turn(ToPage::Worker { id: this.next, serial: NonZeroU64::MIN, event }, Some(body)).await?;
        let mut installing = false;
        loop {
            match this.turn(ToPage::TakeRequest { id: this.next }, None).await? {
                FromPage::Worker { serial: NonZeroU64::MIN, action: WorkerAction::Registration(state), .. } => {
                    match state {
                        ServiceState::Installing if !installing => installing = true,
                        ServiceState::Active { .. } if installing => return Ok(this),
                        _ => return Err(invalid()),
                    }
                }
                FromPage::WakeAfter { milliseconds, .. } => { Timer::after(Duration::from_millis(milliseconds.get().into())).await; }
                _ => return Err(invalid()),
            }
        }
    }

    async fn turn(&mut self, command: ToPage, body: Option<&[u8]>) -> io::Result<FromPage> {
        let (reply, attachment) = self.exchange(command, body).await?;
        if attachment.is_some() { return Err(invalid()); }
        Ok(reply)
    }

    async fn exchange(&mut self, command: ToPage, body: Option<&[u8]>) -> io::Result<(FromPage, Option<Vec<u8>>)> {
        self.next = self.next.checked_add(1).ok_or_else(invalid)?;
        let mut turn = Turn::send(self.process.get_ref(), command, body)?;
        let mut storage = StorageTurn::new();
        let (reply, attachment) = std::future::poll_fn(|cx| {
            turn.poll_reply(&self.process, cx, self.area.map(|area| (&mut storage, area)))
        }).await?;
        if matches!(reply, FromPage::Failed { .. }) { return Err(invalid()); }
        Ok((reply, attachment))
    }

    /// Workers only answer commands. Input between commands is an exit or a protocol error.
    async fn lost(&self) -> io::Error {
        let input = self.process.read_with(|worker| {
            Ok(rustix::net::recv(&worker.socket, &mut [0; 1], rustix::net::RecvFlags::PEEK)?)
        }).await;
        input.err().unwrap_or_else(|| io::ErrorKind::BrokenPipe.into())
    }

    fn serial(&mut self) -> io::Result<NonZeroU32> {
        self.sequence = self.sequence.checked_add(1).ok_or_else(invalid)?;
        NonZeroU32::new(self.sequence).ok_or_else(invalid)
    }

    async fn dispatch(&mut self, serial: NonZeroU32, tab: Option<NonZeroU32>, payload: Payload) -> io::Result<()> {
        let command = ToPage::DispatchExtension { id: self.next, serial, tab, payload };
        if !matches!(self.turn(command, None).await?, FromPage::Completed { .. }) { return Err(invalid()); }
        Ok(())
    }

    async fn send(&mut self, delivery: Delivery) -> io::Result<()> {
        match delivery {
            Delivery::ClientReply(data) => {
                let event = WorkerEvent::Message(data);
                self.turn(ToPage::Worker { id: self.next, serial: NonZeroU64::MIN, event }, None).await?;
            }
            Delivery::Message(call) => {
                let serial = self.serial()?;
                let timeout = Instant::now() + TIMEOUT;
                match call.caller {
                    Caller::Extension(tab) => self.dispatch(serial, tab, Payload::Message(call.json)).await?,
                    Caller::Website(sender) => {
                        let command = ToPage::DispatchExternal { id: self.next, serial, sender, json: call.json };
                        if !matches!(self.turn(command, None).await?, FromPage::Completed { .. }) { return Err(invalid()); }
                    }
                }
                self.pending.push((serial, timeout, call.reply));
                if self.pending.len() == 1 { self.deadline = timeout; }
            }
            Delivery::Connect { tab, name, port } => {
                if port.is_closed() || self.ports.len() >= MAX_QUEUED { return Ok(()); }
                let serial = self.serial()?;
                self.dispatch(serial, tab, Payload::Connect(name)).await?;
                self.ports.push((serial, port));
            }
            Delivery::Port { port, data } => {
                let Some(index) = self.ports.iter().position(|(_, tx)| tx.same_channel(&port)) else { return Ok(()); };
                let serial = self.ports[index].0;
                if data.is_none() { self.ports.swap_remove(index); }
                self.dispatch(serial, None, data.map_or(Payload::Disconnect, Payload::Post)).await?;
            }
            Delivery::Answer { serial, json } => {
                self.turn(ToPage::ExtensionResult { id: self.next, serial, json }, None).await?;
            }
            Delivery::SentHeaders { tab, details } => {
                let reply = self.turn(ToPage::SentHeaders { id: self.next, tab, details }, None).await?;
                if !matches!(reply, FromPage::Completed { .. }) { return Err(invalid()); }
            }
            Delivery::Alarm(Alarm { name, scheduled_ms, period_ms }) => {
                let reply = self.turn(ToPage::AlarmFired { id: self.next, name, scheduled_ms, period_ms }, None).await?;
                if !matches!(reply, FromPage::Completed { .. }) { return Err(invalid()); }
            }
            Delivery::Command { tab, window, name } => {
                let reply = self.turn(ToPage::ExtensionCommand { id: self.next, tab, window, name }, None).await?;
                if !matches!(reply, FromPage::Completed { .. }) { return Err(invalid()); }
            }
            Delivery::Tab { tab, window, event } => {
                let reply = self.turn(ToPage::ExtensionTab { id: self.next, tab, window, event }, None).await?;
                if !matches!(reply, FromPage::Completed { .. }) { return Err(invalid()); }
            }
            Delivery::Reset | Delivery::Fetched { .. } | Delivery::Inspect(_) => return Err(invalid()),
        }
        if self.pending.is_empty() { self.deadline = Instant::now() + IDLE; }
        Ok(())
    }

    async fn complete(&mut self, message: ExtensionMessage) -> io::Result<()> {
        let ExtensionMessage { slot, serial, payload } = message;
        if slot.is_some() { return Err(invalid()); }
        match payload {
            Payload::Message(_) | Payload::Unanswered => {
                let index = self.pending.iter().position(|p| p.0 == serial).ok_or_else(invalid)?;
                let (_, _, reply) = self.pending.swap_remove(index);
                let _ = reply.try_send(payload);
            }
            Payload::Connect(_) | Payload::Broadcast(_) | Payload::DocumentReply(_) | Payload::WriteClipboard(_)
            | Payload::HostPermission { .. } | Payload::AlarmGet(_) | Payload::AlarmCreate { .. } => return Err(invalid()),
            Payload::Post(json) => {
                let index = self.ports.iter().position(|p| p.0 == serial).ok_or_else(invalid)?;
                if self.ports[index].1.try_send(json).is_err() {
                    self.ports.swap_remove(index);
                    self.dispatch(serial, None, Payload::Disconnect).await?;
                }
            }
            Payload::Disconnect => {
                let index = self.ports.iter().position(|p| p.0 == serial).ok_or_else(invalid)?;
                self.ports.swap_remove(index);
            }
        }
        self.deadline = self.pending.iter().map(|p| p.1).min().unwrap_or_else(|| Instant::now() + IDLE);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alarms_replace_repeat_and_require_a_grant() {
        let mut alarms = Alarms::default();
        assert!(alarms.create(false, 1_000, "tansu/imports".into(), 30_000, 60_000).is_err());
        assert!(alarms.get(false, "tansu/imports").is_err());
        assert_eq!(alarms.next(), None);
        alarms.create(true, 1_000, "tansu/imports".into(), 30_000, 60_000).unwrap();
        assert_eq!(alarms.get(true, "tansu/imports").unwrap().unwrap().scheduled_ms, 31_000);
        assert_eq!(alarms.take_due(true, 30_999), None);
        assert_eq!(alarms.take_due(false, 31_000), None);
        let first = alarms.take_due(true, 31_000).unwrap();
        assert_eq!((first.name.as_str(), first.scheduled_ms, first.period_ms), ("tansu/imports", 31_000, 60_000));
        assert_eq!(alarms.take_due(true, 31_000), None);
        assert_eq!(alarms.next(), Some(91_000));
        alarms.create(true, 40_000, "tansu/imports".into(), 30_000, 60_000).unwrap();
        assert_eq!(alarms.next(), Some(70_000));
        let replacement = alarms.take_due(true, 70_000).unwrap();
        assert_eq!(replacement.scheduled_ms, 70_000);
        assert_eq!(alarms.take_due(true, 129_999), None);
        assert_eq!(alarms.take_due(true, 130_000).unwrap().scheduled_ms, 130_000);
        assert_eq!(alarms.take_due(true, 310_000).unwrap().scheduled_ms, 190_000);
        assert_eq!(alarms.next(), Some(370_000));
        assert_eq!(alarm_json(&replacement.name, replacement.scheduled_ms, replacement.period_ms),
            r#"{"name":"tansu/imports","scheduledTime":70000,"periodInMinutes":1}"#);
        alarms.create(true, 1_000, "once".into(), 30_000, 0).unwrap();
        assert_eq!(alarms.take_due(true, 31_000).unwrap().name, "once");
        assert!(alarms.get(true, "once").unwrap().is_none());
        assert!(alarms.create(true, 0, "bad".into(), 29_999, 60_000).is_err());
        assert!(alarms.create(true, 0, "bad".into(), 30_000, 29_999).is_err());
    }

    #[test]
    fn waiting_for_an_alarm_releases_the_schedule_when_cancelled() {
        let (_, background) = Background::module("orders", "worker.js", String::new(), "0", None, None, &[], true, None).unwrap();
        assert!(smol::block_on(smol::future::poll_once(background.alarm_due())).is_none());
        background.alarms.borrow_mut().create(true, 1_000, "orders".into(), 30_000, 0).unwrap();
        assert_eq!(background.alarms.borrow().next(), Some(31_000));
    }

    #[test]
    fn manifest_reads_are_scoped_to_exact_https_origins() {
        let hosts = ["https://api.example/*", "http://local.example/*"].map(|host| url_parser::Url::parse(host).unwrap());
        let (_, worker) = Background::module("orders", "worker.js", String::new(), "0", None, None, &hosts, false, None).unwrap();
        let may_read = |url| worker.json_origins.contains(&url_parser::Url::parse(url).unwrap().origin());
        assert!(may_read("https://api.example/v0/item/23.json"));
        for address in ["http://api.example/", "https://api.example.other/", "https://api.example:8443/",
            "http://local.example/", "https://local.example/"] {
            assert!(!may_read(address), "{address}");
        }
    }

    fn order(slot: Option<WorldSlot>, number: u32) -> ExtensionMessage {
        ExtensionMessage { slot, serial: NonZeroU32::new(number).unwrap(), payload: Payload::Message("21".into()) }
    }

    #[test]
    fn offscreen_transfer_bounds_and_replies_follow_the_original_window_and_worker() {
        let documents = Documents::default();
        let client = web_protocol::OffscreenClient {
            document: "6a43c0d3-ae9f-4f95-a81a-eef6024be6d3".to_owned().try_into().unwrap(),
            url: "chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/helper.html".into(),
        };
        let (window, inbox) = documents.expose(client.clone());
        let (worker, replies) = channel::bounded(1);
        let source = "chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/send.js";
        let archive = vec![7; web_protocol::MAX_WORKER_MESSAGE + 1];
        window.post(source, archive.clone(), &worker).unwrap();
        assert!(window.post(source, archive.clone(), &worker).is_err());
        window.post(source, vec![2], &worker).unwrap();
        window.post(source, vec![3], &worker).unwrap();
        assert!(window.post(source, vec![4], &worker).is_err());
        let first = inbox.try_recv().unwrap();
        assert_eq!(first.bytes, archive);
        assert_eq!(first.source, source);
        assert_eq!(inbox.try_recv().unwrap().bytes, [2]);
        assert_eq!(inbox.try_recv().unwrap().bytes, [3]);
        let (replacement, other) = channel::bounded(1);
        assert!(window.post(source, vec![4], &replacement).is_err());
        assert!(inbox.is_empty());
        window.reply(vec![5]).unwrap();
        assert!(other.is_empty());
        assert!(window.reply(vec![6]).is_err());
        drop(window);
        assert!(inbox.is_closed());
        assert!(documents.window.borrow().upgrade().is_none());
        let (successor, _inbox) = documents.expose(client);
        assert!(smol::block_on(smol::future::poll_once(client_reply(&replies))).is_none());
        assert!(successor.reply(vec![6]).is_err());
        successor.post(source, vec![4], &worker).unwrap();
        successor.reply(vec![6]).unwrap();
        let reply = smol::block_on(client_reply(&replies));
        assert!(matches!(reply, Some(Delivery::ClientReply(data)) if data == [6]));
        drop(replies);
        assert!(successor.retired());
        assert!(successor.reply(vec![7]).is_err());
        assert!(successor.post(source, vec![8], &replacement).is_err());
    }

    #[test]
    fn only_the_matching_worker_receives_the_website_sender_and_message() {
        let (tx, rx) = channel::bounded(1);
        let package = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let other = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let url = "https://shop.example/menu";
        let message = |id: &str, serial| ExtensionMessage {
            slot: None, serial: NonZeroU32::new(serial).unwrap(), payload: Payload::Message(format!("{id}21")),
        };
        let mut mailbox = Mailbox::default();
        let tab = NonZeroU32::new(7).unwrap();
        assert!(mailbox.from_website(message(package, 1), tab, url).is_err());
        mailbox.allow_external(package, &Route(tx, None));
        assert!(mailbox.from_website(order(None, 1), tab, url).is_err());
        assert!(mailbox.from_website(message(package, 1), tab, &"a".repeat(web_protocol::MAX_EXTENSION_URL + 1)).is_err());
        assert!(mailbox.from_website(ExtensionMessage { payload: Payload::Connect(package.into()), ..order(None, 1) }, tab, url).is_err());
        assert!(mailbox.from_website(ExtensionMessage { slot: Some(WorldSlot::new(1).unwrap()), ..message(package, 1) }, tab, url).is_err());
        mailbox.from_website(message(other, 1), tab, url).unwrap();
        let reply = smol::block_on(std::future::poll_fn(|cx| mailbox.poll(cx)));
        assert_eq!(reply.payload, Payload::Message(String::new()));
        assert!(rx.try_recv().is_err());
        mailbox.from_website(message(package, 2), tab, url).unwrap();
        assert!(mailbox.from_website(message(package, 2), tab, url).is_err());
        let Delivery::Message(call) = rx.try_recv().unwrap() else { panic!() };
        assert_eq!(call.caller, Caller::Website(WebsiteSender { tab, url: url.to_owned() }));
        assert_eq!(call.json, "21");
        drop(mailbox);
        assert!(call.reply.try_send(Payload::Message("42".into())).is_err());
    }

    #[test]
    fn copy_replies_follow_a_single_document_and_never_replay() {
        let (sender, worker) = channel::bounded(1);
        let slot = WorldSlot::new(1).unwrap();
        let mut page = Mailbox::default();
        page.bind(Some(slot), &Route(sender, None));
        let copy = |number| ExtensionMessage {
            payload: Payload::WriteClipboard("Tea".into()), ..order(Some(slot), number)
        };
        let next = |page: &mut Mailbox| smol::block_on(std::future::poll_fn(|cx| page.poll(cx)));
        page.submit(copy(1), None).unwrap();
        assert!(page.submit(copy(1), None).is_err());
        page.submit(copy(2), None).unwrap();
        let denied = next(&mut page);
        assert_eq!((denied.slot, denied.serial.get(), denied.payload.text()), (Some(slot), 2, "false"));
        let first = page.copy.take().unwrap();
        assert_eq!((first.slot, first.text.as_str()), (slot, "Tea"));
        first.answer.try_send(true).unwrap();
        let accepted = next(&mut page);
        assert_eq!((accepted.slot, accepted.serial.get(), accepted.payload.text()), (Some(slot), 1, "true"));
        assert!(page.submit(order(Some(slot), 2), None).is_err());
        page.submit(copy(3), None).unwrap();
        drop(page.copy.take());
        assert_eq!(next(&mut page).payload.text(), "false");
        page.submit(copy(4), None).unwrap();
        let pending = page.copy.take().unwrap();
        assert!(worker.is_empty());
        drop(page);
        assert!(pending.answer.is_closed());
    }

    #[test]
    fn reply_channels_are_private_to_the_injected_document_and_slot() {
        let (tx, rx) = channel::bounded(3);
        let route = Route(tx, None);
        let slot = Some(WorldSlot::new(1).unwrap());
        let mut a = Mailbox::default();
        a.bind(slot, &route);
        let mut b = Mailbox::default();
        b.bind(slot, &route);
        let message = order(slot, 1);
        assert_eq!(a.submit(order(None, 1), NonZeroU32::new(9)).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        a.submit(message.clone(), NonZeroU32::new(9)).unwrap();
        assert_eq!(a.submit(message.clone(), NonZeroU32::new(9)).unwrap_err().kind(), io::ErrorKind::InvalidData);
        b.submit(message.clone(), NonZeroU32::new(7)).unwrap();
        b.submit(order(slot, 2), NonZeroU32::new(7)).unwrap();
        let Delivery::Message(stale) = rx.try_recv().unwrap() else { panic!() };
        let Delivery::Message(first) = rx.try_recv().unwrap() else { panic!() };
        let Delivery::Message(second) = rx.try_recv().unwrap() else { panic!() };
        assert_eq!(stale.caller, Caller::Extension(NonZeroU32::new(9)));
        assert_eq!(first.caller, Caller::Extension(NonZeroU32::new(7)));
        assert_eq!(second.caller, first.caller);
        drop(a);
        assert!(stale.reply.try_send(Payload::Message("0".into())).is_err());
        second.reply.try_send(Payload::Message("35".into())).unwrap();
        let reply = smol::block_on(std::future::poll_fn(|cx| b.poll(cx)));
        assert_eq!((reply.slot, reply.serial.get(), reply.payload.text()), (slot, 2, "35"));
        first.reply.try_send(Payload::Message("21".into())).unwrap();
        assert_eq!(smol::block_on(std::future::poll_fn(|cx| b.poll(cx))), message);
    }

    #[test]
    fn independent_documents_can_reuse_the_same_local_port_number() {
        let (tx, rx) = channel::bounded(8);
        let route = Route(tx, None);
        let mut a = Mailbox::default();
        let mut b = Mailbox::default();
        let slot = Some(WorldSlot::new(2).unwrap());
        a.bind(slot, &route);
        b.bind(slot, &route);
        let request = |payload| ExtensionMessage { slot, serial: NonZeroU32::MIN, payload };
        let open = || request(Payload::Connect("π".into()));
        let post = || request(Payload::Post("4".into()));
        assert!(a.submit(post(), None).is_err());
        a.submit(open(), NonZeroU32::new(12)).unwrap();
        b.submit(open(), NonZeroU32::new(13)).unwrap();
        assert!(a.submit(open(), None).is_err());
        let Delivery::Connect { port: first, .. } = rx.try_recv().unwrap() else { panic!() };
        let Delivery::Connect { port: second, .. } = rx.try_recv().unwrap() else { panic!() };
        assert!(!first.same_channel(&second));
        b.submit(post(), None).unwrap();
        let Delivery::Port { port, data } = rx.try_recv().unwrap() else { panic!() };
        assert!(port.same_channel(&second));
        assert_eq!(data.as_deref(), Some("4"));
        drop(port);
        drop(a);
        let Delivery::Port { port, data: None } = rx.try_recv().unwrap() else { panic!() };
        assert!(port.same_channel(&first));
        assert!(first.try_send("42".into()).is_err());
        second.try_send("8".into()).unwrap();
        drop(second);
        let next = |mail: &mut Mailbox| smol::block_on(std::future::poll_fn(|cx| mail.poll(cx)));
        assert_eq!(next(&mut b), request(Payload::Post("8".into())));
        assert_eq!(next(&mut b), request(Payload::Disconnect));
        assert!(b.submit(open(), None).is_err());
        assert!(b.submit(post(), None).is_err());
        assert!(rx.is_empty());
    }

    #[test]
    fn rejected_connections_notify_the_document_without_retaining_ports() {
        let (tx, rx) = channel::bounded(1);
        let mut page = Mailbox::default();
        page.bind(None, &Route(tx, None));
        for id in 1..=2 {
            let connect = ExtensionMessage {
                slot: None, serial: NonZeroU32::new(id).unwrap(), payload: Payload::Connect(String::new()),
            };
            page.submit(connect, None).unwrap();
        }
        let event = smol::block_on(std::future::poll_fn(|cx| page.poll(cx)));
        assert_eq!(event.payload, Payload::Disconnect);
        assert_eq!(event.serial.get(), 2);
        let Delivery::Connect { port: first, .. } = rx.try_recv().unwrap() else { panic!() };
        page.submit(ExtensionMessage { slot: None, serial: NonZeroU32::MIN, payload: Payload::Disconnect }, None).unwrap();
        assert!(page.ports.is_empty());
        let Delivery::Port { port, data: None } = rx.try_recv().unwrap() else { panic!() };
        assert!(port.same_channel(&first));
    }

    #[test]
    fn tab_events_share_message_order_and_overflow_invalidates_worker_state() {
        let (tx, rx) = channel::bounded(2);
        let route = Route(tx, None);
        let tab = NonZeroU32::new(23).unwrap();
        let window = NonZeroU32::new(7).unwrap();
        let mut document = Mailbox::default();
        document.bind(None, &route);
        route.notify(tab, window, TabChange::Loading);
        document.submit(order(None, 1), Some(tab)).unwrap();
        assert!(matches!(rx.try_recv(), Ok(Delivery::Tab {
            tab: id, window: origin, event: TabEvent::Loading
        }) if id == tab && origin == window));
        route.notify(tab, window, TabChange::Complete);
        route.notify(tab, window, TabChange::Removed);
        assert!(matches!(rx.try_recv(), Ok(Delivery::Tab { event: TabEvent::Complete, .. })));
        assert!(matches!(rx.try_recv(), Ok(Delivery::Reset)));
        let reply = smol::block_on(std::future::poll_fn(|cx| document.poll(cx)));
        assert_eq!((reply.serial.get(), reply.payload.text()), (1, ""));
        route.notify(tab, window, TabChange::Removed);
        assert!(matches!(rx.try_recv(), Ok(Delivery::Tab { event: TabEvent::Removed, .. })));
    }

    #[test]
    fn worker_delivery_is_private_accepts_one_answer_and_expires_at_document_teardown() {
        let documents = Documents::default();
        let (tx, _rx) = channel::bounded(1);
        let open = || {
            let mut page = Mailbox::default();
            page.bind(None, &Route(tx.clone(), None));
            documents.register(&mut page).unwrap();
            page
        };
        let mut first = open();
        let mut second = open();
        let serial = NonZeroU32::MAX;
        let send = documents.broadcast(serial, "7".into());
        let read = |page: &mut Mailbox| smol::block_on(std::future::poll_fn(|cx| page.poll(cx)));
        let request = read(&mut first);
        assert_eq!(request.payload, Payload::Broadcast("7".into()));
        assert_eq!(request.serial, NonZeroU32::MIN);
        assert_eq!(read(&mut second), request);
        let answer = |value: &str| ExtensionMessage { payload: Payload::DocumentReply(value.into()), ..request.clone() };
        let mut stranger = Mailbox::default();
        stranger.bind(None, &Route(tx, None));
        assert!(stranger.submit(answer("42"), None).is_err());
        let mut forged = answer("99");
        forged.serial = serial;
        assert!(second.submit(forged, None).is_err());
        second.submit(answer("21"), None).unwrap();
        first.submit(answer("49"), None).unwrap();
        assert_eq!(smol::block_on(send), (serial, "21".into()));
        let closing = documents.broadcast(serial, "0".into());
        assert_eq!(read(&mut first).serial.get(), 2);
        drop(first);
        drop(second);
        assert_eq!(smol::block_on(smol::future::poll_once(closing)), Some((serial, String::new())));
        assert_eq!(smol::block_on(documents.broadcast(serial, "7".into())), (serial, String::new()));
    }

    #[test]
    fn document_limit_recovers_slots_on_close() {
        let documents = Documents::default();
        let mut pages: Vec<_> = (0..MAX_QUEUED).map(|_| Mailbox::default()).collect();
        for page in &mut pages { documents.register(page).unwrap(); }
        let mut extra = Mailbox::default();
        assert!(documents.register(&mut extra).is_none());
        pages.pop();
        documents.register(&mut extra).unwrap();
        assert!(documents.register(&mut extra).is_none());
    }

    #[test]
    fn only_the_worker_can_decline_a_reply_on_a_live_request() {
        let (tx, rx) = channel::bounded(1);
        let mut page = Mailbox::default();
        page.bind(None, &Route(tx, None));
        let ignored = ExtensionMessage { payload: Payload::Unanswered, ..order(None, 1) };
        assert!(page.submit(ignored.clone(), None).is_err());
        page.submit(order(None, 1), None).unwrap();
        let Delivery::Message(call) = rx.try_recv().unwrap() else { panic!() };
        call.reply.try_send(Payload::Unanswered).unwrap();
        assert_eq!(smol::block_on(std::future::poll_fn(|cx| page.poll(cx))), ignored);
    }

    #[test]
    fn a_full_worker_queue_closes_only_the_unaccepted_request() {
        let (tx, rx) = channel::bounded(1);
        let mut page = Mailbox::default();
        page.bind(None, &Route(tx, None));
        page.submit(order(None, 1), None).unwrap();
        page.submit(order(None, 2), None).unwrap();
        let reply = smol::block_on(std::future::poll_fn(|cx| page.poll(cx)));
        assert_eq!((reply.serial.get(), reply.payload), (2, Payload::Message(String::new())));
        let Delivery::Message(call) = rx.try_recv().unwrap() else { panic!() };
        call.reply.try_send(Payload::Message("21".into())).unwrap();
        assert_eq!(smol::block_on(std::future::poll_fn(|cx| page.poll(cx))), order(None, 1));
    }
}
