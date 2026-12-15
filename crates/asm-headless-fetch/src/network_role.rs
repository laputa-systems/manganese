pub(crate) mod browser_binding;
#[doc(inline)]
pub use browser_binding::NativeDocumentLoad;
mod document_pipe;
pub(crate) mod cookie_persistence;
mod histogram;
mod mojo;
pub(crate) mod native_service;
mod upload;
pub(crate) mod storage;
mod trust_bootstrap;
pub use native_service::context::NetworkContextHeaders;
#[doc(inline)]
pub use native_service::document_loader::{DocumentGet, DocumentLoaderStart};
#[doc(inline)]
pub use native_service::document_request::document_get_http_fields;
#[doc(inline)]
pub use native_service::document_redirect::DocumentRedirect;
#[doc(inline)]
pub use native_service::document_response::{DocumentHandshake, DocumentResponseMetadata, DocumentTlsInfo};
pub(crate) use native_service::document_completion::{DocumentCompletion, decode as decode_document_completion};

use crate::network_sandbox::broker::{Anchor, AnchorData, Broker, load_anchor};
use std::borrow::Cow;
use std::collections::HashMap;
use std::cell::RefCell;
use std::fmt;
use std::io;
use std::net::{Shutdown, SocketAddr};
use std::os::unix::net::UnixStream;
use std::pin::pin;
use std::process::{Command, ExitStatus};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use smol::Async;
use smol::io::{AsyncReadExt, AsyncWriteExt};
use tls_client::{BrowserTls, CertificatePolicy, TrustEntry, TrustKind};

use crate::{Cdp, ConnectionCounter, FetchError, NetLog, NetworkResponse};
use crate::document_cache::MAX_ENTRY_BYTES;
use http1::request::{CacheLoad, RequestInfo, UploadBody};
use http1::request_url::RequestUrl;
use crate::resource_fetch::{HeadAction, HeadDecision, ResourcePoolKey};
use crate::http_auth::AuthPreferences;
use crate::network_trace::{Stamp, WorkerPhase};

/// Make closed pipes report I/O errors in this assembly executable.
///
/// Call at process entry before launching a worker or starting runtime threads.
///
/// # Errors
/// Returns an I/O error if Linux rejects the process's SIGPIPE disposition.
pub fn install_broken_pipe_policy() -> io::Result<()> {
    // SAFETY: an all-zero sigaction has valid null pointers, masks and flags.
    let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
    action.sa_sigaction = libc::SIG_IGN;
    // SAFETY: the action is initialized and the kernel is given no output pointer.
    let result = unsafe { libc::sigaction(libc::SIGPIPE, &raw const action, std::ptr::null_mut()) };
    if result == -1 { return Err(io::Error::last_os_error()); }
    Ok(())
}

pub(crate) const BODY_FRAME: usize = 64 * 1024;
pub(crate) const MAX_DOCUMENT_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const MAX_ACTIVE_REQUESTS: usize = 32;
pub(crate) const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);
const EXIT_POLL_INTERVAL: Duration = Duration::from_millis(10);
const DEFAULT_HTTP_AUTH_SCHEMES: &str = "basic,digest,ntlm,negotiate";

#[derive(Serialize, Deserialize)]
pub(crate) enum ClientMessage {
    #[serde(skip)]
    StartDocument(Box<native_service::BoundDocument>),
    #[serde(skip)]
    CloseDocument(u64),
    #[serde(skip)]
    CookieQuery(Box<native_service::CookieQuery>),
    CookieOwnerStart { rows: usize, bytes: usize },
    CookieOwnerChunk { rows: Vec<cookie_persistence::CookieRow> },
    CookieOwnerReady,
    CookieOwnerAck { sequence: u64, committed: bool },
    ManageCookies { id: u64, operation: crate::debugger_cookies::Operation },
    SubscribeNativeCookies,
    DocumentCompanion { loader: u64, companion: DocumentCompanion },
    Fetch { id: u64, url: String, parameters: RequestParameters, trace: bool },
    Cancel { id: u64 },
    Decide { id: u64, action: HeadAction },
    DownloadCredit { id: u64 },
    UploadData { id: u64, chunk: Result<Vec<u8>, String> },
}

#[derive(Serialize, Deserialize)]
pub(crate) enum ServerMessage {
    #[serde(skip)]
    Native(Box<InboundParcel>),
    CookiePersist { sequence: u64, changes: Vec<cookie_persistence::Change> },
    ManagedCookieChunk { id: u64, rows: Vec<cookie_persistence::CookieRow> },
    ManagedCookies { id: u64, reply: Option<crate::debugger_cookies::Reply> },
    CookieSnapshotChanged { id: u64 },
    NativeCookies { loader: u64, target: String, values: Vec<Vec<u8>> },
    NativeResponseInfo { id: u64, delivery: BodyDelivery, empty_body: bool, auth_preferences: Option<AuthPreferences>, filtered_headers: Vec<(usize, Vec<u8>, Vec<u8>)> },
    Head { id: u64, response: TransportHead },
    Data { id: u64, bytes: Vec<u8> },
    CacheBodyData { id: u64, bytes: Vec<u8> },
    DownloadData { id: u64, bytes: Vec<u8> },
    UploadNeeded { id: u64 },
    Trace { id: u64, phase: WorkerPhase, stamp: Stamp },
    Finished { id: u64, encoded_length: usize },
    Failed { id: u64, code: i32 },
    Cancelled { id: u64 },
}

