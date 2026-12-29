//! An installed module owns a single service process. Only the browser can
//! register a route. Document replies follow the original channel across tabs.
use std::cell::RefCell;
use std::io;
use std::num::{NonZeroU32, NonZeroU64};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use devtools_endpoint::endpoint::EventPublisher;
use devtools_endpoint::registry::{ActionUpdate, TabChange, TabObserver};
use smol::channel::{self, Receiver, Sender};
use smol::stream::Stream;
use smol::future::or;
use smol::{Async, Timer};
use web_protocol::{ExtensionAction, ExtensionMessage, ExtensionPayload as Payload, ExtensionScript, FromPage, ServiceState, TabEvent, ToPage, WorkerAction, WorkerEvent, WorldSlot};

use crate::child::{Role, Worker};
use crate::identity::PageIdentity;
use crate::packet::{ExtensionArea, StorageTurn};
use crate::storage::Storage;
use profile_local_storage::StorageKey;
use super::{MAX_QUEUED, Turn, invalid};

const IDLE: Duration = Duration::from_secs(30);
const TIMEOUT: Duration = Duration::from_secs(10);

struct Call {
    tab: Option<NonZeroU32>,
    json: String,
    reply: Sender<String>,
}

enum Delivery {
    Connect { tab: Option<NonZeroU32>, name: String, port: Sender<String> },
    Port { port: Sender<String>, data: Option<String> },
    Message(Call),
    Tab { tab: NonZeroU32, window: NonZeroU32, event: TabEvent },
    Reset,
}

#[derive(Clone)]
pub(crate) struct Route(Sender<Delivery>);

impl TabObserver for Route {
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

#[derive(Default)]
pub(crate) struct Mailbox {
    routes: Vec<(Option<WorldSlot>, Route, u32)>,
    ports: Vec<Port>,
    replies: Vec<Pin<Box<dyn Future<Output = ExtensionMessage>>>>,
}

impl Mailbox {
    pub(crate) fn bind(&mut self, slot: Option<WorldSlot>, route: &Route) {
        self.routes.push((slot, route.clone(), 0));
    }

    pub(crate) fn world(&self, route: &Route) -> Option<WorldSlot> {
        self.routes.iter().find(|(_, owner, _)| owner.0.same_channel(&route.0)).and_then(|entry| entry.0)
    }

