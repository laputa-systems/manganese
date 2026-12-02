use std::fmt;
use std::io;
use std::net::{Shutdown, SocketAddr};
use std::os::unix::net::UnixStream;
use std::pin::pin;
use std::process::{Command, ExitStatus};
use std::sync::Arc;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use smol::Async;
use smol::io::{AsyncReadExt, AsyncWriteExt};
use tls_client::BrowserTls;

use crate::{CancellableHttpsRequest, Cdp, ConnectionCounter, FetchError, NetLog, NetworkResponse};
use http1::request::CacheLoad;

const BODY_FRAME: usize = 64 * 1024;
const MAX_DOCUMENT_BYTES: usize = 64 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
enum ClientMessage {
    Fetch { id: u64, url: String, parameters: Option<DocumentParameters> },
    Cancel { id: u64 },
}

#[derive(Serialize, Deserialize)]
enum ServerMessage {
    Head { id: u64, head: NetworkHead },
    Data { id: u64, bytes: Vec<u8> },
    Finished { id: u64, encoded_length: usize },
    Failed { id: u64, code: i32 },
    Cancelled { id: u64 },
}

#[derive(Serialize, Deserialize)]
pub(crate) struct DocumentParameters {
    cache_load: RequestCacheLoad,
    pub(crate) cookie_line: Vec<u8>,
    pub(crate) referrer: Option<String>,
}

#[derive(Serialize, Deserialize)]
enum RequestCacheLoad { Normal, Bypass, Validate }

impl DocumentParameters {
    pub(crate) fn new(cache_load: CacheLoad, cookie_line: Vec<u8>, referrer: Option<String>) -> Self {
        let cache_load = match cache_load {
            CacheLoad::Normal => RequestCacheLoad::Normal,
            CacheLoad::BypassCache => RequestCacheLoad::Bypass,
            CacheLoad::ValidateCache => RequestCacheLoad::Validate,
        };
        Self { cache_load, cookie_line, referrer }
    }

    fn headers(self) -> crate::DocumentHeaders {
        let cache_load = match self.cache_load {
            RequestCacheLoad::Normal => CacheLoad::Normal,
            RequestCacheLoad::Bypass => CacheLoad::BypassCache,
            RequestCacheLoad::Validate => CacheLoad::ValidateCache,
        };
        crate::DocumentHeaders { download: None, cache: None, cache_load, cookie_line: self.cookie_line, referrer: self.referrer }
    }
}

pub(crate) struct ProcessResponse {
    pub(crate) response: NetworkResponse,
    pub(crate) encoded_length: usize,
}

/// The verified response metadata handed to the browser before reading completes.
#[derive(Clone, Serialize, Deserialize)]
pub struct NetworkHead {
    /// HTTP response status code.
    pub status: i32,
    /// HTTP/1 reason phrase, empty for HTTP/2.
    pub status_text: String,
    /// Negotiated response protocol name.
    pub protocol: String,
    /// Media type derived from the received head.
    pub mime_type: String,
    /// Received field names and values, including duplicates.
    pub headers: Vec<(Vec<u8>, Vec<u8>)>,
    /// The chain accepted by the network role's TLS verifier.
    pub verified_chain: Option<Vec<Vec<u8>>>,
}

impl fmt::Debug for NetworkHead {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NetworkHead").field("status", &self.status).field("protocol", &self.protocol)
            .field("headers", &self.headers.len()).finish_non_exhaustive()
    }
}

impl ServerMessage {
    fn id(&self) -> u64 {
        match self {
            Self::Head { id, .. } | Self::Data { id, .. } | Self::Finished { id, .. }
            | Self::Failed { id, .. } | Self::Cancelled { id } => *id,
        }
    }
}

/// Why a request through the separate network role ended.
#[derive(Debug)]
pub enum RequestError {
    Control(io::Error),
    Network(i32),
    Cancelled,
}

impl fmt::Display for RequestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Control(error) => write!(f, "network process control channel: {error}"),
            Self::Network(code) => f.write_str(&crate::cdp::error_text(*code)),
            Self::Cancelled => f.write_str("network process request cancelled"),
        }
    }
}