#[derive(Serialize, Deserialize)]
pub(crate) enum RequestParameters {
    Raw,
    Document { fields: RequestFields, transfer: DocumentTransfer, capture_cache_body: bool },
    Resource { fields: RequestFields, pool_key: Option<ResourcePoolKey>, #[serde(default)] cookie_policy: Option<cookie_persistence::ResourceCookies>, capture_cache_body: bool },
    StreamedResource { fields: RequestFields, pool_key: Option<ResourcePoolKey>, #[serde(default)] cookie_policy: Option<cookie_persistence::ResourceCookies> },
    ResourceUpload { fields: RequestFields, pool_key: Option<ResourcePoolKey>, #[serde(default)] cookie_policy: Option<cookie_persistence::ResourceCookies> },
    #[serde(skip)]
    NativeDocument { fields: RequestInfo, transfer: DocumentTransfer, capture_cache_body: bool },
}

#[derive(Serialize, Deserialize)]
pub(crate) struct DocumentCompanion {
    pub(crate) id: u64,
    pub(crate) transfer: DocumentTransfer,
    pub(crate) capture_cache_body: bool,
    pub(crate) cookie_line: Vec<u8>,
    #[serde(default)]
    pub(crate) cookie_owner: bool,
    #[serde(default)]
    pub(crate) cookie_expectation: Option<Vec<u8>>,
    pub(crate) trace: bool,
}

impl RequestParameters {
    pub(crate) fn waits_for_head_decision(&self) -> bool { matches!(self, Self::Resource { .. } | Self::ResourceUpload { .. } | Self::StreamedResource { .. } | Self::Document { .. } | Self::NativeDocument { .. }) }
    pub(crate) fn has_stream_credit(&self) -> bool { matches!(self, Self::Document { .. } | Self::NativeDocument { .. } | Self::StreamedResource { .. }) }
    pub(crate) fn captures_cache_body(&self) -> bool {
        matches!(self, Self::Document { capture_cache_body: true, .. } | Self::NativeDocument { capture_cache_body: true, .. }
            | Self::Resource { capture_cache_body: true, .. })
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) enum DocumentTransfer {
    Navigation,
    /// A navigation whose browser may answer a challenge by restarting it, so a challenged head
    /// cannot wait for body bytes.
    AuthenticatingNavigation,
    DownloadRecovery,
    CacheRepair { tail_limit: Option<usize> },
}

#[derive(Debug)]
pub(crate) struct OutgoingChunk {
    pub(crate) bytes: Vec<u8>,
    pub(crate) delivery: BodyDelivery,
    pub(crate) sent: smol::channel::Sender<()>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum BodyDelivery {
    #[default]
    Buffered,
    Document,
    Download,
    Resource,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct TransportHead {
    pub(crate) empty_body: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) auth_preferences: Option<AuthPreferences>,
    pub(crate) head: NetworkHead,
    pub(crate) delivery: BodyDelivery,
    pub(crate) certificate_transparency: Option<ReportedCt>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct ReportedCt(#[serde(with = "CtComplianceWire")] pub(crate) tls_client::CtCompliance);

#[derive(Serialize, Deserialize)]
#[serde(remote = "tls_client::CtCompliance")]
enum CtComplianceWire {
    Complies,
    NotEnoughScts,
    NotDiverseScts,
    BuildNotTimely,
    DetailsNotAvailable,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct RequestFields {
    method: Vec<u8>,
    cache_load: RequestCacheLoad,
    upload: RequestBody,
    caller_headers: Vec<(Vec<u8>, Vec<u8>)>,
    referrer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_agent: Option<Vec<u8>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    accept_language: Option<Vec<u8>>,
    cookie_line: Vec<u8>,
    #[serde(default)]
    cookie_owner: bool,
    #[serde(default)]
    cookie_expectation: Option<Vec<u8>>,
}

#[derive(Clone, Serialize, Deserialize)]
enum RequestBody { None, Bytes(Vec<u8>), Chunked(Vec<Vec<u8>>) }

#[derive(Clone, Serialize, Deserialize)]
enum RequestCacheLoad { Normal, Bypass, Validate }

impl From<CacheLoad> for RequestCacheLoad {
    fn from(load: CacheLoad) -> Self {
        match load { CacheLoad::Normal => Self::Normal, CacheLoad::BypassCache => Self::Bypass, CacheLoad::ValidateCache => Self::Validate }
    }
}

impl From<RequestCacheLoad> for CacheLoad {
    fn from(load: RequestCacheLoad) -> Self {
        match load { RequestCacheLoad::Normal => Self::Normal, RequestCacheLoad::Bypass => Self::BypassCache, RequestCacheLoad::Validate => Self::ValidateCache }
    }
}

impl RequestFields {
    pub(crate) fn cookie_line(&self) -> &[u8] { &self.cookie_line }
    pub(crate) fn expect_current_cookie_line(&mut self) { self.cookie_expectation = Some(self.cookie_line.clone()); }
    pub(crate) fn cookie_expectation(&self) -> Option<Vec<u8>> { self.cookie_expectation.clone() }
    pub(crate) fn use_cookie_owner(&mut self) {
        self.cookie_owner = true;
        self.cookie_line.clear();
    }

    pub(crate) fn factory_payload(&self, url: &str, context: &NetworkContextHeaders, transfer: DocumentTransfer) -> Option<Vec<u8>> {
        if self.method != b"GET" || !matches!(&self.upload, RequestBody::None) { return None; }
        let original = self.clone().into_info(url, Some(context)).ok()?;
        let payload = match transfer {
            DocumentTransfer::Navigation | DocumentTransfer::AuthenticatingNavigation | DocumentTransfer::CacheRepair { .. } => context.document_get_with_options(-1, url, &original.caller_headers, crate::UserActivation::Active,
                original.referrer.as_deref(), original.cache_load),
            DocumentTransfer::DownloadRecovery => {
                if !matches!(original.cache_load, CacheLoad::Normal) { return None; }
                let headers: Vec<_> = original.caller_headers.iter().filter(|(name, _)|
                    !name.get(..10).is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"sec-fetch-"))).cloned().collect();
                context.download_resume(url, &headers, original.referrer.as_deref())
            }
        }.ok()?;
        let decoded = native_service::document_request::DocumentRequestFields::decode(&payload).ok()?;
        if !decoded.is_canonical(&payload, context).ok()? { return None; }
        let mut projected = decoded.into_request_info(context).ok()?;
        projected.cookie_line.clone_from(&original.cookie_line);
        let original = http1::client::PreparedRequest::new(&original).ok()?;
        let projected = http1::client::PreparedRequest::new(&projected).ok()?;
        (original.wire_bytes() == projected.wire_bytes()).then_some(payload)
    }

    pub(crate) fn from_info(info: RequestInfo, defaults: Option<&NetworkContextHeaders>) -> Self {
        let RequestInfo { method, cache_load, upload, caller_headers, referrer, user_agent, accept_language, cookie_line, .. } = info;
        let upload = match upload { UploadBody::None => RequestBody::None, UploadBody::Bytes(bytes) => RequestBody::Bytes(bytes),
            UploadBody::Chunked(chunks) => RequestBody::Chunked(chunks) };
        let user_agent = defaults.is_none_or(|h| user_agent != h.user_agent.as_bytes()).then_some(user_agent);
        let accept_language = defaults.is_none_or(|h| accept_language != h.accept_language.as_bytes()).then_some(accept_language);
        Self { method, cache_load: cache_load.into(), upload, caller_headers, referrer, user_agent, accept_language, cookie_line, cookie_owner: false, cookie_expectation: None }
    }

    fn into_info(self, url: &str, headers: Option<&NetworkContextHeaders>) -> Result<RequestInfo, FetchError> {
        let url = RequestUrl::parse(url).map_err(|_| FetchError::InvalidTarget)?;
        let Self { method, cache_load, upload, caller_headers, referrer, user_agent, accept_language, cookie_line, cookie_owner: _, cookie_expectation: _ } = self;
        let upload = match upload { RequestBody::None => UploadBody::None, RequestBody::Bytes(bytes) => UploadBody::Bytes(bytes),
            RequestBody::Chunked(chunks) => UploadBody::Chunked(chunks) };
        let (agent, language) = NetworkContextHeaders::values(headers);
        let user_agent = user_agent.unwrap_or_else(|| agent.as_bytes().to_vec());
        let accept_language = accept_language.unwrap_or_else(|| language.as_bytes().to_vec());
        Ok(RequestInfo { url, method, cache_load: cache_load.into(), upload, caller_headers, referrer, user_agent, accept_language, cookie_line })
    }
}

pub(crate) struct ProcessResponse {
    pub(crate) response: NetworkResponse,
    pub(crate) encoded_length: usize,
    pub(crate) encoded_body: Option<Vec<u8>>,
}

pub(crate) struct ProcessFailure {
    pub(crate) error: RequestError,
    pub(crate) truncated_body: Option<Vec<u8>>,
}

impl From<RequestError> for ProcessFailure {
    fn from(error: RequestError) -> Self { Self { error, truncated_body: None } }
}

impl From<io::Error> for ProcessFailure {
    fn from(error: io::Error) -> Self { RequestError::from(error).into() }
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
    /// TLS parameters from the connection that carried this response.
    pub tls: Option<TlsParameters>,
}

/// TLS wire version and cipher suite retained across a pooled connection.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct TlsParameters {
    pub version: u16,
    pub suite: u16,
}

impl fmt::Debug for NetworkHead {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NetworkHead").field("status", &self.status).field("protocol", &self.protocol)
            .field("headers", &self.headers.len()).finish_non_exhaustive()
    }
}

impl ServerMessage {
    pub(crate) fn id(&self) -> u64 {
        match self {
            Self::Native(_) | Self::NativeCookies { .. } | Self::CookiePersist { .. } | Self::ManagedCookies { .. } | Self::ManagedCookieChunk { .. } =>
                unreachable!("native messages are routed by endpoint"),
            Self::CookieSnapshotChanged { id } | Self::NativeResponseInfo { id, .. } | Self::Head { id, .. } | Self::Data { id, .. } | Self::CacheBodyData { id, .. } | Self::DownloadData { id, .. }
            | Self::Trace { id, .. } | Self::UploadNeeded { id } | Self::Finished { id, .. }
            | Self::Failed { id, .. } | Self::Cancelled { id } => *id,
        }
    }
}

#[derive(Default)]
pub(crate) struct InboundResponse {
    response: Option<NetworkResponse>,
    cache_body: Option<Vec<u8>>,
    delivery: BodyDelivery,
    can_stream_document: bool,
    can_stream_resource: bool,
}

pub(crate) enum Progress {
    Head(TransportHead),
    Body,
    DocumentData(usize),
    Complete(Result<ProcessResponse, ProcessFailure>),
}

impl InboundResponse {
    pub(crate) fn for_request(parameters: &RequestParameters) -> Self {
        Self { cache_body: parameters.captures_cache_body().then(Vec::new),
            can_stream_document: matches!(parameters, RequestParameters::Document {
                transfer: DocumentTransfer::Navigation | DocumentTransfer::AuthenticatingNavigation, ..
            }),
            can_stream_resource: matches!(parameters, RequestParameters::StreamedResource { .. }), ..Self::default() }
    }

    pub(crate) fn document_tail(&self, length: usize) -> &[u8] {
        let body = &self.response.as_ref().expect("document data has a response head").body;
        &body[body.len() - length..]
    }

    pub(crate) fn accept(&mut self, message: ServerMessage) -> io::Result<Progress> {
        match message {
            ServerMessage::Head { response, .. } if self.response.is_none() => {
                if (response.delivery == BodyDelivery::Resource) != self.can_stream_resource {
                    return Err(protocol("unexpected streaming resource response head"));
                }
                if response.delivery == BodyDelivery::Document && (!self.can_stream_document
                    || !matches!(response.head.status, 200 | 206)
                    || response.head.headers.iter().any(|(name, _)| name.eq_ignore_ascii_case(b"content-encoding"))) {
                    return Err(protocol("unexpected streaming document response head"));
                }
                if matches!(response.delivery, BodyDelivery::Download | BodyDelivery::Resource) || response.head.status != 200 { self.cache_body = None; }
                self.delivery = response.delivery;
                self.response = Some(NetworkResponse { status: response.head.status, headers: response.head.headers.clone(), body: Vec::new() });
                Ok(Progress::Head(response))
            }
            ServerMessage::Data { bytes, .. } => {
                let current = self.response.as_mut().ok_or_else(|| protocol("network data precedes its head"))?;
                if self.cache_body.as_ref().is_some_and(|body| !body.is_empty()) {
                    return Err(protocol("response data follows cache data"));
                }
                if bytes.is_empty() || bytes.len() > BODY_FRAME || bytes.len() > MAX_DOCUMENT_BYTES - current.body.len() {
                    return Err(protocol("network document exceeds its body limit"));
                }
                let length = bytes.len();
                current.body.extend(bytes);
                Ok(if self.delivery == BodyDelivery::Document { Progress::DocumentData(length) } else { Progress::Body })
            }
            ServerMessage::CacheBodyData { bytes, .. } => {
                if self.delivery == BodyDelivery::Document { return Err(protocol("a live document has no separate cache body")); }
                let current = self.response.as_ref().ok_or_else(|| protocol("cache data precedes its head"))?;
                let cache_body = self.cache_body.as_mut().ok_or_else(|| protocol("unexpected cache data"))?;
                if bytes.is_empty() || bytes.len() > BODY_FRAME || bytes.len() > MAX_ENTRY_BYTES.saturating_sub(current.body.len() + cache_body.len()) {
                    return Err(protocol("cache data exceeds its body limit"));
                }
                cache_body.extend(bytes);
                Ok(Progress::Body)
            }
            ServerMessage::Finished { encoded_length, .. } => {
                let response = self.response.take().ok_or_else(|| protocol("the network response has no head"))?;
                let encoded_body = self.cache_body.take().filter(|body| !body.is_empty());
                if encoded_body.is_some() {
                    let fields: Vec<_> = response.headers.iter().map(|(name, value)| (name.as_slice(), value.as_slice())).collect();
                    if crate::content_decoding::codings(&fields).is_empty() { return Err(protocol("encoded cache data has no supported content coding")); }
                }
                Ok(Progress::Complete(Ok(ProcessResponse { response, encoded_length, encoded_body })))
            }
            ServerMessage::Failed { code, .. } => {
                let incomplete = code == http1::net_error::NetError::ContentLengthMismatch.code() as i32;
                let truncated_body = if self.delivery == BodyDelivery::Document {
                    if self.cache_body.take().is_some() && incomplete {
                        self.response.take().map(|response| response.body).filter(|body| !body.is_empty() && body.len() <= MAX_ENTRY_BYTES)
                    } else { None }
                } else {
                    let truncated = self.cache_body.take().filter(|body| !body.is_empty());
                    if truncated.is_some() && (!incomplete || !self.response.as_ref().is_some_and(|response| response.body.is_empty()
                        && !response.headers.iter().any(|(name, _)| name.eq_ignore_ascii_case(b"content-encoding")))) {
                        return Err(protocol("unexpected truncated cache data"));
                    }
                    truncated
                };
                Ok(Progress::Complete(Err(ProcessFailure { error: RequestError::Network(code), truncated_body })))
            }
            ServerMessage::Cancelled { .. } => Ok(Progress::Complete(Err(RequestError::Cancelled.into()))),
            _ => Err(protocol("unexpected network response")),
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
    file_broker: Option<Broker>,
    sequence: u64,
    supervision: Supervision,
}

type Launcher = std::sync::Arc<dyn Fn() -> io::Result<NetworkRole> + Send + Sync>;

/// What a replacement network process needs when this one dies.
#[derive(Default)]
pub(crate) struct Supervision {
    launcher: Option<Launcher>,
    pub(crate) disk_cache_root: Option<std::path::PathBuf>,
    pub(crate) download_directory: Option<std::path::PathBuf>,
}

impl fmt::Debug for Supervision {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Supervision").field("restarts", &self.restarts())
            .field("disk_cache_root", &self.disk_cache_root).field("download_directory", &self.download_directory)
            .finish_non_exhaustive()
    }
}

impl Supervision {
    pub(crate) fn restarts(&self) -> bool { self.launcher.is_some() }

    /// Launches the next network process and gives it `storage`, the channel the browser's disk
    /// cache and downloads already hold.
    pub(crate) async fn replace(&self, storage: Option<storage::Client>) -> io::Result<NetworkRole> {
        let launcher = self.launcher.clone().ok_or_else(|| protocol("the network process is not supervised"))?;
        let (cache, downloads) = (self.disk_cache_root.clone(), self.download_directory.clone());
        smol::unblock(move || {
            let mut role = launcher()?;
            if let Some(storage) = storage { role.adopt_storage(storage)?; }
            if let Some(root) = &cache { role.disk_cache(root)?; }
            if let Some(directory) = &downloads { role.downloads(directory)?; }
            Ok(role)
        }).await
    }
}

impl NetworkRole {
    /// Starts a network role whose session launches a replacement with `launch` whenever the
    /// process dies.
    ///
    /// # Errors
    /// Returns the error of the first launch.
    pub fn supervised(launch: impl Fn() -> io::Result<NetworkRole> + Send + Sync + 'static) -> io::Result<Self> {
        let mut role = launch()?;
        role.supervision.launcher = Some(std::sync::Arc::new(launch));
        Ok(role)
    }

    /// Starts the supplied executable in its network role, with a private control connection on stdin.
    ///
    /// # Errors
    /// Returns an I/O error when the connection cannot be opened or the process cannot be started.
    pub fn spawn(command: Command) -> io::Result<Self> {
        Self::from_process(services::NetworkProcess::spawn(command)?)
    }

    /// Starts the supplied network role with a read-only grant for a DER trust anchor.
    ///
    /// The child sends its network greeting and receives the anchor through [`serve_with_inherited_trust_anchor`].
    ///
    /// # Errors
    /// Returns an I/O error if launch, the network greeting or native service setup fails.
    pub fn spawn_with_trust_anchor(command: Command, der: &[u8]) -> io::Result<Self> {
        Self::spawn_with_http_auth(command, der, DEFAULT_HTTP_AUTH_SCHEMES)
    }

    /// Binds the native NetworkService and installs the browser's comma-separated AuthSchemes policy.
    ///
    /// # Errors
    /// Returns an error if launch or native setup fails or the service does not acknowledge setup within five seconds.
    pub fn spawn_with_http_auth(command: Command, der: &[u8], schemes: &str) -> io::Result<Self> {
        Self::spawn_with_context(command, der, schemes, &NetworkContextHeaders::default())
    }

    /// Creates the worker's document context with the supplied HTTP defaults and authentication policy.
    ///
    /// # Errors
    /// Returns an error for invalid header values or if the worker cannot start and acknowledge the context.
    pub fn spawn_with_context(command: Command, der: &[u8], schemes: &str, headers: &NetworkContextHeaders) -> io::Result<Self> {
        Self::spawn_brokered(command, Anchor::Bytes(der), schemes, headers, &[])
    }

    /// Starts a network role with the explicit DER anchor and managed CA certificates.
    /// An absent authentication policy uses the normal network role defaults.
    ///
    /// # Errors
    /// Rejects an empty or oversized anchor bundle and reports worker startup failures.
    pub fn spawn_with_managed_ca_certificates(command: Command, anchor: &[u8], managed: &[Vec<u8>], schemes: Option<&str>) -> io::Result<Self> {
        let bootstrap = trust_bootstrap::encode(anchor, managed)?;
        Self::spawn_brokered(command, Anchor::Bytes(&bootstrap), schemes.unwrap_or(DEFAULT_HTTP_AUTH_SCHEMES),
            &NetworkContextHeaders::default(), &[])
    }

    /// Pins a regular DER file for the worker to read through its broker.
    /// Grants read, write and creation below dedicated network context directories.
    /// Each must be an absolute canonical directory controlled by the browser,
    /// with no symlinks or other writers in its subtree.
    ///
    /// # Errors
    /// Reports invalid directories, trust material or worker startup failures.
    pub fn spawn_with_network_files(command: Command, anchor: &std::path::Path, schemes: &str, headers: &NetworkContextHeaders,
        parents: &[std::path::PathBuf]) -> io::Result<Self> {
        Self::spawn_brokered(command, Anchor::Path(anchor), schemes, headers, parents)
    }

    fn spawn_brokered(command: Command, anchor: Anchor<'_>, schemes: &str, headers: &NetworkContextHeaders,
        parents: &[std::path::PathBuf]) -> io::Result<Self> {
        let create_context = headers.create_message()?;
        let (broker, process) = Broker::launch(command, anchor, parents)?;
        let mut role = Self::from_process(process)?;
        role.file_broker = Some(broker);
        smol::block_on(smol::future::or(role.socket.bind_network_service(schemes, create_context), async {
            smol::Timer::after(Duration::from_secs(5)).await;
            Err(io::ErrorKind::TimedOut.into())
        }))?;
        role.socket.context_headers.set(headers.clone()).expect("new browser context");
        Ok(role)
    }

    pub(crate) fn context_headers(&self) -> Option<&NetworkContextHeaders> { self.socket.context_headers.get() }

    fn from_process(worker: services::NetworkProcess) -> io::Result<Self> {
        let (channel, process) = worker.into_parts();
        let socket = Socket::new(channel)?;
        Ok(Self { socket, process, file_broker: None, sequence: 0, supervision: Supervision::default() })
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
        self.fetch_configured(url, deadline, observe).await.map(|reply| reply.response)
    }

    async fn fetch_configured(&mut self, url: &str, deadline: runtime::Deadline,
        mut observe: impl FnMut(&NetworkHead)) -> Result<ProcessResponse, RequestError> {
        let mut deadline = pin!(deadline.wait());
        if smol::future::poll_once(deadline.as_mut()).await.is_some() { return Err(RequestError::Cancelled); }
        self.sequence = self.sequence.checked_add(1).ok_or_else(|| io::Error::other("network request IDs exhausted"))?;
        let id = self.sequence;
        let mut pending = PendingRequest { socket: &self.socket, completed: false };
        self.socket.send(&ClientMessage::Fetch { id, url: url.to_owned(), parameters: RequestParameters::Raw, trace: false }).await?;
        let mut cancelled = false;
        let mut response = InboundResponse::default();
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
            if matches!(next, ServerMessage::CookiePersist { .. } | ServerMessage::ManagedCookies { .. } | ServerMessage::ManagedCookieChunk { .. }) {
                return Err(protocol("unsolicited cookie owner message").into());
            }
            if next.id() != id { return Err(protocol("wrong network request ID").into()); }
            match response.accept(next)? {
                Progress::Head(response) => {
                    if response.delivery != BodyDelivery::Buffered { return Err(protocol("raw requests cannot stream").into()); }
                    if !cancelled { observe(&response.head); }
                }
                Progress::Body => (),
                Progress::DocumentData(_) => return Err(protocol("unexpected streaming document data").into()),
                Progress::Complete(Err(ProcessFailure { error: RequestError::Cancelled, .. })) if !cancelled => {
                    return Err(protocol("the network role cancelled without a request").into());
                }
                Progress::Complete(result) => break result.map_err(|failure| failure.error),
            }
        };
        pending.completed = true;
        if cancelled { return Err(RequestError::Cancelled); }
        result
    }

    /// Closes the control connection and waits for the child to exit.
    ///
    /// # Errors
    /// Returns an I/O error if the child cannot be reaped. A child that
    /// exceeds the shutdown deadline is terminated and reaped before returning
    /// a timeout.
    pub fn close(self) -> io::Result<ExitStatus> {
        smol::block_on(self.shutdown(Shutdown::Both))
    }

    async fn shutdown(self, direction: Shutdown) -> io::Result<ExitStatus> {
        let deadline = Instant::now() + SHUTDOWN_TIMEOUT;
        let shutdown = self.socket.stream.get_ref().shutdown(direction);
        let (socket, process, broker, _) = self.into_session();
        drop(socket);
        let exited = wait_for_worker_exit(process, deadline).await;
        let closed = close_file_broker(broker).await;
        shutdown?;
        let status = exited?;
        closed?;
        Ok(status)
    }

    pub(crate) fn into_session(self) -> (Socket, services::ProcessGuard, Option<Broker>, u64) {
        (self.socket, self.process, self.file_broker, self.sequence)
    }

    pub(crate) fn take_supervision(&mut self) -> Supervision { std::mem::take(&mut self.supervision) }

    pub(crate) fn storage_client(&self) -> Option<storage::Client> {
        self.file_broker.as_ref().map(|broker| broker.storage.clone())
    }
}

pub(crate) async fn close_file_broker(broker: Option<Broker>) -> io::Result<()> {
    match broker { Some(broker) => broker.close().await, None => Ok(()) }
}

pub(crate) async fn wait_for_worker_exit(mut process: services::ProcessGuard, deadline: Instant) -> io::Result<ExitStatus> {
    loop {
        if let Some(status) = process.try_wait()? { return Ok(status); }
        let now = Instant::now();
        if now >= deadline {
            smol::unblock(move || process.terminate()).await?;
            return Err(io::Error::new(io::ErrorKind::TimedOut, "the network process did not exit by the shutdown deadline"));
        }
        smol::Timer::at((now + EXIT_POLL_INTERVAL).min(deadline)).await;
    }
}

struct PendingRequest<'a> {
    socket: &'a Socket,
    completed: bool,
}

impl Drop for PendingRequest<'_> {
    fn drop(&mut self) {
        if !self.completed { let _ = self.socket.stream.get_ref().shutdown(Shutdown::Both); }
    }
}

const NETWORK_SERVICE_PORTAL: u32 = 1;
const ERR_NOT_IMPLEMENTED: i32 = -11;
pub(crate) const ERR_COOKIE_SNAPSHOT_CHANGED: i32 = -100_001;

#[derive(Debug, Default)]
struct Sequences {
    node: u64,
    initial: u64,
}

pub(crate) enum InboundParcel {
    Assembly(Vec<u8>),
    ClientNotification(services::parcel::InlineParcel, Vec<u8>),
    DocumentResponse(services::parcel::BodyPipeParcel),
    Closed(services::parcel::RouteClosed),
    Document(Box<native_service::BoundDocument>),
    CookieQuery(Box<native_service::CookieQuery>),
}

pub(crate) trait SocketMessage: DeserializeOwned {
    fn decode(parcel: InboundParcel) -> io::Result<Self> {
        let InboundParcel::Assembly(bytes) = parcel else { return Err(protocol("unexpected native document request")); };
        serde_json_lenient::from_slice(&bytes).map_err(|cause| io::Error::new(io::ErrorKind::InvalidData, cause))
    }

    fn received(&self, _socket: &Socket) -> io::Result<()> { Ok(()) }
}

impl SocketMessage for ServerMessage {
    fn decode(parcel: InboundParcel) -> io::Result<Self> {
        match parcel {
            InboundParcel::Assembly(bytes) => serde_json_lenient::from_slice(&bytes).map_err(|cause| io::Error::new(io::ErrorKind::InvalidData, cause)),
            parcel => Ok(Self::Native(Box::new(parcel))),
        }
    }
}

impl SocketMessage for ClientMessage {
    fn decode(parcel: InboundParcel) -> io::Result<Self> {
        match parcel {
            InboundParcel::Assembly(bytes) => serde_json_lenient::from_slice(&bytes).map_err(|cause| io::Error::new(io::ErrorKind::InvalidData, cause)),
            InboundParcel::Document(document) => Ok(Self::StartDocument(document)),
            InboundParcel::CookieQuery(query) => Ok(Self::CookieQuery(query)),
            InboundParcel::Closed(close) => Ok(Self::CloseDocument(close.sublink)),
            InboundParcel::ClientNotification(..) | InboundParcel::DocumentResponse(_) => Err(protocol("unexpected document callback in worker")),
        }
    }

    fn received(&self, socket: &Socket) -> io::Result<()> {
        match self {
            Self::CookieOwnerStart { rows, bytes } => {
                let mut owner = socket.worker_cookies.borrow_mut();
                if !matches!(*owner, WorkerCookies::Unbound) { return Err(protocol("cookie owner already selected")); }
                *owner = WorkerCookies::StagedPending(cookie_persistence::Bootstrap::new(*rows, *bytes)?);
                Ok(())
            }
            Self::CookieOwnerChunk { rows } => {
                if rows.is_empty() || rows.len() > cookie_persistence::MAX_STARTUP_ROWS
                    || serde_json_lenient::to_vec(self).map_err(io::Error::other)?.len() > cookie_persistence::MAX_STARTUP_MESSAGE {
                    return Err(protocol("invalid cookie startup chunk"));
                }
                let mut owner = socket.worker_cookies.borrow_mut();
                let WorkerCookies::StagedPending(bootstrap) = &mut *owner else { return Err(protocol("cookie startup chunk out of order")); };
                bootstrap.accept(rows)
            }
            Self::CookieOwnerReady => {
                let mut owner = socket.worker_cookies.borrow_mut();
                let WorkerCookies::StagedPending(bootstrap) = &*owner else { return Err(protocol("cookie owner startup out of order")); };
                bootstrap.finish()?;
                *owner = WorkerCookies::StagedSealed;
                Ok(())
            }
            Self::CookieOwnerAck { sequence, committed } => {
                let (expected, send) = socket.cookie_ack.borrow_mut().take().ok_or_else(|| protocol("unsolicited cookie acknowledgement"))?;
                if *sequence != expected { return Err(protocol("cookie acknowledgement sequence mismatch")); }
                send.try_send(*committed).map_err(|_| protocol("cookie acknowledgement receiver closed"))
            }
            Self::Fetch { parameters: RequestParameters::Document { fields, .. }, .. } if fields.cookie_owner => {
                if !fields.cookie_line.is_empty()
                    || !matches!(*socket.worker_cookies.borrow(), WorkerCookies::StagedSealed | WorkerCookies::Staged(_)) {
                    return Err(protocol("invalid document cookie owner"));
                }
                Ok(())
            }
            Self::Fetch { parameters: RequestParameters::Resource { fields, cookie_policy: Some(_), .. }
                | RequestParameters::StreamedResource { fields, cookie_policy: Some(_), .. }
                | RequestParameters::ResourceUpload { fields, cookie_policy: Some(_), .. }, .. } => {
                if !fields.cookie_line.is_empty() || !matches!(*socket.worker_cookies.borrow(), WorkerCookies::StagedSealed | WorkerCookies::Staged(_)) {
                    return Err(protocol("invalid resource cookie owner"));
                }
                Ok(())
            }
            Self::DocumentCompanion { companion, .. } if companion.cookie_owner => {
                if !companion.cookie_line.is_empty()
                    || !matches!(*socket.worker_cookies.borrow(), WorkerCookies::StagedSealed | WorkerCookies::Staged(_)) {
                    return Err(protocol("invalid document cookie owner"));
                }
                Ok(())
            }
            Self::SubscribeNativeCookies | Self::DocumentCompanion { .. } | Self::Fetch { .. } => socket.worker_cookies.borrow_mut().browser_owned(),
            Self::StartDocument(_) => socket.worker_cookies.borrow_mut().begin_native_document(),
            _ => Ok(()),
        }
    }
}

#[derive(Debug, Default)]
struct InboundPortals {
    sequences: Sequences,
    histogram: Option<histogram::Binding>,
    network: native_service::NetworkBinding,
    native_routes: std::collections::HashSet<u64>,
    native_blocks: std::collections::HashSet<u32>,
    document_routes: HashMap<u64, DocumentEndpoint>,
}

#[derive(Debug)]
struct DocumentEndpoint {
    loader: u64,
    decaying: u64,
    offset: u32,
    incoming: u64,
}

#[derive(Default)]
enum WorkerCookies {
    #[default]
    Unbound,
    BrowserOwned,
    NetworkOwned(cookies::CookieJar),
    StagedPending(cookie_persistence::Bootstrap),
    StagedSealed,
    Staged(Arc<cookie_persistence::Owner>),
}

impl std::fmt::Debug for WorkerCookies {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self { Self::Unbound => "Unbound", Self::BrowserOwned => "BrowserOwned", Self::NetworkOwned(_) => "NetworkOwned", Self::StagedPending(_) => "StagedPending", Self::StagedSealed => "StagedSealed", Self::Staged(_) => "Staged" })
    }
}