    pub(crate) fn submit(&mut self, message: ExtensionMessage, tab: Option<NonZeroU32>) -> io::Result<()> {
        let ExtensionMessage { slot, serial, payload } = message;
        let (_, route, last) = self.routes.iter_mut().find(|entry| entry.0 == slot)
            .ok_or(io::ErrorKind::PermissionDenied)?;
        match payload {
            Payload::Message(json) => {
                if self.replies.len() >= MAX_QUEUED || json.is_empty() || serial.get() <= *last {
                    return Err(invalid());
                }
                *last = serial.get();
                let (reply, result) = channel::bounded(1);
                // A full queue closes just this response channel.
                let _ = route.0.try_send(Delivery::Message(Call { tab, json, reply }));
                self.replies.push(Box::pin(async move {
                    let json = result.recv().await.unwrap_or_default();
                    ExtensionMessage { slot, serial, payload: Payload::Message(json) }
                }));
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

pub(crate) struct ScriptCall {
    pub extension: String,
    pub tab: NonZeroU32,
    pub script: ExtensionScript,
    pub reply: Sender<String>,
}

pub(crate) struct Background {
    extension: String,
    address: String,
    preload_bytes: u32,
    body: Vec<u8>,
    calls: Receiver<Delivery>,
    settings: Option<StorageKey>,
}

impl Background {
    pub(crate) fn module(extension: &str, path: &str, mut preload: String, source: &str, settings: Option<StorageKey>) -> io::Result<(Route, Self)> {
        let preload_bytes = preload.len().try_into().map_err(|_| invalid())?;
        if source.is_empty() || preload.len() + source.len() > web_protocol::MAX_SCRIPT {
            return Err(invalid());
        }
        preload.push_str(source);
        let (sender, calls) = channel::bounded(MAX_QUEUED);
        let address = format!("chrome-extension://{extension}/{path}");
        Ok((Route(sender), Self { extension: extension.to_owned(), address, preload_bytes, body: preload.into_bytes(), calls, settings }))
    }

    async fn serve(self, storage: &RefCell<Storage>, scripts: &Sender<ScriptCall>, events: &EventPublisher) -> io::Result<()> {
        let area = self.settings.as_ref().map(|key| ExtensionArea { key, storage });
        while let Ok(first) = self.calls.recv().await {
            match &first {
                Delivery::Reset | Delivery::Port { .. } => continue,
                Delivery::Message(call) if call.reply.is_closed() => continue,
                Delivery::Connect { port, .. } if port.is_closed() => continue,
                _ => {}
            }
            if let Err(error) = self.run(first, area, scripts, events).await {
                eprintln!("manganese: extension worker stopped: {error}");
            }
        }
        std::future::pending().await
    }

    async fn run(&self, first: Delivery, area: Option<ExtensionArea<'_>>, scripts: &Sender<ScriptCall>, events: &EventPublisher) -> io::Result<()> {
        let event = WorkerEvent::RunExtension {
            address: self.address.clone(), preload_bytes: self.preload_bytes, bytes: self.body.len() as u32,
        };
        let mut worker = or(
            Agent::start(event, &self.body, area),
            async { Timer::after(TIMEOUT).await; Err(io::ErrorKind::TimedOut.into()) },
        ).await?;
        worker.send(first).await?;
        let mut last_request = 0;
        loop {
            if Instant::now() >= worker.deadline {
                return if worker.pending.is_empty() { Ok(()) } else { Err(io::ErrorKind::TimedOut.into()) };
            }
            let next = worker.next;
            let message = worker.turn(ToPage::TakeRequest { id: next }, None).await?;
            if let FromPage::InjectScript { serial, .. } | FromPage::TabAction { serial, .. } = &message {
                if serial.get() <= last_request { return Err(invalid()); }
                last_request = serial.get();
            }
            let wake = match message {
                FromPage::TabAction { serial, tab, action: request, .. } => {
                    let json = action(events, &self.extension, tab, request).unwrap_or_default();
                    worker.turn(ToPage::ExtensionResult { id: worker.next, serial, json }, None).await?;
                    continue;
                }
                FromPage::InjectScript { serial, tab, script, .. } => {
                    let (reply, result) = channel::bounded(1);
                    let request = ScriptCall { extension: self.extension.clone(), tab, script, reply };
                    let json = if scripts.try_send(request).is_ok() {
                        or(async { result.recv().await.unwrap_or_default() }, async {
                            Timer::at(worker.deadline).await;
                            String::new()
                        }).await
                    } else { String::new() };
                    worker.turn(ToPage::ExtensionResult { id: worker.next, serial, json }, None).await?;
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
            if let Some(call) = or(timer, async { self.calls.recv().await.ok() }).await {
                match call {
                    Delivery::Reset => return Ok(()),
                    Delivery::Message(ref msg) if worker.pending.len() >= MAX_QUEUED || msg.reply.is_closed() => {}
                    _ => worker.send(call).await?,
                }
            } else if self.calls.is_closed() { return Ok(()); }
        }
    }
}

pub(crate) async fn serve(workers: Vec<Background>, storage: &RefCell<Storage>, scripts: &Sender<ScriptCall>, events: &EventPublisher) -> io::Result<()> {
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
    pending: Vec<(NonZeroU32, Instant, Sender<String>)>,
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
        self.next = self.next.checked_add(1).ok_or_else(invalid)?;
        let mut turn = Turn::send(self.process.get_ref(), command, body)?;
        let mut storage = StorageTurn::new();
        let (reply, attachment) = std::future::poll_fn(|cx| {
            turn.poll_reply(&self.process, cx, self.area.map(|area| (&mut storage, area)))
        }).await?;
        if attachment.is_some() || matches!(reply, FromPage::Failed { .. }) { return Err(invalid()); }
        Ok(reply)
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
            Delivery::Message(call) => {
                let serial = self.serial()?;
                let timeout = Instant::now() + TIMEOUT;
                self.dispatch(serial, call.tab, Payload::Message(call.json)).await?;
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
            Delivery::Tab { tab, window, event } => {
                let reply = self.turn(ToPage::ExtensionTab { id: self.next, tab, window, event }, None).await?;
                if !matches!(reply, FromPage::Completed { .. }) { return Err(invalid()); }
            }
            Delivery::Reset => return Err(invalid()),
        }
        if self.pending.is_empty() { self.deadline = Instant::now() + IDLE; }
        Ok(())
    }

    async fn complete(&mut self, message: ExtensionMessage) -> io::Result<()> {
        let ExtensionMessage { slot, serial, payload } = message;
        if slot.is_some() { return Err(invalid()); }
        match payload {
            Payload::Message(json) => {
                let index = self.pending.iter().position(|p| p.0 == serial).ok_or_else(invalid)?;
                let (_, _, reply) = self.pending.swap_remove(index);
                let _ = reply.try_send(json);
            }
            Payload::Connect(_) => return Err(invalid()),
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

    fn order(slot: Option<WorldSlot>, number: u32) -> ExtensionMessage {
        ExtensionMessage { slot, serial: NonZeroU32::new(number).unwrap(), payload: Payload::Message("21".into()) }
    }

    #[test]
    fn reply_channels_are_private_to_the_injected_document_and_slot() {
        let (tx, rx) = channel::bounded(3);
        let route = Route(tx);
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
        assert_eq!(stale.tab, NonZeroU32::new(9));
        assert_eq!(first.tab, NonZeroU32::new(7));
        assert_eq!(second.tab, first.tab);
        drop(a);
        assert!(stale.reply.try_send("0".into()).is_err());
        second.reply.try_send("35".into()).unwrap();
        let reply = smol::block_on(std::future::poll_fn(|cx| b.poll(cx)));
        assert_eq!((reply.slot, reply.serial.get(), reply.payload.text()), (slot, 2, "35"));
        first.reply.try_send("21".into()).unwrap();
        assert_eq!(smol::block_on(std::future::poll_fn(|cx| b.poll(cx))), message);
    }

    #[test]
    fn independent_documents_can_reuse_the_same_local_port_number() {
        let (tx, rx) = channel::bounded(8);
        let route = Route(tx);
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
        page.bind(None, &Route(tx));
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
        let route = Route(tx);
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
    fn a_full_worker_queue_closes_only_the_unaccepted_request() {
        let (tx, rx) = channel::bounded(1);
        let mut page = Mailbox::default();
        page.bind(None, &Route(tx));
        page.submit(order(None, 1), None).unwrap();
        page.submit(order(None, 2), None).unwrap();
        let reply = smol::block_on(std::future::poll_fn(|cx| page.poll(cx)));
        assert_eq!((reply.serial.get(), reply.payload.text()), (2, ""));
        let Delivery::Message(call) = rx.try_recv().unwrap() else { panic!() };
        call.reply.try_send("21".into()).unwrap();
        assert_eq!(smol::block_on(std::future::poll_fn(|cx| page.poll(cx))), order(None, 1));
    }
}
