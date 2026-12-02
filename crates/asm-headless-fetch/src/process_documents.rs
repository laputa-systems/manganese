use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::task::Poll;

use smol::channel::{Receiver, Sender};

use crate::network_role::{ClientMessage, InboundResponse, MAX_ACTIVE_REQUESTS, NetworkHead, NetworkRole,
    ProcessResponse, Progress, RequestError, RequestParameters, ServerMessage, Socket};
use crate::resource_fetch::HeadAction;

const MAX_QUEUED_DOCUMENTS: usize = 32;

pub(crate) struct ProcessDocuments {
    requests: Sender<Request>,
    decisions: Sender<Decision>,
}

struct Request {
    url: String,
    parameters: RequestParameters,
    heads: Sender<PendingHead>,
    result: Sender<Result<ProcessResponse, RequestError>>,
}

struct ActiveRequest {
    heads: Sender<PendingHead>,
    result: Sender<Result<ProcessResponse, RequestError>>,
    response: InboundResponse,
    cancelled: bool,
    waits_for_decision: bool,
}

struct PendingHead {
    head: NetworkHead,
    decision_id: Option<u64>,
}

struct Decision {
    id: u64,
    action: HeadAction,
}

impl ProcessDocuments {
    pub(crate) fn start(executor: &smol::LocalExecutor<'_>, role: NetworkRole) -> (Self, smol::Task<io::Result<()>>) {
        let (send, requests) = smol::channel::bounded(MAX_QUEUED_DOCUMENTS);
        let (decisions, controls) = smol::channel::bounded(MAX_ACTIVE_REQUESTS);
        (Self { requests: send, decisions }, executor.spawn(serve(requests, controls, role)))
    }

    pub(crate) async fn request(&self, url: &str, parameters: RequestParameters, mut observe: impl FnMut(NetworkHead) -> io::Result<HeadAction>)
        -> Result<ProcessResponse, RequestError> {
        let (heads, head) = smol::channel::bounded(1);
        let (result, completed) = smol::channel::bounded(1);
        self.requests.send(Request { url: url.into(), parameters, heads, result }).await.map_err(|_| service_closed())?;
        let incoming = smol::future::or(async { Ok(head.recv().await) }, async { Err(completed.recv().await) }).await;
        match incoming {
            Ok(first) => {
                if let Ok(first) = first { self.observe(first, &mut observe).await?; }
                completed.recv().await
            }
            Err(result) => {
                if let Ok(first) = head.try_recv() { self.observe(first, &mut observe).await?; }
                result
            }
        }.map_err(|_| service_closed())?
    }

    async fn observe(&self, pending: PendingHead, observe: &mut impl FnMut(NetworkHead) -> io::Result<HeadAction>) -> io::Result<()> {
        let action = observe(pending.head)?;
        if let Some(id) = pending.decision_id {
            self.decisions.send(Decision { id, action }).await.map_err(|_| service_closed())?;
        }
        Ok(())
    }

    pub(crate) fn close(&self) { self.requests.close(); }
}

async fn serve(requests: Receiver<Request>, decisions: Receiver<Decision>, role: NetworkRole) -> io::Result<()> {
    let (socket, process, sequence) = role.into_session();
    let result = {
        let executor = smol::LocalExecutor::new();
        let (send, replies) = smol::channel::bounded(1);
        let read = executor.spawn(socket.forward(send));
        let result = executor.run(dispatch(&socket, requests, decisions, replies, sequence)).await;
        drop(read);
        result
    };
    drop(socket);
    let status = smol::unblock(move || process.finish()).await;
    result?;
    let status = status?;
    if status.success() { Ok(()) } else { Err(io::Error::other(format!("network process exited with {status}"))) }
}

enum Event {
    Requested(Result<Request, smol::channel::RecvError>),
    Peer(io::Result<Option<ServerMessage>>),
    Cancel(u64),
    Decide(Decision),
}

async fn dispatch(socket: &Socket, requests: Receiver<Request>, decisions: Receiver<Decision>, replies: Receiver<io::Result<Option<ServerMessage>>>,
    mut sequence: u64) -> io::Result<()> {
    let mut active: HashMap<u64, ActiveRequest> = HashMap::new();
    loop {
        let queued = async {
            if active.len() < MAX_ACTIVE_REQUESTS { Event::Requested(requests.recv().await) }
            else { std::future::pending().await }
        };
        let reply = async { Event::Peer(replies.recv().await.unwrap_or_else(|_| Err(service_closed()))) };
        let decision = async {
            if let Ok(decision) = decisions.recv().await { Event::Decide(decision) }
            else { std::future::pending().await }
        };
        let cancel = async {
            let mut waits: Vec<_> = active.iter().filter(|(_, request)| !request.cancelled)
                .map(|(&id, request)| (id, Box::pin(request.result.closed()))).collect();
            std::future::poll_fn(|cx| {
                for (id, closed) in &mut waits {
                    if closed.as_mut().poll(cx).is_ready() { return Poll::Ready(Event::Cancel(*id)); }
                }
                Poll::Pending
            }).await
        };
        match smol::future::or(cancel, smol::future::or(decision, smol::future::or(reply, queued))).await {
            Event::Requested(Err(_)) => return Ok(()),
            Event::Requested(Ok(Request { url, parameters, heads, result })) => {
                if result.is_closed() { continue; }
                sequence = sequence.checked_add(1).ok_or_else(|| io::Error::other("network request IDs exhausted"))?;
                let waits_for_decision = parameters.waits_for_head_decision();
                socket.send(&ClientMessage::Fetch { id: sequence, url, parameters }).await?;
                active.insert(sequence, ActiveRequest { heads, result, response: InboundResponse::default(), cancelled: false, waits_for_decision });
            }
            Event::Cancel(id) => {
                let request = active.get_mut(&id).expect("only active requests can be cancelled");
                request.cancelled = true;
                request.response = InboundResponse::default();
                socket.send(&ClientMessage::Cancel { id }).await?;
            }
            Event::Decide(Decision { id, action }) => {
                if let Some(request) = active.get_mut(&id) && request.waits_for_decision && !request.cancelled {
                    request.waits_for_decision = false;
                    socket.send(&ClientMessage::Decide { id, action }).await?;
                }
            }
            Event::Peer(reply) => {
                let message = reply?.ok_or_else(service_closed)?;
                let id = message.id();
                let request = active.get_mut(&id).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "wrong network request ID"))?;
                if request.cancelled {
                    if matches!(message, ServerMessage::Finished { .. } | ServerMessage::Failed { .. } | ServerMessage::Cancelled { .. }) {
                        active.remove(&id);
                    }
                    continue;
                }
                match request.response.accept(message)? {
                    Progress::Head(head) => { let _ = request.heads.try_send(PendingHead { head, decision_id: request.waits_for_decision.then_some(id) }); }
                    Progress::Body => (),
                    Progress::Complete(Err(RequestError::Cancelled)) => {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, "the network role cancelled without a request"));
                    }
                    Progress::Complete(result) => {
                        let request = active.remove(&id).expect("the completed request was active");
                        let _ = request.result.try_send(result);
                    }
                }
            }
        }
    }
}

fn service_closed() -> io::Error { io::Error::new(io::ErrorKind::BrokenPipe, "the network document service closed") }