impl std::error::Error for RequestError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self { Self::Control(error) => Some(error), _ => None }
    }
}

impl From<io::Error> for RequestError {
    fn from(error: io::Error) -> Self { Self::Control(error) }
}

/// The browser's control connection to an execed network process.
#[derive(Debug)]
pub struct NetworkRole {
    socket: Socket,
    process: services::ProcessGuard,
    sequence: u64,
}

impl NetworkRole {
    /// Starts the supplied executable in its network role, with a private control connection on stdin.
    ///
    /// # Errors
    /// Returns an I/O error when the connection cannot be opened or the process cannot be started.
    pub fn spawn(command: Command) -> io::Result<Self> {
        let (channel, process) = services::NetworkProcess::spawn(command)?.into_parts();
        let socket = Socket(Async::new(channel.into_stream())?);
        Ok(Self { socket, process, sequence: 0 })
    }

    /// Returns the network process ID.
    pub fn pid(&self) -> u32 { self.process.id() }

    /// Requests a document using the worker's configured relay and trust policy.
    /// A fired deadline cancels the request and drains its terminal message before returning.
    ///
    /// # Errors
    /// Returns a transport, cancellation or control-channel error.
    pub async fn fetch(&mut self, url: &str, deadline: runtime::Deadline) -> Result<NetworkResponse, RequestError> {
        self.fetch_with_head(url, deadline, |_| {}).await
    }

    /// Requests a document and reports the final response head as soon as it arrives.
    ///
    /// # Errors
    /// Returns the same errors as [`Self::fetch`], including failures after the response head.
    pub async fn fetch_with_head(&mut self, url: &str, deadline: runtime::Deadline, observe: impl FnMut(&NetworkHead)) -> Result<NetworkResponse, RequestError> {
        self.fetch_configured(url, None, deadline, observe).await.map(|reply| reply.response)
    }

    pub(crate) async fn fetch_configured(&mut self, url: &str, parameters: Option<DocumentParameters>, deadline: runtime::Deadline,
        mut observe: impl FnMut(&NetworkHead)) -> Result<ProcessResponse, RequestError> {
        let mut deadline = pin!(deadline.wait());
        if smol::future::poll_once(deadline.as_mut()).await.is_some() { return Err(RequestError::Cancelled); }
        self.sequence = self.sequence.checked_add(1).ok_or_else(|| io::Error::other("network request IDs exhausted"))?;
        let id = self.sequence;
        let mut pending = PendingRequest { socket: &self.socket, completed: false };
        self.socket.send(&ClientMessage::Fetch { id, url: url.to_owned(), parameters }).await?;
        let mut cancelled = false;
        let mut response: Option<NetworkResponse> = None;
        let result = loop {
            let mut receive = pin!(self.socket.receive::<ServerMessage>());
            let next = if cancelled { receive.await } else {
                let received = smol::future::or(async { let _ = deadline.as_mut().await; None },
                    async { Some(receive.as_mut().await) }).await;
                match received {
                    Some(message) => message,
                    None => {
                        cancelled = true;
                        self.socket.send(&ClientMessage::Cancel { id }).await?;
                        receive.await
                    }
                }
            }?.ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))?;
            if next.id() != id { return Err(protocol("wrong network request ID").into()); }
            match next {
                ServerMessage::Head { head, .. } if response.is_none() => {
                    if !cancelled { observe(&head); }
                    response = Some(NetworkResponse { status: head.status, headers: head.headers, body: Vec::new() });
                }
                ServerMessage::Data { bytes, .. } => {
                    let current = response.as_mut().ok_or_else(|| protocol("network data precedes its head"))?;
                    if bytes.len() > BODY_FRAME || bytes.len() > MAX_DOCUMENT_BYTES - current.body.len() {
                        return Err(protocol("network document exceeds its body limit").into());
                    }
                    current.body.extend(bytes);
                }
                ServerMessage::Finished { encoded_length, .. } => {
                    let response = response.ok_or_else(|| protocol("the network response has no head"))?;
                    break Ok(ProcessResponse { response, encoded_length });
                }
                ServerMessage::Failed { code, .. } => break Err(RequestError::Network(code)),
                ServerMessage::Cancelled { .. } if cancelled => break Err(RequestError::Cancelled),
                _ => return Err(protocol("unexpected network response").into()),
            }
        };
        pending.completed = true;
        if cancelled { return Err(RequestError::Cancelled); }
        result
    }

    /// Closes the control connection and waits for the child to exit.
    ///
    /// # Errors
    /// Returns an I/O error if the child cannot be reaped.
    pub fn close(self) -> io::Result<ExitStatus> {
        drop(self.socket);
        self.process.finish()
    }
}

