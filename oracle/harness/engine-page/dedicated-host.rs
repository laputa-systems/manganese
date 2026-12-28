//! A worker never shares the document's command channel or execution deadline.
use std::collections::VecDeque;
use std::io;
use std::num::NonZeroU64;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use devtools_endpoint::endpoint::EventPublisher;
use smol::{Async, Timer};
use url_parser::Position;
use web_protocol::{FromPage, MAX_PACKET, RequestKind, ToPage, WorkerAction, WorkerEvent};

use crate::browser::Page;
use crate::child::{Role, Worker};
use crate::devtools::WorkerEvaluation;
use devtools_endpoint::handler::worker::Registration;
use crate::identity::PageIdentity;
use crate::packet;
use super::{Document, policy, subresource};

pub(crate) const MAX_QUEUED: usize = 16;

fn invalid() -> io::Error { io::ErrorKind::InvalidData.into() }

async fn launch(
    events: EventPublisher, frame: String, loader: String, document: Option<Document>,
    reference: String, name: String, environment: Vec<u8>, serial: NonZeroU64,
) -> io::Result<Running> {
    let document = document.ok_or(io::ErrorKind::PermissionDenied)?;
    let url = document.url.join(&reference).map_err(|_| invalid())?;
    policy(&url, Some(&document.url))?;
    if url.scheme() != "http" || url.fragment().is_some() || url[Position::BeforePath..] != reference {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let selected = events.selected_user_agent(&frame, None);
    let identity = PageIdentity::resolve(selected.as_deref()).map_err(io::Error::other)?.navigator;
    let response = subresource(events.clone(), frame.clone(), loader, Some(document), RequestKind::Script, reference).await?;
    if response.url != url || !(200..300).contains(&response.status) { return Err(invalid()); }
    let event = WorkerEvent::Run {
        address: url.as_str().to_owned(), name: name.clone(), environment, bytes: response.body.len().try_into().map_err(|_| invalid())?,
    };
    let process = Async::new(Worker::spawn(Role::Dedicated)?)?;
    let setup = ToPage::SetIdentity { id: NonZeroU64::MIN, identity };
    let mut initial = Turn::send(process.get_ref(), setup, None)?;
    let (reply, _) = std::future::poll_fn(|cx| initial.reply(&process, cx)).await?;
    if !matches!(reply, FromPage::IdentitySet { .. }) { return Err(invalid()); }
    let mut target = events.dedicated_worker(frame, url.into(), name)?;
    smol::future::or(
        async { target.resume().await; Ok::<_, io::Error>(()) },
        async { Timer::after(Duration::from_secs(10)).await; Err(io::ErrorKind::TimedOut.into()) },
    ).await?;
    let request = ToPage::Worker { id: NonZeroU64::new(2).unwrap(), serial, event };
    let turn = Turn::send(process.get_ref(), request, Some(&response.body))?;
    Ok(Running { process, target, evaluation: None, exception_id: 0, serial, next: NonZeroU64::new(3).unwrap(), turn })
}

enum Turn {
    Waiting { request: ToPage, deadline: Timer },
    Idle(Option<Timer>),
}

impl Turn {
    fn send(process: &Worker, request: ToPage, body: Option<&[u8]>) -> io::Result<Self> {
        let data = request.encode().map_err(|_| invalid())?;
        packet::send(process, &data, request.attachment_len().map_err(|_| invalid())?, body)?;
        Ok(Self::Waiting { request, deadline: Timer::after(Duration::from_secs(10)) })
    }

    fn reply(&mut self, process: &Async<Worker>, cx: &mut Context<'_>) -> Poll<io::Result<(FromPage, Option<Vec<u8>>)>> {
        let Self::Waiting { request, deadline } = self else { return Poll::Ready(Err(invalid())); };
        if Pin::new(deadline).poll(cx).is_ready() { return Poll::Ready(Err(io::ErrorKind::TimedOut.into())); }
        let (reply, attachment) = ready!(receive(process, cx))?;
        reply.validate_reply(request).map_err(|_| invalid())?;
        let data = packet::read_attachment(attachment, reply.attachment_len().map_err(|_| invalid())?)?;
        Poll::Ready(Ok((reply, data)))
    }
}

struct Running {
    process: Async<Worker>,
    target: Registration,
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
    fn issue(&mut self, request: ToPage) -> io::Result<()> {
        self.next = self.next.checked_add(1).ok_or_else(invalid)?;
        self.turn = Turn::send(self.process.get_ref(), request, None)?;
        Ok(())
    }

    fn poll(&mut self, cx: &mut Context<'_>, queue: &mut VecDeque<Vec<u8>>) -> Poll<io::Result<WorkerEvent>> {
        loop {
            if let Turn::Idle(timer) = &mut self.turn {
                if let Some(bytes) = queue.pop_front() {
                    let event = WorkerEvent::Message(bytes);
                    self.issue(ToPage::Worker { id: self.next, serial: self.serial, event })?;
                    continue;
                }
                if let Some(timer) = timer && Pin::new(timer).poll(cx).is_ready() {
                    self.issue(ToPage::TakeRequest { id: self.next })?;
                    continue;
                }
                if let Poll::Ready(Some(command)) = self.target.poll(cx) {
                    if !command.client().is_active() { continue; }
                    if let Some((evaluation, script)) = WorkerEvaluation::start(command, self.target.unique()) {
                        let request = ToPage::EvaluateByValue { id: self.next, bytes: script.len() as u32 };
                        self.next = self.next.checked_add(1).ok_or_else(invalid)?;
                        self.turn = Turn::send(self.process.get_ref(), request, Some(&script))?;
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
                FromPage::Idle { .. } => self.turn = Turn::Idle(None),
                FromPage::WakeAfter { milliseconds, .. } => {
                    self.turn = Turn::Idle(Some(Timer::after(Duration::from_millis(u64::from(milliseconds.get())))));
                }
                FromPage::Worker { serial, action, .. } if serial == self.serial => match action {
                    WorkerAction::Message(data) => {
                        self.issue(ToPage::TakeRequest { id: self.next })?;
                        return Poll::Ready(Ok(WorkerEvent::Message(data)));
                    }
                    WorkerAction::Terminate => return Poll::Ready(Ok(WorkerEvent::Closed)),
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
        if let WorkerAction::Start { reference, name, environment } = action {
            if self.agent.is_some() || serial.get() <= self.last { return Err(invalid()); }
            self.last = serial.get();
            self.agent = Some(Agent::Loading(Box::pin(launch(
                events.clone(), frame.into(), loader.into(), document.cloned(), reference, name, environment, serial,
            ))));
            return Ok(None);
        }
        if self.last != serial.get() || self.agent.is_none() { return Err(invalid()); }
        match action {
            WorkerAction::Message(data) if self.queue.len() < MAX_QUEUED => self.queue.push_back(data),
            WorkerAction::Message(_) => {
                self.stop();
                return Ok(Some(WorkerEvent::Failed));
            }
            WorkerAction::Terminate => self.stop(),
            WorkerAction::Start { .. } => return Err(invalid()),
        }
        Ok(None)
    }

    fn stop(&mut self) {
        self.agent = None;
        self.queue.clear();
    }

    pub(crate) fn poll(&mut self, cx: &mut Context<'_>) -> Poll<(NonZeroU64, WorkerEvent)> {
        let Some(agent) = self.agent.as_mut() else { return Poll::Pending; };
        let event = ready!(agent.poll(cx, &mut self.queue)).unwrap_or(WorkerEvent::Failed);
        if matches!(event, WorkerEvent::Closed | WorkerEvent::Failed) { self.stop(); }
        let serial = NonZeroU64::new(self.last).expect("a live agent has a serial");
        Poll::Ready((serial, event))
    }
}