impl WorkerCookies {
    fn activate(&mut self) -> io::Result<()> {
        match self {
            Self::Unbound => { *self = Self::NetworkOwned(cookies::CookieJar::in_memory()); Ok(()) }
            Self::NetworkOwned(_) | Self::StagedSealed | Self::Staged(_) => Ok(()),
            Self::StagedPending(_) => Err(protocol("staged cookie manager unavailable")),
            Self::BrowserOwned => Err(protocol("browser cookie ownership already selected")),
        }
    }

    fn browser_owned(&mut self) -> io::Result<()> {
        match self {
            Self::Unbound => { *self = Self::BrowserOwned; Ok(()) }
            Self::BrowserOwned => Ok(()),
            Self::NetworkOwned(_) | Self::StagedPending(_) | Self::StagedSealed | Self::Staged(_) => Err(protocol("network cookie ownership already selected")),
        }
    }

    fn begin_native_document(&mut self) -> io::Result<()> {
        if matches!(self, Self::StagedPending(_)) { return Err(protocol("document before cookie bootstrap completes")); }
        if matches!(self, Self::Unbound) { *self = Self::BrowserOwned; }
        Ok(())
    }

    fn cookies(&mut self) -> io::Result<Vec<profile_cookies::CanonicalCookie>> {
        match self { Self::NetworkOwned(jar) => Ok(jar.cookies()), _ => Err(protocol("network cookie owner is absent")) }
    }

