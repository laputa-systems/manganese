use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::sync::{Arc, OnceLock};
use std::task::Poll;
use std::time::Duration;

use devtools_endpoint::endpoint::{DocumentCapture, monotonic_timestamp};
use diagnostics::Collector;
use smol::channel::{Receiver, Sender};

use crate::network_role::{BODY_FRAME, BodyDelivery, ClientMessage, InboundResponse, MAX_ACTIVE_REQUESTS, NetworkRole,
    ProcessFailure, ProcessResponse, Progress, RequestError, RequestParameters, ServerMessage, Socket, TransportHead};
use crate::resource_fetch::HeadAction;
use crate::network_trace::browser_mark;

const MAX_QUEUED_DOCUMENTS: usize = 32;
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) struct ProcessDocuments {
    requests: Sender<Request>,
    controls: Sender<Control>,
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
    download: DownloadState,
    document_capture: Option<DocumentCapture>,
    trace: Option<&'a Collector>,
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
}

enum Control {
    Decide { id: u64, action: HeadAction },
    DownloadCredit { id: u64 },
}

impl ProcessDocuments {
    pub(crate) fn start(executor: &smol::LocalExecutor<'_>, role: NetworkRole, diagnostics: Arc<OnceLock<Collector>>)
        -> (Self, smol::Task<io::Result<()>>) {
        let (send, requests) = smol::channel::bounded(MAX_QUEUED_DOCUMENTS);
        let (controls, receive) = smol::channel::bounded(MAX_ACTIVE_REQUESTS);
        (Self { requests: send, controls }, executor.spawn(serve(requests, receive, role, diagnostics)))
    }

    pub(crate) async fn request(&self, url: &str, parameters: RequestParameters, mut observe: impl FnMut(TransportHead) -> io::Result<HeadAction>)
        -> Result<ProcessResponse, RequestError> {
        self.request_with_download(url, parameters, None, |response| std::future::ready(observe(response)), |_| async { Err(protocol("unexpected download data")) })
            .await.map_err(|failure| failure.error)
    }

    pub(crate) async fn request_with_download<H, B>(&self, url: &str, parameters: RequestParameters, document_capture: Option<DocumentCapture>,
        mut observe: impl FnMut(TransportHead) -> H, mut consume: impl FnMut(Vec<u8>) -> B)
        -> Result<ProcessResponse, ProcessFailure>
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
                    if let Ok(Notice::Head { response, .. }) = notices.try_recv() { observe(response).await?; }
                    return result.map_err(|_| service_closed())?;
                }
            };
            let control = match notice {
                Notice::Head { response, decision_id } => {
                    let action = observe(response).await?;
                    decision_id.map(|id| Control::Decide { id, action })
                }
                Notice::DownloadData { id, bytes } => {
                    consume(bytes).await?;
                    Some(Control::DownloadCredit { id })
                }
            };
            if let Some(control) = control {
                self.controls.send(control).await.map_err(|_| service_closed())?;
            }
        }
    }

    pub(crate) fn close(&self) { self.requests.close(); }
}

async fn serve(requests: Receiver<Request>, controls: Receiver<Control>, role: NetworkRole, diagnostics: Arc<OnceLock<Collector>>) -> io::Result<()> {
    let pid = role.pid();
    let (socket, process, sequence) = role.into_session();
    let result = {
        let executor = smol::LocalExecutor::new();
        let (send, replies) = smol::channel::bounded(1);
        let read = executor.spawn(socket.forward(send));
        let result = executor.run(dispatch(&socket, requests, controls, replies, sequence, pid, &diagnostics)).await;
        drop(read);
        result
    };
    drop(socket);
    if let Err(error) = result {
        let _ = smol::unblock(move || process.terminate()).await;
        return Err(error);
    }
    let status = smol::unblock(move || process.finish()).await?;
    if status.success() { Ok(()) } else { Err(io::Error::other(format!("network process exited with {status}"))) }
}