struct PendingRequest<'a> {
    socket: &'a Socket,
    completed: bool,
}

impl Drop for PendingRequest<'_> {
    fn drop(&mut self) {
        if !self.completed { let _ = self.socket.0.get_ref().shutdown(Shutdown::Both); }
    }
}

#[derive(Debug)]
struct Socket(Async<UnixStream>);

impl Socket {
    async fn send(&self, message: &impl Serialize) -> io::Result<()> {
        let payload = serde_json_lenient::to_vec(message).map_err(|cause| io::Error::new(io::ErrorKind::InvalidData, cause))?;
        let mut stream = &self.0;
        stream.write_all(&services::encode_length(payload.len())?).await?;
        stream.write_all(&payload).await
    }

    async fn receive<T: DeserializeOwned>(&self) -> io::Result<Option<T>> {
        let mut stream = &self.0;
        let mut header = [0u8; 4];
        if stream.read(&mut header[..1]).await? == 0 { return Ok(None); }
        stream.read_exact(&mut header[1..]).await?;
        let mut bytes = vec![0; services::decode_length(header)?];
        stream.read_exact(&mut bytes).await?;
        serde_json_lenient::from_slice(&bytes).map(Some).map_err(|cause| io::Error::new(io::ErrorKind::InvalidData, cause))
    }
}

/// Runs the execed network role using a relay and trust configuration chosen at launch.
///
/// # Errors
/// Returns an error for a malformed control session or a failure to establish its inherited socket.
pub fn serve(relay: SocketAddr, tls: BrowserTls) -> io::Result<()> {
    let socket = Socket(Async::new(services::Channel::attach_stdin()?.into_stream())?);
    let counter = Arc::new(ConnectionCounter::default());
    let executor = smol::LocalExecutor::new();
    let (tx, rx) = smol::channel::bounded(1);
    let peer = &socket;
    let receive = executor.spawn(async move {
        loop {
            let message = peer.receive::<ClientMessage>().await;
            let terminal = !matches!(message, Ok(Some(_)));
            if tx.send(message).await.is_err() || terminal { break; }
        }
    });
    let outcome = smol::block_on(executor.run(serve_requests(&socket, rx, relay, &counter, &tls)));
    drop(receive);
    outcome
}

async fn serve_requests(socket: &Socket, input: smol::channel::Receiver<io::Result<Option<ClientMessage>>>,
    relay: SocketAddr, counter: &Arc<ConnectionCounter>, tls: &BrowserTls) -> io::Result<()> {
    let mut last = 0;
    while let Some(command) = input.recv().await.map_err(|_| io::ErrorKind::UnexpectedEof)?? {
        let (id, url, parameters) = match command {
            ClientMessage::Fetch { id, url, parameters } if id > last => (id, url, parameters),
            ClientMessage::Cancel { id } if id == last => continue,
            _ => return Err(protocol("unexpected network command")),
        };
        last = id;
        let outcome = execute(socket, &input, id, &url, parameters, relay, counter, tls).await?;
        let result = match outcome {
            ExchangeOutcome::Finished(result) => result,
            ExchangeOutcome::Control(command) => match command {
                None => return Ok(()),
                Some(ClientMessage::Cancel { id: target }) if target == id => {
                    socket.send(&ServerMessage::Cancelled { id }).await?;
                    continue;
                }
                _ => return Err(protocol("unexpected command during a network request")),
            },
        };
        let ProcessResponse { response, encoded_length } = match result {
            Ok(response) if response.response.body.len() <= MAX_DOCUMENT_BYTES => response,
            Err(error) => {
                socket.send(&ServerMessage::Failed { id, code: error.net_error().unwrap_or(crate::cdp::ERR_FAILED) }).await?;
                continue;
            }
            Ok(_) => {
                socket.send(&ServerMessage::Failed { id, code: crate::cdp::ERR_FAILED }).await?;
                continue;
            }
        };
        for bytes in response.body.chunks(BODY_FRAME) {
            socket.send(&ServerMessage::Data { id, bytes: bytes.to_vec() }).await?;
        }
        socket.send(&ServerMessage::Finished { id, encoded_length }).await?;
    }
    Ok(())
}