    fn header(&mut self, target: &str) -> Option<String> {
        match self { Self::NetworkOwned(jar) => Some(jar.navigation_header(target)), _ => None }
    }

    fn receive(&mut self, target: &str, headers: &http1::response_headers::HttpResponseHeaders) {
        if let Self::NetworkOwned(jar) = self {
            for value in headers.enumerate_header(b"set-cookie") {
                if let Ok(value) = std::str::from_utf8(value) { jar.set_from_navigation(target, value); }
            }
        }
    }
}

#[derive(Debug)]
pub(crate) struct Socket {
    stream: Async<UnixStream>,
    node_link: Option<services::NodeLinkMemory>,
    receiving: smol::lock::Mutex<InboundPortals>,
    sending: smol::lock::Mutex<Sequences>,
    auth_preferences: std::sync::Mutex<AuthPreferences>,
    worker_cookies: RefCell<WorkerCookies>,
    cookie_sequence: std::cell::Cell<u64>,
    cookie_ack: RefCell<Option<(u64, smol::channel::Sender<bool>)>>,
    context_headers: std::sync::OnceLock<NetworkContextHeaders>,
    redirect_decision: RefCell<HashMap<u64, document_pipe::RedirectDecision>>,
    pipe_reader: RefCell<HashMap<u64, document_pipe::PipeReaderUpdates>>,
    document_factory: Option<u64>,
    network_context: Option<u64>,
    browser_routes: RefCell<HashMap<u64, services::RouterState>>,
    factory_sequence: std::cell::Cell<u64>,
}

fn advance(sequence: &mut u64) -> io::Result<()> {
    *sequence = sequence.checked_add(1).ok_or_else(|| protocol("parcel sequence exhausted"))?;
    Ok(())
}

impl Socket {
    fn new(channel: services::Channel) -> io::Result<Self> {
        let (stream, node_link) = channel.into_linked_stream();
        let flags = rustix::fs::fcntl_getfl(&stream)?;
        rustix::fs::fcntl_setfl(&stream, flags | rustix::fs::OFlags::NONBLOCK)?;
        Ok(Self { stream: Async::new_nonblocking(stream)?, node_link, receiving: Default::default(), sending: Default::default(), auth_preferences: Default::default(), worker_cookies: Default::default(), cookie_sequence: Default::default(), cookie_ack: Default::default(), context_headers: Default::default(), redirect_decision: Default::default(), pipe_reader: Default::default(), document_factory: None, network_context: None, browser_routes: RefCell::default(), factory_sequence: std::cell::Cell::new(1) })
    }

    pub(crate) fn close_writes(&self) -> io::Result<()> { self.stream.get_ref().shutdown(Shutdown::Write) }

    async fn write_parcel(&self, sublink: u64, parcel_sequence: u64, node: &mut u64, payload: &[u8]) -> io::Result<()> {
        let parcel = services::parcel::InlineParcel { sublink, node_sequence: *node, parcel_sequence, payload_len: payload.len() };
        let header = parcel.header()?;
        let mut pending = PendingRequest { socket: self, completed: false };
        let mut stream = &self.stream;
        stream.write_all(&header).await?;
        stream.write_all(payload).await?;
        stream.write_all(&[0; 7][..parcel.padding()]).await?;
        advance(node)?;
        pending.completed = true;
        Ok(())
    }

    async fn write_native_parcel(&self, sublink: u64, parcel_sequence: u64, node: &mut u64, payload: &[u8]) -> io::Result<()> {
        let link = self.node_link.as_ref().ok_or_else(|| protocol("missing native link"))?;
        let Some(fragment) = link.allocate_data(payload)? else { return self.write_parcel(sublink, parcel_sequence, node, payload).await; };
        let parcel = services::parcel::InlineParcel { sublink, parcel_sequence, node_sequence: *node, payload_len: payload.len() };
        let frame = parcel.shared_frame(&fragment)?;
        let mut pending = PendingRequest { socket: self, completed: false };
        (&self.stream).write_all(&frame).await?;
        fragment.sent();
        advance(node)?;
        pending.completed = true;
        Ok(())
    }

    pub(crate) async fn send(&self, message: &impl Serialize) -> io::Result<()> {
        let payload = serde_json_lenient::to_vec(message).map_err(|cause| io::Error::new(io::ErrorKind::InvalidData, cause))?;
        let mut sequences = self.sending.lock().await;
        if let Some(link) = &self.node_link {
            let route = link.initial_sublink(NETWORK_SERVICE_PORTAL)?;
            self.write_parcel(route, sequences.initial, &mut sequences.node, &payload).await?;
            advance(&mut sequences.initial)
        } else {
            let mut stream = &self.stream;
            stream.write_all(&services::encode_length(payload.len())?).await?;
            stream.write_all(&payload).await
        }
    }