enum Event {
    Requested(Result<Request, smol::channel::RecvError>),
    Peer(io::Result<Option<ServerMessage>>),
    Cancel(u64),
    Control(Control),
}

async fn dispatch(socket: &Socket, requests: Receiver<Request>, controls: Receiver<Control>, replies: Receiver<io::Result<Option<ServerMessage>>>,
    mut sequence: u64, pid: u32, diagnostics: &OnceLock<Collector>) -> io::Result<()> {
    let mut active: HashMap<u64, ActiveRequest<'_>> = HashMap::new();
    loop {
        let queued = async {
            if active.len() < MAX_ACTIVE_REQUESTS { Event::Requested(requests.recv().await) }
            else { std::future::pending().await }
        };
        let reply = async { Event::Peer(replies.recv().await.unwrap_or_else(|_| Err(service_closed()))) };
        let control = async {
            if let Ok(control) = controls.recv().await { Event::Control(control) }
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
        match smol::future::or(cancel, smol::future::or(control, smol::future::or(reply, queued))).await {
            Event::Requested(Err(_)) => {
                socket.close_writes()?;
                let drain = async {
                    while replies.recv().await.map_err(|_| service_closed())??.is_some() {}
                    Ok(())
                };
                let timeout = async {
                    smol::Timer::after(SHUTDOWN_TIMEOUT).await;
                    Err(io::Error::new(io::ErrorKind::TimedOut, "the network process did not close its socket"))
                };
                return smol::future::or(drain, timeout).await;
            }
            Event::Requested(Ok(Request { url, parameters, notices, result, document_capture })) => {
                if result.is_closed() { continue; }
                sequence = sequence.checked_add(1).ok_or_else(|| io::Error::other("network request IDs exhausted"))?;
                let waits_for_decision = parameters.waits_for_head_decision();
                let download = if parameters.can_stream_download() { DownloadState::Available } else { DownloadState::Unsupported };
                let response = InboundResponse::for_request(&parameters);
                let trace = diagnostics.get();
                if let Some(collector) = trace { browser_mark(collector, sequence, "browser.request_submitted"); }
                socket.send(&ClientMessage::Fetch { id: sequence, url, parameters, trace: trace.is_some() }).await?;
                active.insert(sequence, ActiveRequest { notices, result, response, cancelled: false,
                    waits_for_decision, download, document_capture, trace });
            }
            Event::Cancel(id) => {
                let request = active.get_mut(&id).expect("only active requests can be cancelled");
                request.cancelled = true;
                request.response = InboundResponse::default();
                request.mark(id, "browser.cancel_requested");
                socket.send(&ClientMessage::Cancel { id }).await?;
            }
            Event::Control(Control::Decide { id, action }) => {
                if let Some(request) = active.get_mut(&id) && request.waits_for_decision && !request.cancelled {
                    request.waits_for_decision = false;
                    socket.send(&ClientMessage::Decide { id, action }).await?;
                }
            }
            Event::Control(Control::DownloadCredit { id }) => {
                if let Some(request) = active.get_mut(&id) && !request.cancelled {
                    if request.download != DownloadState::WaitingForCredit { return Err(protocol("unexpected download credit")); }
                    request.download = DownloadState::Streaming;
                    socket.send(&ClientMessage::DownloadCredit { id }).await?;
                }
            }
            Event::Peer(reply) => {
                let message = reply?.ok_or_else(service_closed)?;
                let id = message.id();
                let request = active.get_mut(&id).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "wrong network request ID"))?;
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
                if let ServerMessage::DownloadData { bytes, .. } = message {
                    if request.download != DownloadState::Streaming || bytes.is_empty() || bytes.len() > BODY_FRAME {
                        return Err(protocol("unexpected download data"));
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
                        if response.delivery == BodyDelivery::Download {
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

fn protocol(message: &'static str) -> io::Error { io::Error::new(io::ErrorKind::InvalidData, message) }

fn service_closed() -> io::Error { io::Error::new(io::ErrorKind::BrokenPipe, "the network document service closed") }
