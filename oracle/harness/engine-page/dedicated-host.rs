//! A worker never shares the document's command channel or execution deadline.
use std::collections::VecDeque;
use std::io;
use std::num::NonZeroU64;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use std::time::{Duration, Instant};

use devtools_endpoint::endpoint::{EventPublisher, MAX_ACTIVE_SUBRESOURCES};
use devtools_endpoint::handler::worker::{Registration, Worker as Target};
use smol::{Async, Timer};
use url_parser::Position;
use web_protocol::{FromPage, MAX_PACKET, RequestKind, RequestState, ServiceState, ToPage, WorkerAction, WorkerEvent, WorkerExit, WorkerKind};

use crate::browser::Page;
use crate::child::{Role, Worker};
use crate::devtools::WorkerEvaluation;
use crate::identity::PageIdentity;
use crate::packet;
use super::{Document, policy, subresource};

#[path = "extension-worker.rs"]
pub(crate) mod background;

pub(crate) const MAX_QUEUED: usize = 16;

#[derive(Debug)]
pub(super) struct InvalidScriptType;

impl std::fmt::Display for InvalidScriptType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Expected a JavaScript media type")
    }
}

impl std::error::Error for InvalidScriptType {}

fn invalid() -> io::Error { io::ErrorKind::InvalidData.into() }