    async fn receive_service_payload(&self, link: &services::NodeLinkMemory) -> io::Result<Option<InboundParcel>> {
        use services::parcel::{HEADER_BYTES, InlineParcel, validate_channel_prefix};
        let initial = link.initial_sublink(NETWORK_SERVICE_PORTAL)?;
        let mut stream = crate::socket_io::ParcelReader(&self.stream);
        let mut inbound = self.receiving.lock().await;
        loop {
            let mut header = [0; HEADER_BYTES];
            let (count, descriptor) = self.stream.read_with(|socket| services::receive_with_descriptor(socket, &mut header[..1])).await?;
            if count == 0 {
                inbound.network.finish_log()?;
                return Ok(None);
            }
            stream.read_exact(&mut header[1..8]).await?;
            let mut prefix: [u8; 8] = header[..8].try_into().unwrap();
            if descriptor.is_some() {
                if prefix[2..4] != 1u16.to_le_bytes() { return Err(protocol("undeclared network parcel descriptor")); }
                prefix[2..4].fill(0);
            }
            if prefix[4..8] == 64u32.to_le_bytes() {
                stream.read_exact(&mut header[8..64]).await?;
                let close = services::parcel::RouteClosed::decode(header[..64].try_into().unwrap())?;
                if descriptor.is_some() || close.node_sequence != inbound.sequences.node {
                    return Err(protocol("unexpected route closure descriptor or sequence"));
                }
                if self.document_factory.is_some() {
                    advance(&mut inbound.sequences.node)?;
                    return Ok(Some(InboundParcel::Closed(close)));
                }
                if let Some(route) = inbound.document_routes.remove(&close.sublink) {
                    if route.incoming != close.sequence_length { return Err(protocol("document endpoint closed with invalid sequence")); }
                    inbound.native_routes.remove(&close.sublink);
                    inbound.native_routes.remove(&route.decaying);
                    inbound.native_blocks.remove(&route.offset);
                    advance(&mut inbound.sequences.node)?;
                    if route.loader == close.sublink { return Ok(Some(InboundParcel::Closed(close))); }
                    continue;
                }
                if let Some(reader) = self.pipe_reader.borrow_mut().remove(&close.sublink) {
                    if !reader.retired || reader.outstanding != 0 || reader.sequence != close.sequence_length {
                        return Err(protocol("document reader closed with pending updates"));
                    }
                    advance(&mut inbound.sequences.node)?;
                    continue;
                }
                let offset = if let Some(offset) = inbound.network.close_cookie_manager(close)? { offset }
                    else { inbound.network.close_factory_receiver(close)? };
                if !inbound.native_blocks.remove(&offset) { return Err(protocol("missing factory router block")); }
                advance(&mut inbound.sequences.node)?;
                continue;
            }
            validate_channel_prefix(&prefix)?;
            let header_len = (u32::from_le_bytes(prefix[4..8].try_into().unwrap()) as usize).min(HEADER_BYTES);
            stream.read_exact(&mut header[8..header_len]).await?;
            let transferred = header[92..96] != [0; 4] && inbound.histogram.is_some();
            let shared = transferred && header[88..92] == [0; 4];
            let mut shared_bytes = None;
            let mut routers = Vec::new();
            let (parcel, table, file_transfer) = if let Some(descriptor) = descriptor {
                if self.document_factory.is_some() {
                    if u64::from_le_bytes(header[24..32].try_into().unwrap()) != inbound.sequences.node {
                        return Err(protocol("unexpected document response node sequence"));
                    }
                    let extent = u32::from_le_bytes(prefix[4..8].try_into().unwrap()) as usize;
                    let mut frame = vec![0; extent];
                    frame[..header_len].copy_from_slice(&header[..header_len]);
                    stream.read_exact(&mut frame[header_len..]).await?;
                    let response = services::parcel::BodyPipeParcel::receive(&frame, descriptor, link)?;
                    advance(&mut inbound.sequences.node)?;
                    return Ok(Some(InboundParcel::DocumentResponse(response)));
                }
                let (parcel, file) = services::parcel::FileTransfer::from_header(&header)?;
                (parcel, None, Some((file, descriptor)))
            } else if header_len == services::parcel::SHARED_FRAME_BYTES {
                let (parcel, bytes) = InlineParcel::receive_shared(header[..header_len].try_into().unwrap(), link)?;
                shared_bytes = Some(bytes);
                (parcel, None, None)
            } else if shared {
                let message = services::parcel::SharedRouterParcel::from_header(&header)?;
                let mut trailer = vec![0; message.trailer_len()];
                trailer[..8].copy_from_slice(&header[112..]);
                stream.read_exact(&mut trailer[8..]).await?;
                let (parcel, bytes, received) = message.receive(link, &trailer)?;
                shared_bytes = Some(bytes);
                routers = received;
                (parcel, None, None)
            } else if transferred {
                let (parcel, table) = services::parcel::RouterTable::from_header(&header)?;
                (parcel, Some(table), None)
            } else { (InlineParcel::decode(&header)?, None, None) };
            if parcel.node_sequence != inbound.sequences.node || (parcel.sublink == initial && parcel.parcel_sequence != inbound.sequences.initial) {
                return Err(protocol("unexpected network parcel sequence"));
            }
            let bytes = if let Some(bytes) = shared_bytes { bytes } else {
                let mut bytes = vec![0; parcel.payload_len];
                stream.read_exact(&mut bytes).await?;
                stream.read_exact(&mut [0; 7][..parcel.padding()]).await?;
                bytes
            };
            advance(&mut inbound.sequences.node)?;
            if let Some((file, descriptor)) = file_transfer {
                let mut trailer = [0; 56];
                stream.read_exact(&mut trailer).await?;
                file.validate(&trailer)?;
                if crate::network_sandbox::broker::connected() { return Err(protocol("brokered NetLog requires a path")); }
                inbound.network.start_log(parcel, &bytes, descriptor.into())?;
                continue;
            }
            if parcel.sublink == initial {
                advance(&mut inbound.sequences.initial)?;
                if !transferred { return Ok(Some(InboundParcel::Assembly(bytes))); }
            }
            if let Some(table) = table {
                let mut trailer = vec![0; table.trailer_len()];
                stream.read_exact(&mut trailer).await?;
                routers = table.decode(&trailer, parcel.sublink)?;
            }
            for router in &routers {
                use services::parcel::RouterTransfer;
                let sublink = match *router {
                    RouterTransfer::Closing { sublink, .. } => sublink,
                    RouterTransfer::Bypassed { sublink, decaying, state_offset, .. } => {
                        if !inbound.native_routes.insert(decaying) || !inbound.native_blocks.insert(state_offset) {
                            return Err(protocol("native receiver reuses an assigned route or block"));
                        }
                        sublink
                    }
                };
                if !inbound.native_routes.insert(sublink) { return Err(protocol("duplicate transferred sublink")); }
            }
            let mut readers = self.pipe_reader.borrow_mut();
            if let Some(reader) = readers.get_mut(&parcel.sublink) {
                if !routers.is_empty() || parcel.parcel_sequence != reader.sequence { return Err(protocol("invalid document pipe reader sequence")); }
                let update = bytes.as_slice().try_into().map_err(|_| protocol("invalid document pipe read size"))?;
                reader.ack(update)?;
                advance(&mut reader.sequence)?;
                continue;
            }
            drop(readers);
            if let Some(pending) = self.redirect_decision.borrow_mut().remove(&parcel.sublink) {
                if !routers.is_empty() || parcel.parcel_sequence != pending.sequence {
                    return Err(protocol("unexpected redirect decision sequence"));
                }
                pending.apply(&bytes)?;
                let route = inbound.document_routes.get_mut(&parcel.sublink).ok_or_else(|| protocol("redirect on closed loader"))?;
                advance(&mut route.incoming)?;
                continue;
            }
            if self.document_factory.is_some() && routers.is_empty() {
                return Ok(Some(InboundParcel::ClientNotification(parcel, bytes)));
            }
            if inbound.network.document_factory(parcel.sublink) && bytes.get(12..16) == Some(&native_service::document_request::CREATE_LOADER_AND_START.to_le_bytes()) {
                let context = self.context_headers.get().ok_or_else(|| protocol("missing document context"))?;
                let start = inbound.network.start_document(parcel, &bytes, routers, link, context)?;
                let (loader, _) = start.endpoints();
                let allocations = start.allocations();
                for (central, decaying, offset) in allocations {
                    inbound.document_routes.insert(central, DocumentEndpoint { loader, decaying, offset, incoming: 0 });
                }
                return Ok(Some(InboundParcel::Document(Box::new(start))));
            }
            if let Some(query) = inbound.network.cookie_query(parcel, &bytes, &routers)? {
                return Ok(Some(InboundParcel::CookieQuery(Box::new(query))));
            }
            let reply = if inbound.network.accepts(parcel.sublink, &bytes) && inbound.histogram.is_some() {
                inbound.network.dispatch(link, parcel, &bytes, &routers, self)?
            } else {
                let binding = inbound.histogram.as_mut().ok_or_else(|| protocol("unexpected network parcel route"))?;
                binding.dispatch(link, parcel, &bytes, &routers)?
            };
            if let Some(reply) = reply {
                let mut sending = self.sending.lock().await;
                if header_len == services::parcel::SHARED_FRAME_BYTES {
                    self.write_native_parcel(reply.route, reply.sequence, &mut sending.node, &reply.payload).await?;
                } else {
                    self.write_parcel(reply.route, reply.sequence, &mut sending.node, &reply.payload).await?;
                }
            }
        }
    }

    pub(crate) async fn receive<T: SocketMessage>(&self) -> io::Result<Option<T>> {
        let parcel = if let Some(link) = &self.node_link {
            let Some(parcel) = self.receive_service_payload(link).await? else { return Ok(None); };
            parcel
        } else {
            let mut stream = crate::socket_io::SocketReader(&self.stream);
            let mut header = [0; 4];
            if stream.read(&mut header[..1]).await? == 0 { return Ok(None); }
            stream.read_exact(&mut header[1..]).await?;
            let mut bytes = vec![0; services::decode_length(header)?];
            stream.read_exact(&mut bytes).await?;
            InboundParcel::Assembly(bytes)
        };
        T::decode(parcel).map(Some)
    }

    pub(crate) async fn forward<T: SocketMessage>(&self, messages: smol::channel::Sender<io::Result<Option<T>>>) {
        loop {
            let message = self.receive().await.and_then(|message: Option<T>| {
                if let Some(value) = &message { value.received(self)?; }
                Ok(message)
            });
            let terminal = !matches!(message, Ok(Some(_)));
            if messages.send(message).await.is_err() || terminal { return; }
        }
    }
}

/// Runs the execed network role using a relay and trust configuration chosen at launch.
///
/// # Errors
/// Returns an error for failure to apply the child privilege policy, a malformed control
/// session, or failure to establish its inherited socket.
pub fn serve(relay: SocketAddr, tls: BrowserTls) -> io::Result<()> {
    serve_with_bootstrap(relay, || {
        let channel = services::Channel::attach_stdin()?;
        crate::network_sandbox::broker::attach_plain()?;
        Ok((channel, tls))
    })
}

/// Runs the network role using the trust anchor granted by its launcher.
///
/// # Errors
/// Returns an error for sandbox or socket initialization, invalid bootstrap,
/// or a malformed control session.
pub fn serve_with_inherited_trust_anchor(relay: SocketAddr) -> io::Result<()> {
    serve_with_inherited_trust_anchor_inner(relay, None)
}

/// Runs the network role using the trust anchor granted by its launcher and a
/// fixed Unix verification timestamp in seconds.
///
/// # Errors
/// Returns an error for sandbox or socket initialization, invalid bootstrap,
/// or a malformed control session.
#[cfg(feature = "test-support")]
pub fn serve_with_inherited_trust_anchor_at(relay: SocketAddr, verification_time: i64) -> io::Result<()> {
    serve_with_inherited_trust_anchor_inner(relay, Some(verification_time))
}

fn serve_with_inherited_trust_anchor_inner(relay: SocketAddr, verification_time: Option<i64>) -> io::Result<()> {
    serve_with_bootstrap(relay, || {
        let (channel, bootstrap) = services::Channel::attach_stdin_with_bootstrap()?;
        let (anchor, managed) = match load_anchor(&channel, bootstrap)? {
            AnchorData::Mapped(mapping) => trust_bootstrap::decode(Cow::Borrowed(mapping.as_bytes()))?,
            AnchorData::FileBytes(bytes) => trust_bootstrap::decode(Cow::Owned(bytes))?,
        };
        let anchors = std::iter::once((TrustKind::Anchor, anchor)).chain(managed.into_iter().map(|der|
            (TrustKind::AnchorWithEnforcedConstraints, der))).map(|(kind, der)|
            TrustEntry { kind, der, dns_names: Vec::new(), cidrs: Vec::new() }).collect();
        let mut policy = CertificatePolicy::new(anchors);
        if let Some(time) = verification_time {
            policy = policy.with_verification_time(time);
        }
        Ok((channel, BrowserTls::new(policy)))
    })
}

