use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::io;
use std::sync::{Arc, OnceLock};
use std::task::Poll;
use std::time::Instant;

use devtools_endpoint::endpoint::{DocumentCapture, monotonic_timestamp};
use diagnostics::Collector;
use smol::channel::{Receiver, Sender};

use crate::network_role::{BODY_FRAME, BodyDelivery, ClientMessage, InboundResponse, MAX_ACTIVE_REQUESTS, NetworkContextHeaders, NetworkRole,
    ProcessFailure, ProcessResponse, Progress, RequestError, RequestParameters, SHUTDOWN_TIMEOUT, ServerMessage,
    Socket, TransportHead, wait_for_worker_exit};
use crate::resource_fetch::HeadAction;
use crate::network_trace::browser_mark;
use crate::network_role::browser_binding::{BrowserNative, NativeNotice};
use crate::network_role::{DocumentRedirect, DocumentResponseMetadata, InboundParcel};

const MAX_QUEUED_DOCUMENTS: usize = 32;

pub(crate) struct ProcessDocuments {
    pub(crate) headers: Option<NetworkContextHeaders>,
    requests: Sender<Request>,
    native: Sender<NativeRequest>,
    controls: Sender<Control>,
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
    NativeFollow { loader: u64 },
}

impl ProcessDocuments {
    pub(crate) fn start(executor: &smol::LocalExecutor<'_>, role: NetworkRole, diagnostics: Arc<OnceLock<Collector>>)
        -> (Self, smol::Task<io::Result<()>>) {
        let (send, requests) = smol::channel::bounded(MAX_QUEUED_DOCUMENTS);
        let (native, native_requests) = smol::channel::bounded(MAX_QUEUED_DOCUMENTS);
        let (controls, receive) = smol::channel::bounded(MAX_ACTIVE_REQUESTS);
        (Self { headers: role.context_headers().cloned(), requests: send, native, controls }, executor.spawn(serve(requests, native_requests, receive, role, diagnostics)))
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

    pub(crate) fn close(&self) { self.requests.close(); self.native.close(); self.controls.close(); }
}

async fn serve(requests: Receiver<Request>, native: Receiver<NativeRequest>, controls: Receiver<Control>, role: NetworkRole, diagnostics: Arc<OnceLock<Collector>>) -> io::Result<()> {
    let pid = role.pid();
    let (socket, process, sequence) = role.into_session();
    let result = {
        let executor = smol::LocalExecutor::new();
        let (send, replies) = smol::channel::bounded(1);
        let read = executor.spawn(socket.forward(send));
        let result = executor.run(dispatch(&socket, requests, native, controls, replies, sequence, pid, &diagnostics)).await;
        drop(read);
        result
    };
    drop(socket);
    let deadline = match result {
        Ok(deadline) => deadline,
        Err(error) => {
            let _ = smol::unblock(move || process.terminate()).await;
            return Err(error);
        }
    };
    let status = wait_for_worker_exit(process, deadline).await?;
    if status.success() { Ok(()) } else { Err(io::Error::other(format!("network process exited with {status}"))) }
}

enum Event {
    Requested(Result<Request, smol::channel::RecvError>),
    Native(Result<NativeRequest, smol::channel::RecvError>),
    CancelNative(u64),
    Shutdown,
    Peer(io::Result<Option<ServerMessage>>),
    Cancel(u64),
    Control(Control),
}

async fn dispatch(socket: &Socket, requests: Receiver<Request>, native: Receiver<NativeRequest>, controls: Receiver<Control>, replies: Receiver<io::Result<Option<ServerMessage>>>,
    mut sequence: u64, pid: u32, diagnostics: &OnceLock<Collector>) -> io::Result<Instant> {
    let mut active: HashMap<u64, ActiveRequest<'_>> = HashMap::new();
    let mut documents = HashMap::<u64, BrowserNative>::new();
    let mut native_cookies = false;
    let mut companion_routes = HashSet::new();
    loop {
        let queued = async {
            if active.len() + documents.len() < MAX_ACTIVE_REQUESTS {
                smol::future::or(async { Event::Requested(requests.recv().await) }, async { Event::Native(native.recv().await) }).await
            }
            else { std::future::pending().await }
        };
        let reply = async { Event::Peer(replies.recv().await.unwrap_or_else(|_| Err(service_closed()))) };
        let control = async {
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
        match smol::future::or(cancel, smol::future::or(control, smol::future::or(reply, queued))).await {
            Event::Shutdown | Event::Requested(Err(_)) | Event::Native(Err(_)) => {
                let deadline = Instant::now() + SHUTDOWN_TIMEOUT;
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
            Event::Requested(Ok(Request { url, parameters, notices, result, document_capture })) => {
                if result.is_closed() { continue; }
                sequence = sequence.checked_add(1).ok_or_else(|| io::Error::other("network request IDs exhausted"))?;
                let waits_for_decision = parameters.waits_for_head_decision();
                let download = if parameters.has_stream_credit() { DownloadState::Available } else { DownloadState::Unsupported };
                let response = InboundResponse::for_request(&parameters);
                let trace = diagnostics.get();
                if let Some(collector) = trace { browser_mark(collector, sequence, "browser.request_submitted"); }
                let native = match (&parameters, socket.document_context()) {
                    (RequestParameters::Document { fields, transfer, capture_cache_body }, Some(context)) => fields.factory_payload(&url, context)
                        .map(|payload| (payload, crate::network_role::DocumentCompanion { id: sequence, transfer: *transfer,
                            capture_cache_body: *capture_cache_body, cookie_line: fields.cookie_line().to_vec(), trace: trace.is_some() })),
                    _ => None,
                };
                if let Some((payload, companion)) = native {
                    let (loader, client) = socket.start_document_with_companion(&payload, Some(companion)).await?;
                    companion_routes.insert(loader);
                    companion_routes.insert(client);
                } else {
                    socket.send(&ClientMessage::Fetch { id: sequence, url, parameters, trace: trace.is_some() }).await?;
                }
                active.insert(sequence, ActiveRequest { notices, result, response, cancelled: false,
                    waits_for_decision, download, document_capture, trace });
            }
            Event::Native(Ok(request)) => {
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
                    socket.send(&ClientMessage::DownloadCredit { id }).await?;
                }
            }
            Event::Peer(reply) => {
                let message = reply?.ok_or_else(service_closed)?;
                if let ServerMessage::Native(parcel) = message {
                    if let InboundParcel::Closed(close) = &*parcel && companion_routes.remove(&close.sublink) {
                        if close.sequence_length != 0 { return Err(protocol("unexpected companion route sequence")); }
                        socket.close_document_route(close.sublink, 0).await?;
                        socket.retire_document_route(close.sublink)?;
                        continue;
                    }
                    let route = match &*parcel {
                        InboundParcel::Closed(close) => close.sublink,
                        InboundParcel::ClientNotification(parcel, _) => parcel.sublink,
                        InboundParcel::DocumentResponse(pipe) => pipe.routing.sublink,
                        _ => return Err(protocol("unexpected native browser message")),
                    };
                    let document = documents.values_mut().find(|doc| doc.contains(route)).ok_or_else(|| protocol("unknown native document route"))?;
                    if document.accept(socket, *parcel).await? {
                        let loader = document.loader;
                        documents.remove(&loader).expect("completed native request").finish(socket).await?;
                    }
                    continue;
                }
                if let ServerMessage::NativeCookies { loader, target, values } = message {
                    documents.get_mut(&loader).ok_or_else(|| protocol("unknown native cookie observation route"))?.observe_cookies(loader, &target, values)?;
                    continue;
                }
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

fn protocol(message: &'static str) -> io::Error { io::Error::new(io::ErrorKind::InvalidData, message) }

fn service_closed() -> io::Error { io::Error::new(io::ErrorKind::BrokenPipe, "the network document service closed") }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cdp, navigation_request_info};
    use crate::test_support::{RelayMode, fixture_tls, spawn_relay};
    use crate::network_role::{NetworkRole, RequestFields, RequestParameters};
    use std::process::Command;
    use std::time::Duration;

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

    fn parameters(url: &str) -> RequestParameters {
        RequestParameters::StreamedResource { fields: RequestFields::from_info(navigation_request_info(url), None), pool_key: None }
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
                    HeadAction::Read => unreachable!(),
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