enum Exchange {
    Done(ExchangeOutcome),
    Head(NetworkHead),
}

enum ExchangeOutcome {
    Control(Option<ClientMessage>),
    Finished(Result<ProcessResponse, FetchError>),
}

async fn execute(socket: &Socket, input: &smol::channel::Receiver<io::Result<Option<ClientMessage>>>,
    id: u64, url: &str, parameters: Option<DocumentParameters>, relay: SocketAddr, counter: &Arc<ConnectionCounter>, tls: &BrowserTls)
    -> io::Result<ExchangeOutcome> {
    let (_hold, deadline) = runtime::Deadline::controlled();
    let (observe, heads) = smol::channel::bounded(1);
    let mut request = pin!(document(relay, Arc::clone(counter), url, parameters, tls, deadline, observe));
    let mut reported = false;
    loop {
        let control = async {
            let command = input.recv().await.map_err(|_| io::ErrorKind::UnexpectedEof)??;
            Ok::<_, io::Error>(Exchange::Done(ExchangeOutcome::Control(command)))
        };
        let head = async {
            if !reported && let Ok(head) = heads.recv().await { return Ok(Exchange::Head(head)); }
            std::future::pending().await
        };
        let finished = async { Ok(Exchange::Done(ExchangeOutcome::Finished(request.as_mut().await))) };
        match smol::future::or(control, smol::future::or(head, finished)).await? {
            Exchange::Done(ExchangeOutcome::Control(command)) => return Ok(ExchangeOutcome::Control(command)),
            Exchange::Head(head) => {
                socket.send(&ServerMessage::Head { id, head }).await?;
                reported = true;
            }
            Exchange::Done(ExchangeOutcome::Finished(result)) => {
                if !reported && let Ok(head) = heads.try_recv() {
                    socket.send(&ServerMessage::Head { id, head }).await?;
                } else if !reported && result.is_ok() {
                    return Err(protocol("the network transport finished without a response head"));
                }
                return Ok(ExchangeOutcome::Finished(result));
            }
        }
    }
}

async fn document(relay: SocketAddr, counter: Arc<ConnectionCounter>, url: &str, parameters: Option<DocumentParameters>,
    tls: &BrowserTls, deadline: runtime::Deadline, observe: smol::channel::Sender<NetworkHead>) -> Result<ProcessResponse, FetchError> {
    let log = NetLog::disabled();
    let cdp = Cdp::with_transport_head(observe);
    let response = match (parameters, url.starts_with("https://")) {
        (Some(parameters), true) => crate::https::https_isolated_document(relay, counter, url, tls, parameters.headers(), &log, &cdp).await.outcome,
        (Some(parameters), false) => crate::http_navigate(relay, counter, url, parameters.headers(), None, &log, &cdp, crate::content_decoding::BodyMode::Document).await,
        (None, true) => crate::https_request_cancellable(relay, counter, CancellableHttpsRequest::Navigation(url), tls, deadline, &log, &cdp).await.outcome,
        (None, false) => crate::http_navigate_cancellable(relay, counter, url, deadline, &log, &cdp).await,
    }?;
    let encoded_length = cdp.transport_length().unwrap_or(response.body.len());
    Ok(ProcessResponse { response, encoded_length })
}

fn protocol(message: &'static str) -> io::Error { io::Error::new(io::ErrorKind::InvalidData, message) }