fn serve_with_bootstrap(relay: SocketAddr,
    initialize: impl FnOnce() -> io::Result<(services::Channel, BrowserTls)>) -> io::Result<()> {
    // SAFETY: on Linux a zeroed sigset_t represents an empty set. The call
    // reads that set and updates only the calling worker thread.
    let result = unsafe {
        let empty: libc::sigset_t = std::mem::zeroed();
        libc::pthread_sigmask(libc::SIG_SETMASK, &raw const empty, std::ptr::null_mut())
    };
    if result != 0 { return Err(io::Error::from_raw_os_error(result)); }
    let sandbox = crate::network_sandbox::install()?;
    smol::initialize_caller_driven_stream_reactor(sandbox.new_epoll()?)?;
    let (channel, tls) = initialize()?;
    let mut socket = Socket::new(channel)?;
    socket.receiving.get_mut().histogram = Some(histogram::Binding::Unbound);
    let files = crate::network_sandbox::broker::storage_channel()?;
    let output = socket.receiving.get_mut().network.output.clone();
    let socket = Rc::new(socket);
    let executor = Rc::new(smol::LocalExecutor::new());
    let transport = Rc::new(ChildTransport { relay, counter: Arc::new(ConnectionCounter::default()), tls,
        sessions: crate::https::DocumentSessions::new(&executor) });
    let (tx, rx) = smol::channel::bounded(1);
    let reader = Rc::clone(&socket);
    let receive = executor.spawn(async move { reader.forward(tx).await });
    let requests = serve_requests(&executor, &socket, rx, transport);
    smol::block_on(executor.run(async {
        let outcome = smol::future::or(requests, storage::serve(files, output)).await;
        receive.cancel().await;
        outcome
    }))
}

struct ChildTransport {
    relay: SocketAddr,
    counter: Arc<ConnectionCounter>,
    tls: BrowserTls,
    sessions: crate::https::DocumentSessions,
}

struct ActiveRequest {
    cancel: smol::channel::Sender<()>,
    decision: Option<smol::channel::Sender<HeadAction>>,
    credits: Option<smol::channel::Sender<()>>,
    upload: Option<(smol::channel::Sender<Result<Vec<u8>, String>>, Rc<std::cell::Cell<bool>>)>,
    task: smol::Task<io::Result<()>>,
}

struct ActiveNative {
    cancel: smol::channel::Sender<()>,
    task: smol::Task<io::Result<()>>,
}

async fn serve_requests(executor: &smol::LocalExecutor<'static>, socket: &Rc<Socket>,
    input: smol::channel::Receiver<io::Result<Option<ClientMessage>>>, transport: Rc<ChildTransport>) -> io::Result<()> {
    let (completed, finished) = smol::channel::bounded(MAX_ACTIVE_REQUESTS);
    let mut active: HashMap<u64, ActiveRequest> = HashMap::new();
    let (native_completed, native_finished) = smol::channel::bounded(MAX_ACTIVE_REQUESTS);
    let mut native_tasks: HashMap<u64, ActiveNative> = HashMap::new();
    let (cookie_completed, cookie_finished) = smol::channel::bounded(MAX_ACTIVE_REQUESTS);
    let mut cookie_tasks: HashMap<(u64, u64), smol::Task<io::Result<()>>> = HashMap::new();
    let mut native_cookies = false;
    let mut cookie_actor: Option<smol::Task<()>> = None;
    let mut cookie_rows = Vec::new();
    let mut last_management = 0;
    let mut companions = HashMap::<u64, DocumentCompanion>::new();
    let mut last = 0;
    loop {
        let native_done = async { native_finished.recv().await };
        let incoming = smol::future::or(async { Err(finished.recv().await) }, async { Ok(input.recv().await) });
        let next = match smol::future::or(async { Ok(incoming.await) }, async {
            Err(smol::future::or(async { Ok(native_done.await) }, async { Err(cookie_finished.recv().await) }).await)
        }).await {
            Ok(next) => next,
            Err(Ok(done)) => {
                let loader = done.map_err(|_| protocol("native completion queue closed"))?;
                native_tasks.remove(&loader).ok_or_else(|| protocol("unknown native completion"))?.task.await?;
                continue;
            }
            Err(Err(done)) => {
                let key = done.map_err(|_| protocol("cookie completion queue closed"))?;
                cookie_tasks.remove(&key).ok_or_else(|| protocol("unknown cookie completion"))?.await?;
                continue;
            }
        };
        let command = match next {
            Ok(command) => command.map_err(|_| io::ErrorKind::UnexpectedEof)??,
            Err(finished) => {
                let id = finished.expect("the network owner retains the completion sender");
                active.remove(&id).expect("the completed request is active").task.await?;
                continue;
            }
        };
        match command {
            None => {
                for request in active.into_values() { request.task.cancel().await; }
                for request in native_tasks.into_values() { request.task.cancel().await; }
                for task in cookie_tasks.into_values() { task.cancel().await; }
                if let Some(actor) = cookie_actor { actor.cancel().await; }
                return Ok(());
            }
            Some(ClientMessage::CookieOwnerStart { .. }) => {},
            Some(ClientMessage::CookieOwnerChunk { rows }) => {
                for row in rows { cookie_rows.push(profile_cookies::CanonicalCookie::try_from(row)?); }
            }
            Some(ClientMessage::CookieOwnerReady) => {
                let (owner, actor) = cookie_persistence::Owner::new(std::mem::take(&mut cookie_rows));
                let mut selected = socket.worker_cookies.borrow_mut();
                if !matches!(*selected, WorkerCookies::StagedSealed) { return Err(protocol("cookie owner startup out of order")); }
                *selected = WorkerCookies::Staged(Arc::new(owner));
                cookie_actor = Some(executor.spawn(actor.run(Rc::clone(socket))));
            }
            Some(ClientMessage::CookieOwnerAck { .. }) => {},
            Some(ClientMessage::ManageCookies { id, operation }) => {
                while let Ok(done) = cookie_finished.try_recv() {
                    cookie_tasks.remove(&done).ok_or_else(|| protocol("unknown cookie completion"))?.await?;
                }
                if id <= last_management || cookie_tasks.len() >= MAX_ACTIVE_REQUESTS {
                    return Err(protocol("invalid cookie management request"));
                }
                last_management = id;
                let owner = match &*socket.worker_cookies.borrow() {
                    WorkerCookies::Staged(owner) => Arc::clone(owner),
                    _ => return Err(protocol("cookie management requires staged owner")),
                };
                let key = (0, id);
                let completed = cookie_completed.clone();
                let socket = Rc::clone(socket);
                let task = executor.spawn(async move {
                    let reply = owner.manage(operation).await.ok();
                    let result = cookie_persistence::send_management_reply(&socket, id, reply).await;
                    completed.send(key).await.map_err(|_| protocol("cookie completion queue closed"))?;
                    result
                });
                cookie_tasks.insert(key, task);
            }
            Some(ClientMessage::CookieQuery(query)) => {
                while let Ok(done) = cookie_finished.try_recv() {
                    cookie_tasks.remove(&done).ok_or_else(|| protocol("unknown cookie completion"))?.await?;
                }
                let owner = match &*socket.worker_cookies.borrow() {
                    WorkerCookies::Staged(owner) => Arc::clone(owner),
                    _ => return Err(protocol("CookieManager query requires staged owner")),
                };
                let key = (query.route, query.sequence);
                if cookie_tasks.len() >= MAX_ACTIVE_REQUESTS || cookie_tasks.contains_key(&key) {
                    return Err(protocol("too many native requests"));
                }
                let completed = cookie_completed.clone();
                let socket = Rc::clone(socket);
                let task = executor.spawn(async move {
                    let result = async {
                        if let Some(previous) = &query.previous { let _ = previous.recv().await; }
                        if query.closed() { return Ok(()); }
                        let list = owner.cookie_list(query.query.clone()).await?;
                        let reply = native_service::cookie_list::reply(query.route, query.sequence, &query.request, &list)?;
                        let mut sending = socket.sending.lock().await;
                        if !query.closed() { socket.write_native_parcel(reply.route, reply.sequence, &mut sending.node, &reply.payload).await?; }
                        Ok(())
                    }.await;
                    drop(query);
                    completed.send(key).await.map_err(|_| protocol("cookie completion queue closed"))?;
                    result
                });
                cookie_tasks.insert(key, task);
            }
            Some(ClientMessage::SubscribeNativeCookies) if !native_cookies && native_tasks.is_empty() => {
                native_cookies = true;
            }
            Some(ClientMessage::DocumentCompanion { loader, companion }) if companion.id > last => {
                if companions.len() >= MAX_ACTIVE_REQUESTS || companions.contains_key(&loader) {
                    return Err(protocol("too many or duplicate document companions"));
                }
                last = companion.id;
                companions.insert(loader, companion);
            }
            Some(ClientMessage::StartDocument(document)) => {
                let (loader, client) = document.endpoints();
                if let Some(companion) = companions.remove(&loader) {
                    let id = companion.id;
                    if active.len() + native_tasks.len() >= MAX_ACTIVE_REQUESTS {
                        let peer = ExchangePeer { socket, id, trace: companion.trace };
                        let (_, cancelled) = smol::channel::bounded(1);
                        let native = document_pipe::OneHop::new(socket, loader, client, document.request.target(), transport.relay, cancelled);
                        finish_exchange(&peer, Some(native), ServerMessage::Failed { id, code: crate::cdp::ERR_FAILED }, crate::cdp::ERR_FAILED, 0, 0).await?;
                        continue;
                    }
                    let target = document.request.target().to_owned();
                    let cookie_policy = companion.cookie_owner.then_some(RequestCookies::Navigation(companion.cookie_expectation));
                    let mut fields = document.request.into_fields();
                    fields.cookie_line = companion.cookie_line;
                    let parameters = RequestParameters::NativeDocument { fields, transfer: companion.transfer, capture_cache_body: companion.capture_cache_body };
                    let (cancel, cancelled) = smol::channel::bounded(1);
                    let (decision, answer) = smol::channel::bounded(1);
                    let (credits, downloads) = smol::channel::bounded(1);
                    let completed = completed.clone();
                    let socket = Rc::clone(socket);
                    let transport = Rc::clone(&transport);
                    let task = executor.spawn(async move {
                        let peer = ExchangePeer { socket: &socket, id, trace: companion.trace };
                        let result = match peer.mark(WorkerPhase::FactoryStarted).await {
                            Ok(()) => run_request(&peer, &target, parameters, &transport, &cancelled, Some(answer), Some(downloads), None,
                                Some(document_pipe::OneHop::new(&socket, loader, client, &target, transport.relay, cancelled.clone())), cookie_policy).await,
                            Err(error) => Err(error),
                        };
                        completed.send(id).await.map_err(|_| protocol("completion queue closed"))?;
                        result
                    });
                    active.insert(id, ActiveRequest { cancel, decision: Some(decision), credits: Some(credits), upload: None, task });
                    continue;
                }
                if active.len() + companions.len() + native_tasks.len() >= MAX_ACTIVE_REQUESTS {
                    return Err(protocol("too many native documents"));
                }
                if native_tasks.contains_key(&loader) { return Err(protocol("duplicate native document loader")); }
                let (cancel, cancelled) = smol::channel::bounded(1);
                let transport = Rc::clone(&transport);
                let socket = Rc::clone(socket);
                let completed = native_completed.clone();
                let task = executor.spawn(async move {
                    let result = document_pipe::dispatch(document, socket, transport, cancelled, native_cookies).await;
                    let _ = completed.send(loader).await;
                    result
                });
                native_tasks.insert(loader, ActiveNative { cancel, task });
            }
            Some(ClientMessage::CloseDocument(loader)) => {
                if let Some(request) = native_tasks.get(&loader) { request.cancel.close(); }
            }
            Some(ClientMessage::Cancel { id }) if id <= last => {
                if let Some(request) = active.get(&id) { let _ = request.cancel.try_send(()); }
            }
            Some(ClientMessage::Decide { id, action }) if id <= last => {
                if let Some(request) = active.get_mut(&id) {
                    let decision = request.decision.take().ok_or_else(|| protocol("unexpected response head decision"))?;
                    let _ = decision.try_send(action);
                }
            }
            Some(ClientMessage::DownloadCredit { id }) if id <= last => {
                if let Some(request) = active.get(&id) {
                    let credits = request.credits.as_ref().ok_or_else(|| protocol("unexpected stream credit"))?;
                    if matches!(credits.try_send(()), Err(smol::channel::TrySendError::Full(_))) {
                        return Err(protocol("the browser issued multiple stream credits"));
                    }
                }
            }
            Some(ClientMessage::UploadData { id, chunk }) if id <= last => {
                if let Some(request) = active.get(&id) {
                    let (upload, waiting) = request.upload.as_ref().ok_or_else(|| protocol("unexpected upload data"))?;
                    if !waiting.replace(false) { return Err(protocol("unsolicited upload data")); }
                    if chunk.as_ref().is_ok_and(|bytes| bytes.len() > BODY_FRAME) { return Err(protocol("upload chunk exceeds limit")); }
                    if matches!(upload.try_send(chunk), Err(smol::channel::TrySendError::Full(_))) {
                        return Err(protocol("unsolicited upload data"));
                    }
                }
            }
            Some(ClientMessage::Fetch { id, url, parameters, trace }) if id > last => {
                last = id;
                let cookie_policy = match &parameters {
                    RequestParameters::Resource { cookie_policy, .. } | RequestParameters::StreamedResource { cookie_policy, .. }
                    | RequestParameters::ResourceUpload { cookie_policy, .. } => cookie_policy.clone().map(RequestCookies::Resource),
                    RequestParameters::Document { fields, .. } if fields.cookie_owner => Some(RequestCookies::Navigation(fields.cookie_expectation())),
                    _ => None,
                };
                if active.len() + companions.len() + native_tasks.len() >= MAX_ACTIVE_REQUESTS {
                    let peer = ExchangePeer { socket, id, trace };
                    peer.finish(ServerMessage::Failed { id, code: crate::cdp::ERR_FAILED }).await?;
                } else {
                    let (cancel, cancelled) = smol::channel::bounded(1);
                    let (decision, answer) = if parameters.waits_for_head_decision() {
                        let (decision, answer) = smol::channel::bounded(1);
                        (Some(decision), Some(answer))
                    } else { (None, None) };
                    let (credits, downloads) = if parameters.has_stream_credit() {
                        let (credits, downloads) = smol::channel::bounded(1);
                        (Some(credits), Some(downloads))
                    } else { (None, None) };
                    let (upload, reader) = if matches!(&parameters, RequestParameters::ResourceUpload { .. }) {
                        let (reader, demand, upload) = upload::UploadReader::new();
                        let waiting = Rc::new(std::cell::Cell::new(false));
                        (Some((upload, Rc::clone(&waiting))), Some((reader, demand, waiting)))
                    } else { (None, None) };
                    let completed = completed.clone();
                    let socket = Rc::clone(socket);
                    let transport = Rc::clone(&transport);
                    let task = executor.spawn(async move {
                        let peer = ExchangePeer { socket: &socket, id, trace };
                        let result = run_request(&peer, &url, parameters, &transport, &cancelled, answer, downloads, reader, None, cookie_policy).await;
                        completed.send(id).await.map_err(|_| protocol("completion queue closed"))?;
                        result
                    });
                    active.insert(id, ActiveRequest { cancel, decision, credits, upload, task });
                }
            }
            Some(_) => return Err(protocol("unexpected network command")),
        }
    }
}