async fn launch(
    events: EventPublisher, frame: String, loader: String, document: Option<Document>,
    reference: String, kind: WorkerKind, environment: Vec<u8>, serial: NonZeroU64,
) -> io::Result<Running> {
    let mut document = document.ok_or(io::ErrorKind::PermissionDenied)?;
    let url = document.url.join(&reference).map_err(|_| invalid())?;
    let resource = policy(&url, Some(&document.url))?;
    if kind.is_service() {
        let scope = &url.path()[..=url.path().rfind('/').ok_or_else(invalid)?];
        let path = url.path().to_ascii_lowercase();
        if !resource.is_localhost() || !document.url.path().starts_with(scope) || url.query().is_some()
            || path.contains("%2f") || path.contains("%5c")
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    if url.scheme() != "http" || url.fragment().is_some() || url[Position::BeforePath..] != reference {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let selected = events.selected_user_agent(&frame, None);
    let identity = PageIdentity::resolve(selected.as_deref()).map_err(io::Error::other)?.navigator;
    let response = subresource(events.clone(), frame.clone(), loader, Some(document.clone()), super::ResourceMethod::Get(RequestKind::Script), reference, None).await?;
    if response.url != url || !(200..300).contains(&response.status) { return Err(invalid()); }
    let module = kind.is_module();
    let (role, target, registration) = match &kind {
        WorkerKind::Dedicated(name) | WorkerKind::DedicatedModule(name) => (
            Role::Dedicated, Target::Dedicated { frame: frame.clone(), name: name.clone() },
            Phase::Dedicated { module },
        ),
        WorkerKind::Service | WorkerKind::ServiceModule => (
            Role::Service, Target::Service { frame: frame.clone() }, Phase::Registering { module },
        ),
    };
    let event = WorkerEvent::Run {
        address: url.as_str().to_owned(), kind, environment, bytes: response.body.len().try_into().map_err(|_| invalid())?,
    };
    let process = Async::new(Worker::spawn(role)?)?;
    let setup = ToPage::SetIdentity { id: NonZeroU64::MIN, identity };
    let mut initial = Turn::send(process.get_ref(), setup, None)?;
    let (reply, _) = std::future::poll_fn(|cx| initial.reply(&process, cx)).await?;
    if !matches!(reply, FromPage::IdentitySet { .. }) { return Err(invalid()); }
    document.url = url;
    let mut target = events.script_worker(document.url.as_str().to_owned(), target)?;
    smol::future::or(
        async { target.resume().await; Ok::<_, io::Error>(()) },
        async { Timer::after(Duration::from_secs(10)).await; Err(io::ErrorKind::TimedOut.into()) },
    ).await?;
    let request = ToPage::Worker { id: NonZeroU64::new(2).unwrap(), serial, event };
    let turn = Turn::send(process.get_ref(), request, Some(&response.body))?;
    Ok(Running {
        activation: matches!(registration, Phase::Registering { .. }).then(|| Timer::after(Duration::from_secs(15))),
        process, target, registration, events, frame, script: document, budget: packet::Budget::new(), pending: Vec::new(), timer: None,
        evaluation: None, exception_id: 0, serial, next: NonZeroU64::new(3).unwrap(), turn,
    })
}

enum Turn {
    Waiting { request: ToPage, deadline: Timer },
    Idle,
}

impl Turn {
    fn send(process: &Worker, request: ToPage, body: Option<&[u8]>) -> io::Result<Self> {
        let data = request.encode().map_err(|_| invalid())?;
        packet::send(process, &data, request.attachment_len().map_err(|_| invalid())?, body)?;
        Ok(Self::Waiting { request, deadline: Timer::after(Duration::from_secs(10)) })
    }

    fn reply(&mut self, process: &Async<Worker>, cx: &mut Context<'_>) -> Poll<io::Result<(FromPage, Option<Vec<u8>>)>> {
        self.poll_reply(process, cx, None)
    }

    fn poll_reply(
        &mut self, process: &Async<Worker>, cx: &mut Context<'_>,
        settings: Option<(&mut packet::StorageTurn, packet::ExtensionArea<'_>)>,
    ) -> Poll<io::Result<(FromPage, Option<Vec<u8>>)>> {
        let Self::Waiting { request, deadline } = self else { return Poll::Ready(Err(invalid())); };
        if Pin::new(deadline).poll(cx).is_ready() { return Poll::Ready(Err(io::ErrorKind::TimedOut.into())); }
        let (reply, attachment) = ready!(receive(process, cx))?;
        if let Some((storage, area)) = settings
            && matches!(reply, FromPage::ReadExtensionSetting { .. } | FromPage::WriteExtensionSettings { .. })
        {
            let (response, bytes) = storage.answer(request, &reply, attachment, Some(packet::StorageClient::Worker(area)))?;
            let data = response.encode().map_err(|_| invalid())?;
            packet::send(process.get_ref(), &data, response.attachment_len().map_err(|_| invalid())?, bytes.as_deref())?;
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        reply.validate_reply(request).map_err(|_| invalid())?;
        let data = packet::read_attachment(attachment, reply.attachment_len().map_err(|_| invalid())?)?;
        Poll::Ready(Ok((reply, data)))
    }
}

async fn get(
    events: EventPublisher, frame: String, target: String, mut script: Document, reference: String, kind: RequestKind,
) -> io::Result<super::Load> {
    let url = script.url.join(&reference).map_err(|_| invalid())?;
    policy(&url, Some(&script.url))?;
    if url.scheme() != "http" || url.fragment().is_some() || url[Position::BeforePath..] != reference {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    if let Some(agent) = events.selected_user_agent(&target, None) {
        script.agent = PageIdentity::resolve(Some(&agent)).map_err(io::Error::other)?.headers;
    }
    let mut observation = super::Navigation::worker(&events, &frame, &target, kind);
    let deadline = Instant::now() + Duration::from_secs(15);
    let fetch = super::Fetch { document: &script, policy: events.resource_cache_policy(&frame) };
    super::load(url, fetch, deadline, || false, &mut observation).await
        .inspect_err(|error| observation.failed(error))
}

async fn extension_asset(
    events: &EventPublisher, extension: &str, target: &str, reference: &str,
    json_origins: &[url_parser::Origin], package: Option<&crate::extensions::ExtensionPackage>,
    intercept_only: bool, deadline: Instant,
) -> io::Result<background::WorkerAsset> {
    let url = url_parser::Url::parse(reference).map_err(|_| invalid())?;
    let parsed = policy(&url, None)?;
    let origin = url.origin();
    let json = json_origins.contains(&origin);
    let optional = if json || intercept_only { None } else { package.and_then(|item| item.host_grant(&url)) };
    let revoked = || match &optional {
        Some(grant) => grant.revoked() || !events.extension_enabled(extension),
        None if json => !events.extension_enabled(extension),
        None => !events.granted_origin(extension, &origin),
    };
    if url.as_str() != reference || url.fragment().is_some() || (intercept_only && !json) || revoked() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    // A resource read from the extension origin has no document credentials.
    // Keep this transfer out of every tab's cookie jar, cache and connection pool.
    let request = super::Request {
        kind: super::Kind::Xhr, url: reference.to_owned(), referer: String::new(), cookie: String::new(),
        post: None, origin_on_get: false, cache_load: super::CacheLoad::BypassCache,
        agent: PageIdentity::resolve(None).map_err(io::Error::other)?.headers,
        validators: super::cache::Validators::default(),
    };
    let response = match super::navigation::intercept_worker_asset(events, target, &parsed, &request).await? {
        Some(response) => response,
        None if intercept_only => return Err(io::ErrorKind::PermissionDenied.into()),
        None => {
            super::checkpoint(deadline, &revoked)?;
            let slot = super::connection::Slot::default();
            slot.exchange(&parsed, &request, deadline, &revoked).await?.0
        }
    };
    super::checkpoint(deadline, &revoked)?;
    if response.head.response_code() != 200 { return Err(invalid()); }
    if (json || optional.is_some()) && super::has_mime(&response.head, b"application/json") {
        super::delivery(&response.head, super::Kind::Xhr, &response.body)?;
        if response.body.len() > super::Kind::Xhr.limit() || std::str::from_utf8(&response.body).is_err() {
            return Err(invalid());
        }
        return Ok(match optional {
            Some(grant) => background::WorkerAsset::OptionalJson(grant, response.body),
            None => background::WorkerAsset::Json(response.body),
        });
    }
    if intercept_only || !super::has_mime(&response.head, b"image/png")
        || response.body.len() > super::Kind::Image.limit() || !events.granted_origin(extension, &origin) {
        return Err(invalid());
    }
    super::delivery(&response.head, super::Kind::Image, &response.body)?;
    Ok(background::WorkerAsset::Png(origin, response.body))
}

struct Pending {
    serial: NonZeroU64,
    transfer: Pin<Box<dyn Future<Output = io::Result<super::Load>>>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Dedicated { module: bool },
    Registering { module: bool },
    Installing,
    Active,
}

struct Running {
    registration: Phase,
    activation: Option<Timer>,
    process: Async<Worker>,
    target: Registration,
    events: EventPublisher,
    frame: String,
    script: Document,
    budget: packet::Budget,
    pending: Vec<Pending>,
    timer: Option<Timer>,
    evaluation: Option<WorkerEvaluation>,
    exception_id: u32,
    serial: NonZeroU64,
    next: NonZeroU64,
    turn: Turn,
}

fn receive(worker: &Async<Worker>, cx: &mut Context<'_>) -> Poll<io::Result<(FromPage, Option<std::os::fd::OwnedFd>)>> {
    let mut data = [0; MAX_PACKET];
    loop {
        match packet::receive(worker.get_ref(), &mut data) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => ready!(worker.poll_readable(cx))?,
            Ok((size, attachment)) => {
                let reply = FromPage::decode(&data[..size]).map_err(|_| invalid())?;
                return Poll::Ready(Ok((reply, attachment)));
            }
            Err(error) => return Poll::Ready(Err(error)),
        }
    }
}

impl Running {
    fn issue(&mut self, request: ToPage) -> io::Result<()> { self.send(request, None) }

    fn send(&mut self, request: ToPage, data: Option<&[u8]>) -> io::Result<()> {
        self.next = self.next.checked_add(1).ok_or_else(invalid)?;
        self.turn = Turn::send(self.process.get_ref(), request, data)?;
        Ok(())
    }

    fn idle(&mut self, index: usize) -> io::Result<()> {
        if let Some(pending) = self.pending.get(index) {
            self.issue(ToPage::CheckRequest { id: self.next, serial: pending.serial })
        } else {
            self.turn = Turn::Idle;
            Ok(())
        }
    }

    fn respond(&mut self, slot: usize, result: io::Result<super::Load>) -> io::Result<()> {
        let serial = self.pending.remove(slot).serial;
        let (request, data) = Page::response(&mut self.budget, self.next, serial, &result)?;
        self.send(request, data)
    }

    fn request(&mut self, serial: NonZeroU64, reference: String, kind: RequestKind) -> io::Result<()> {
        self.budget.take(serial)?;
        if self.pending.len() >= MAX_ACTIVE_SUBRESOURCES { return Err(invalid()); }
        match (kind, self.registration) {
            (RequestKind::Fetch, _) => {}
            (RequestKind::Script, Phase::Dedicated { module: true } | Phase::Registering { module: true }) => {}
            _ => return Err(invalid()),
        }
        let interception = if matches!(self.registration, Phase::Dedicated { .. }) { &self.frame } else { self.target.id() };
        let task = get(self.events.clone(), interception.to_owned(), self.target.id().to_owned(), self.script.clone(), reference, kind);
        self.pending.push(Pending { serial, transfer: Box::pin(task) });
        self.issue(ToPage::TakeRequest { id: self.next })
    }

    fn poll(&mut self, cx: &mut Context<'_>, queue: &mut VecDeque<Vec<u8>>) -> Poll<io::Result<WorkerEvent>> {
        loop {
            if let Some(expiry) = &mut self.activation && Pin::new(expiry).poll(cx).is_ready() {
                return Poll::Ready(Err(io::ErrorKind::TimedOut.into()));
            }
            if let Turn::Idle = self.turn {
                if let Some((index, result)) = self.pending.iter_mut().enumerate().find_map(|(i, pending)| {
                    match pending.transfer.as_mut().poll(cx) {
                        Poll::Ready(result) => Some((i, result)),
                        Poll::Pending => None,
                    }
                }) {
                    self.respond(index, result)?;
                    continue;
                }
                if matches!(self.registration, Phase::Dedicated { .. } | Phase::Active) && let Some(bytes) = queue.pop_front() {
                    let event = WorkerEvent::Message(bytes);
                    self.issue(ToPage::Worker { id: self.next, serial: self.serial, event })?;
                    continue;
                }
                if let Some(timer) = &mut self.timer && Pin::new(timer).poll(cx).is_ready() {
                    self.issue(ToPage::TakeRequest { id: self.next })?;
                    continue;
                }
                if let Poll::Ready(Some(command)) = self.target.poll(cx) {
                    if !command.client().is_active() { continue; }
                    if let Some((evaluation, script)) = WorkerEvaluation::start(command, self.target.unique()) {
                        let request = ToPage::EvaluateByValue { id: self.next, bytes: script.len() as u32 };
                        self.send(request, Some(&script))?;
                        self.evaluation = Some(evaluation);
                    }
                    continue;
                }
                // No reply is legal here. Still notice a worker that exited while idle.
                return receive(&self.process, cx).map(|_| Err(invalid()));
            }
            let (reply, data) = ready!(self.turn.reply(&self.process, cx))?;
            if let Some(evaluation) = self.evaluation.take() {
                let value = Page::decode_evaluation(reply.id(), reply, data)?;
                evaluation.finish(value, &mut self.exception_id);
                self.issue(ToPage::TakeRequest { id: self.next })?;
                continue;
            }
            match reply {
                FromPage::Completed { id } => {
                    if id.get() == 2 { self.target.ready(); }
                    self.issue(ToPage::TakeRequest { id: self.next })?;
                }
                FromPage::Request { kind, serial, reference, .. } => self.request(serial, reference, kind)?,
                FromPage::RequestState { serial, state, .. } => {
                    let slot = self.pending.iter().position(|p| p.serial == serial).ok_or_else(invalid)?;
                    match state {
                        RequestState::Live => self.idle(slot + 1)?,
                        RequestState::Aborted => self.respond(slot, Err(io::ErrorKind::ConnectionAborted.into()))?,
                    }
                }
                FromPage::Idle { .. } => {
                    self.timer = None;
                    self.idle(0)?;
                }
                FromPage::WakeAfter { milliseconds, .. } => {
                    self.timer = Some(Timer::after(Duration::from_millis(u64::from(milliseconds.get()))));
                    self.idle(0)?;
                }
                FromPage::Worker { serial, action, .. } if serial == self.serial => match action {
                    WorkerAction::Registration(state) => {
                        self.registration = match (self.registration, state) {
                            (Phase::Registering { .. }, ServiceState::Installing) => Phase::Installing,
                            (Phase::Installing, ServiceState::Active { .. }) => {
                                self.activation = None;
                                Phase::Active
                            }
                            _ => return Poll::Ready(Err(invalid())),
                        };
                        self.issue(ToPage::TakeRequest { id: self.next })?;
                        return Poll::Ready(Ok(WorkerEvent::Registration(state)));
                    }
                    WorkerAction::Message(data) => {
                        if !matches!(self.registration, Phase::Dedicated { .. } | Phase::Active) { return Poll::Ready(Err(invalid())); }
                        self.issue(ToPage::TakeRequest { id: self.next })?;
                        return Poll::Ready(Ok(WorkerEvent::Message(data)));
                    }
                    WorkerAction::Terminate => return Poll::Ready(Ok(WorkerEvent::Exit(WorkerExit::Closed))),
                    WorkerAction::Start { .. } => return Poll::Ready(Err(invalid())),
                },
                _ => return Poll::Ready(Err(invalid())),
            }
        }
    }
}

enum Agent {
    Loading(Pin<Box<dyn Future<Output = io::Result<Running>>>>),
    Running(Running),
}

impl Agent {
    fn poll(&mut self, cx: &mut Context<'_>, queue: &mut VecDeque<Vec<u8>>) -> Poll<io::Result<WorkerEvent>> {
        if let Self::Loading(loading) = self {
            *self = Self::Running(ready!(loading.as_mut().poll(cx))?);
        }
        match self {
            Self::Running(worker) => worker.poll(cx, queue),
            Self::Loading(_) => unreachable!(),
        }
    }
}

#[derive(Default)]
pub(crate) struct Dedicated {
    last: u64,
    agent: Option<Agent>,
    queue: VecDeque<Vec<u8>>,
}

impl Dedicated {
    pub(crate) fn submit(
        &mut self, events: &EventPublisher, frame: &str, loader: &str, document: Option<&Document>,
        serial: NonZeroU64, action: WorkerAction,
    ) -> io::Result<Option<WorkerEvent>> {
        if let WorkerAction::Start { reference, kind, environment } = action {
            if self.agent.is_some() || serial.get() <= self.last { return Err(invalid()); }
            self.last = serial.get();
            self.agent = Some(Agent::Loading(Box::pin(launch(
                events.clone(), frame.into(), loader.into(), document.cloned(), reference, kind, environment, serial,
            ))));
            return Ok(None);
        }
        if self.last != serial.get() || self.agent.is_none() { return Err(invalid()); }
        match action {
            WorkerAction::Message(data) if self.queue.len() < MAX_QUEUED => self.queue.push_back(data),
            WorkerAction::Message(_) => {
                self.stop();
                return Ok(Some(WorkerEvent::Exit(WorkerExit::Failed)));
            }
            WorkerAction::Terminate => self.stop(),
            WorkerAction::Start { .. } | WorkerAction::Registration(_) => return Err(invalid()),
        }
        Ok(None)
    }

    fn stop(&mut self) {
        self.agent = None;
        self.queue.clear();
    }

    pub(crate) fn poll(&mut self, cx: &mut Context<'_>) -> Poll<(NonZeroU64, WorkerEvent)> {
        let Some(agent) = self.agent.as_mut() else { return Poll::Pending; };
        let event = match ready!(agent.poll(cx, &mut self.queue)) {
            Ok(event) => event,
            Err(error) if error.get_ref().is_some_and(|cause| cause.is::<InvalidScriptType>()) => {
                WorkerEvent::Exit(WorkerExit::InvalidScriptType)
            }
            Err(_) => WorkerEvent::Exit(WorkerExit::Failed),
        };
        if matches!(event, WorkerEvent::Exit(_)) { self.stop(); }
        let serial = NonZeroU64::new(self.last).expect("a live agent has a serial");
        Poll::Ready((serial, event))
    }
}