struct ExchangePeer<'a> {
    socket: &'a Socket,
    id: u64,
    trace: bool,
}

impl ExchangePeer<'_> {
    async fn mark(&self, phase: WorkerPhase) -> io::Result<()> {
        if self.trace && let Some(stamp) = Stamp::now() {
            self.socket.send(&ServerMessage::Trace { id: self.id, phase, stamp }).await?;
        }
        Ok(())
    }

    async fn head(&self, mut response: TransportHead) -> io::Result<()> {
        if response.head.status == 401 {
            response.auth_preferences = Some(*self.socket.auth_preferences.lock().expect("auth preferences mutex poisoned"));
        }
        self.mark(WorkerPhase::ResponseHead).await?;
        self.socket.send(&ServerMessage::Head { id: self.id, response }).await
    }

    async fn cache_body(&self, body: &[u8], cancelled: &smol::channel::Receiver<()>) -> io::Result<bool> {
        for bytes in body.chunks(BODY_FRAME) {
            if cancelled.try_recv().is_ok() { return Ok(false); }
            self.socket.send(&ServerMessage::CacheBodyData { id: self.id, bytes: bytes.to_vec() }).await?;
        }
        Ok(true)
    }

    async fn finish(&self, message: ServerMessage) -> io::Result<()> {
        let phase = match message {
            ServerMessage::Finished { .. } => WorkerPhase::Finished,
            ServerMessage::Failed { .. } => WorkerPhase::Failed,
            ServerMessage::Cancelled { .. } => WorkerPhase::Cancelled,
            _ => unreachable!("only a terminal response ends the exchange"),
        };
        self.mark(phase).await?;
        self.socket.send(&message).await
    }
}

async fn run_request(peer: &ExchangePeer<'_>, url: &str, parameters: RequestParameters, transport: &ChildTransport,
    cancelled: &smol::channel::Receiver<()>, answer: Option<smol::channel::Receiver<HeadAction>>,
    downloads: Option<smol::channel::Receiver<()>>, upload: Option<(upload::UploadReader, smol::channel::Receiver<()>, Rc<std::cell::Cell<bool>>)>,
    mut native: Option<document_pipe::OneHop<'_>>, cookie_policy: Option<RequestCookies>) -> io::Result<()> {
    let id = peer.id;
    peer.mark(WorkerPhase::Started).await?;
    let truncated = RefCell::new(None);
    let payload_length = std::cell::Cell::new(0);
    let result = match execute(peer, url, parameters, transport, cancelled, answer, downloads, upload, &truncated, &mut native, &payload_length, cookie_policy).await {
        Ok(Some(Err(FetchError::SharedDocument(ERR_COOKIE_SNAPSHOT_CHANGED)))) => {
            peer.socket.send(&ServerMessage::CookieSnapshotChanged { id }).await?;
            return finish_exchange(peer, native, ServerMessage::Failed { id, code: crate::cdp::ERR_ABORTED }, crate::cdp::ERR_ABORTED, 0, 0).await;
        }
        Ok(Some(response)) => response,
        Ok(None) => return finish_exchange(peer, native, ServerMessage::Cancelled { id }, crate::cdp::ERR_ABORTED, 0, 0).await,
        Err(error) if error.kind() == io::ErrorKind::Unsupported && native.is_some() => {
            return finish_exchange(peer, native, ServerMessage::Failed { id, code: ERR_NOT_IMPLEMENTED }, ERR_NOT_IMPLEMENTED, 0, 0).await;
        }
        Err(error) => return Err(error),
    };
    let ProcessResponse { response, encoded_length, encoded_body } = match result {
        Ok(response) if response.response.body.len() <= MAX_DOCUMENT_BYTES => response,
        Err(error) => {
            if let Some(body) = truncated.into_inner() && !peer.cache_body(&body, cancelled).await? {
                return finish_exchange(peer, native, ServerMessage::Cancelled { id }, crate::cdp::ERR_ABORTED, 0, 0).await;
            }
            let code = error.net_error().unwrap_or(crate::cdp::ERR_FAILED);
            return finish_exchange(peer, native, ServerMessage::Failed { id, code }, code, 0, payload_length.get()).await;
        }
        Ok(_) => return finish_exchange(peer, native, ServerMessage::Failed { id, code: crate::cdp::ERR_FAILED }, crate::cdp::ERR_FAILED, 0, 0).await,
    };
    for bytes in response.body.chunks(BODY_FRAME) {
        if cancelled.try_recv().is_ok() { return finish_exchange(peer, native, ServerMessage::Cancelled { id }, crate::cdp::ERR_ABORTED, 0, 0).await; }
        if let Some(pipe) = &mut native {
            if let Err(error) = pipe.body(bytes, false).await {
                if error.kind() == io::ErrorKind::Interrupted { return finish_exchange(peer, native, ServerMessage::Cancelled { id }, crate::cdp::ERR_ABORTED, 0, 0).await; }
                return Err(error);
            }
        } else { peer.socket.send(&ServerMessage::Data { id, bytes: bytes.to_vec() }).await?; }
    }
    if let Some(encoded) = encoded_body && !peer.cache_body(&encoded, cancelled).await? {
        return finish_exchange(peer, native, ServerMessage::Cancelled { id }, crate::cdp::ERR_ABORTED, 0, 0).await;
    }
    finish_exchange(peer, native, ServerMessage::Finished { id, encoded_length }, 0, encoded_length as u64, payload_length.get()).await
}

async fn finish_exchange(peer: &ExchangePeer<'_>, native: Option<document_pipe::OneHop<'_>>, message: ServerMessage, error: i32, total: u64, encoded: u64) -> io::Result<()> {
    if let Some(native) = native {
        peer.mark(if error == 0 { WorkerPhase::Finished } else if error == crate::cdp::ERR_ABORTED { WorkerPhase::Cancelled } else { WorkerPhase::Failed }).await?;
        native.finish(error, total, encoded).await
    } else { peer.finish(message).await }
}

enum Exchange {
    Cancelled,
    Head(TransportHead),
    BodyData(OutgoingChunk),
    UploadNeeded,
    Finished(Result<ProcessResponse, FetchError>),
}

enum RequestCookies { Navigation(Option<Vec<u8>>), Resource(cookie_persistence::ResourceCookies) }

async fn apply_request_cookies(owner: &Option<(Arc<cookie_persistence::Owner>, RequestCookies)>,
    url: &str, head: &NetworkHead) -> io::Result<()> {
    if let Some((owner, policy)) = owner {
        let values = head.headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case(b"set-cookie"))
            .filter_map(|(_, value)| std::str::from_utf8(value).ok().map(str::to_owned)).collect();
        match policy {
            RequestCookies::Navigation(_) => owner.receive(url, values).await?,
            RequestCookies::Resource(cookie_persistence::ResourceCookies::Include(context)) => owner.resource_receive(url, context.clone(), values).await?,
            RequestCookies::Resource(cookie_persistence::ResourceCookies::Omit) => unreachable!("omitted cookies have no owner"),
        }
    }
    Ok(())
}

async fn execute(peer: &ExchangePeer<'_>, url: &str, parameters: RequestParameters, transport: &ChildTransport,
    cancelled: &smol::channel::Receiver<()>, answer: Option<smol::channel::Receiver<HeadAction>>,
    downloads: Option<smol::channel::Receiver<()>>, upload: Option<(upload::UploadReader, smol::channel::Receiver<()>, Rc<std::cell::Cell<bool>>)>,
    truncated: &RefCell<Option<Vec<u8>>>, native: &mut Option<document_pipe::OneHop<'_>>, payload_length: &std::cell::Cell<u64>,
    cookie_policy: Option<RequestCookies>)
    -> io::Result<Option<Result<ProcessResponse, FetchError>>> {
    let (_hold, deadline) = runtime::Deadline::controlled();
    let (observe, heads) = smol::channel::bounded(1);
    let (body, chunks) = smol::channel::bounded(1);
    let (native_head, native_heads) = smol::channel::bounded(1);
    let native_observer = native.as_ref().map(|_| native_head);
    let owner = match (&*peer.socket.worker_cookies.borrow(), cookie_policy) {
        (WorkerCookies::Staged(_), Some(RequestCookies::Resource(cookie_persistence::ResourceCookies::Omit))) | (_, None) => None,
        (WorkerCookies::Staged(owner), Some(policy)) => Some((Arc::clone(owner), policy)),
        (_, Some(_)) => return Err(protocol("request cookie owner is absent")),
    };
    let mut parameters = parameters;
    if let Some((owner, policy)) = &owner {
        let line = match policy {
            RequestCookies::Navigation(_) => owner.header(url).await?,
            RequestCookies::Resource(cookie_persistence::ResourceCookies::Include(context)) => owner.resource_header(url, context.clone()).await?,
            RequestCookies::Resource(cookie_persistence::ResourceCookies::Omit) => unreachable!("omitted cookies have no owner"),
        };
        let expected = match (&parameters, policy) {
            (_, RequestCookies::Navigation(expected)) => expected.as_deref(),
            (RequestParameters::Resource { fields, .. }, RequestCookies::Resource(_)) => fields.cookie_expectation.as_deref(),
            _ => None,
        };
        if expected.is_some_and(|expected| expected != line.as_bytes()) {
            return Ok(Some(Err(FetchError::SharedDocument(ERR_COOKIE_SNAPSHOT_CHANGED))));
        }
        match &mut parameters {
            RequestParameters::NativeDocument { fields, .. } => fields.cookie_line = line.into_bytes(),
            RequestParameters::Document { fields, .. } | RequestParameters::Resource { fields, .. }
            | RequestParameters::StreamedResource { fields, .. } | RequestParameters::ResourceUpload { fields, .. } => fields.cookie_line = line.into_bytes(),
            _ => return Err(protocol("invalid request for staged cookie owner")),
        }
    }
    let (mut reader, demand, waiting) = match upload { Some((reader, demand, waiting)) => (Some(reader), Some(demand), Some(waiting)), None => (None, None, None) };
    let mut request = pin!(document(transport, url, parameters, peer.socket.context_headers.get(), deadline, observe, answer, body, truncated, native_observer, payload_length, reader.as_mut()));
    let mut reported = false;
    loop {
        let control = async { let _ = cancelled.recv().await; Exchange::Cancelled };
        let head = async {
            if !reported && let Ok(head) = heads.recv().await { return Exchange::Head(head); }
            std::future::pending().await
        };
        let finished = async { Exchange::Finished(request.as_mut().await) };
        let chunk = async {
            if let Ok(chunk) = chunks.recv().await { return Exchange::BodyData(chunk); }
            std::future::pending().await
        };
        let upload = async {
            if let Some(demand) = &demand && demand.recv().await.is_ok() { return Exchange::UploadNeeded; }
            std::future::pending().await
        };
        match smol::future::or(control, smol::future::or(head, smol::future::or(upload, smol::future::or(chunk, finished)))).await {
            Exchange::Cancelled => return Ok(None),
            Exchange::UploadNeeded => {
                if waiting.as_ref().expect("upload demand has state").replace(true) { return Err(protocol("duplicate upload demand")); }
                peer.socket.send(&ServerMessage::UploadNeeded { id: peer.id }).await?;
            }
            Exchange::Head(response) => {
                apply_request_cookies(&owner, url, &response.head).await?;
                if let Some(native) = native.as_mut() {
                    peer.mark(WorkerPhase::ResponseHead).await?;
                    let raw = native_heads.recv().await.map_err(|_| protocol("missing raw native response"))?;
                    native.head(peer.id, response, raw).await?;
                } else { peer.head(response).await?; }
                reported = true;
            }
            Exchange::BodyData(chunk) => {
                    for bytes in chunk.bytes.chunks(BODY_FRAME) {
                        if let Some(native) = native.as_mut() {
                            if let Err(error) = native.body(bytes, chunk.delivery == BodyDelivery::Download).await {
                                if error.kind() == io::ErrorKind::Interrupted { return Ok(None); }
                                return Err(error);
                            }
                            continue;
                        }
                        match chunk.delivery {
                            BodyDelivery::Document => peer.socket.send(&ServerMessage::Data { id: peer.id, bytes: bytes.to_vec() }).await?,
                            BodyDelivery::Download | BodyDelivery::Resource => {
                                peer.socket.send(&ServerMessage::DownloadData { id: peer.id, bytes: bytes.to_vec() }).await?;
                                let credits = downloads.as_ref().expect("a credit-gated stream has a credit channel");
                                let granted = smol::future::or(async { let _ = cancelled.recv().await; false },
                                    async { credits.recv().await.is_ok() }).await;
                                if !granted { return Ok(None); }
                            }
                            BodyDelivery::Buffered => unreachable!("buffered bodies are returned at completion"),
                        }
                }
                let _ = chunk.sent.try_send(());
            }
            Exchange::Finished(result) => {
                if !reported && let Ok(response) = heads.try_recv() {
                    if let Some(native) = native.as_mut() {
                        peer.mark(WorkerPhase::ResponseHead).await?;
                        let raw = native_heads.recv().await.map_err(|_| protocol("missing raw native response"))?;
                        native.head(peer.id, response, raw).await?;
                    } else { peer.head(response).await?; }
                } else if !reported && result.is_ok() {
                    return Err(protocol("the network transport finished without a response head"));
                }
                return Ok(Some(result));
            }
        }
    }
}

async fn document(transport: &ChildTransport, url: &str, parameters: RequestParameters, headers: Option<&NetworkContextHeaders>,
    deadline: runtime::Deadline, observe: smol::channel::Sender<TransportHead>,
    answer: Option<smol::channel::Receiver<HeadAction>>, body: smol::channel::Sender<OutgoingChunk>,
    truncated: &RefCell<Option<Vec<u8>>>, native_head: Option<smol::channel::Sender<crate::cdp::NativeDocumentHead>>, payload_length: &std::cell::Cell<u64>,
    upload: Option<&mut upload::UploadReader>) -> Result<ProcessResponse, FetchError> {
    let log = NetLog::disabled();
    let relay = transport.relay;
    let counter = Arc::clone(&transport.counter);
    let tls = &transport.tls;
    if let RequestParameters::Resource { .. } | RequestParameters::StreamedResource { .. } | RequestParameters::ResourceUpload { .. } = parameters {
        let capture = parameters.captures_cache_body();
        let (fields, pool_key, streaming) = match parameters {
            RequestParameters::Resource { fields, pool_key, .. } => (fields, pool_key, false),
            RequestParameters::StreamedResource { fields, pool_key, .. } => (fields, pool_key, true),
            RequestParameters::ResourceUpload { fields, pool_key, .. } => (fields, pool_key, false),
            _ => unreachable!(),
        };
        let cdp = if streaming { Cdp::with_resource_transport(body) } else { Cdp::disabled() };
        if capture { cdp.capture_cache_body(); }
        let answer = answer.expect("resource requests have a response policy channel");
        let gate = |status, fields: &[(&[u8], &[u8])], protocol: &str, reason: &str| {
            let delivery = if streaming { BodyDelivery::Resource } else { BodyDelivery::Buffered };
            let head = cdp.resource_transport_head(status, fields, protocol, reason, delivery);
            if observe.try_send(head).is_err() { HeadAction::Reject.into() }
            else { HeadDecision::Await(answer.clone()) }
        };
        let info = fields.into_info(url, headers)?;
        let response = if url.starts_with("https://") {
            let pool = pool_key.as_ref().map(|key| (&transport.sessions, key));
            match upload {
                Some(upload) => crate::https::https_streamed_resource(relay, counter, url, &info, upload, tls, pool, &gate, &cdp).await,
                None => crate::https::https_resource(relay, counter, url, &info, tls, pool, &gate, &cdp).await,
            }
        } else {
            crate::http_request_through(relay, counter, url, info, None, None, &log, &cdp,
                crate::content_decoding::BodyMode::Document, Some(&gate)).await
        }?;
        return Ok(ProcessResponse { encoded_length: cdp.transport_length().unwrap_or(response.body.len()), response, encoded_body: cdp.take_encoded_body() });
    }
    let cdp = match &parameters {
        RequestParameters::NativeDocument { transfer, .. } => Cdp::with_native_transport(observe, native_head.expect("native request has a head receiver"), *transfer, body, answer, url),
        RequestParameters::Document { transfer, .. } => Cdp::with_transport_body(observe, *transfer, body, answer),
        _ => Cdp::with_transport_head(observe),
    };
    if parameters.captures_cache_body() { cdp.capture_cache_body(); }
    let info = match parameters {
        RequestParameters::Document { fields, .. } => Some(fields.into_info(url, headers)?),
        RequestParameters::NativeDocument { fields, .. } => Some(fields),
        RequestParameters::Raw => None,
        RequestParameters::Resource { .. } | RequestParameters::StreamedResource { .. } | RequestParameters::ResourceUpload { .. } => unreachable!("resource requests use their policy gate"),
    };
    let response = match info {
        Some(info) if url.starts_with("https://") => crate::https::https_isolated_document(relay, counter, url, tls, &transport.sessions, &info, &log, &cdp).await.outcome,
        Some(info) if crate::canonical_http_target(url) => crate::http_request_through(relay, counter, url, info, None, None,
            &log, &cdp, crate::content_decoding::BodyMode::Document, None).await,
        Some(_) => Err(FetchError::InvalidTarget),
        None => DocumentGet::new(url, headers)?.fetch(relay, counter, tls, deadline, &log, &cdp).await,
    };
    if response.is_ok() || !cdp.transports_cache_repair() {
        payload_length.set(cdp.transport_payload());
    }
    if response.is_err() { truncated.replace(cdp.take_truncated_body()); }
    let response = response?;
    let encoded_length = cdp.transport_length().unwrap_or(response.body.len());
    Ok(ProcessResponse { response, encoded_length, encoded_body: cdp.take_encoded_body() })
}

fn protocol(message: &'static str) -> io::Error { io::Error::new(io::ErrorKind::InvalidData, message) }

#[cfg(test)]
mod document_lifetime_tests;

#[cfg(all(test, target_os = "linux"))]
mod lifecycle_tests;
