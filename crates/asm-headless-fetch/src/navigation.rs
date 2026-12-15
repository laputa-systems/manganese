use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::io;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use devtools_endpoint::endpoint::{CachePolicy, CommittedDocument, Endpoint, EventPublisher, NavigationCommand, NavigationReceiver, NavigationReferrerPolicy, NavigationResult, PageCommand, StopLoadingCommand, TargetLifetime};
use devtools_endpoint::handler::Session;
use devtools_endpoint::cookie_access::{CookieCommand, CookieError, CookieReply};
use devtools_endpoint::launch;
use devtools_endpoint::registry::{IdSource, RandomIds};
use net_policy::hsts::HstsPreloads;
use runtime::{Deadline, DeadlineTrigger};
use smol::channel::{Receiver, Sender};
use tls_client::BrowserTls;

use crate::{Cdp, ConnectionCounter, FetchError, NetworkResponse, NetLog, RedirectFailure, http_navigate};
use crate::event_stream::{EventSourceClose, EventSourceCredentials, EventSourceEvent, EventSourceRequest, EventSourceStream, ResponseHead, ResponseStream};
use crate::http_allowance::HttpAllowance;
use crate::network_role::{DocumentTransfer, NetworkRole, RequestError, RequestFields, RequestParameters};
use crate::network_role::cookie_persistence::{BrowserStore, BrowserStoreCleanup};
use crate::process_documents::{ProcessDocuments, StartupCancelled};
use crate::resource_fetch::{BrowserPreflights, CorsRequest, CorsResourceError, HeadAction, HopOrigin, PreflightPartition, ResourceCookieAccess, ResourceHopPolicy, ResourceMode, ResourceRedirectMode, ResourceResponse, ResourceTransport};
use crate::transport_security::TransportSecurity;

enum FirstNavigationResult {
    TargetClosed,
    Cancelled,
    UpgradeTimedOut,
    Head(crate::cdp::ResponseHead),
    Finished(Result<NetworkResponse, FetchError>),
}

pub(crate) struct PageNetwork {
    #[cfg(feature = "blink-renderer")]
    renderers: RefCell<HashMap<String, smol::Task<()>>>,
    executor: std::rc::Weak<smol::LocalExecutor<'static>>,
    transport: Transport,
    publisher: EventPublisher,
    cookies: RefCell<cookies::CookieJar>,
    credentials: Rc<RefCell<crate::http_auth::CredentialCache>>,
    cache: Rc<crate::document_cache::DocumentCache>,
    filters: Option<crate::adblock_seed::ProfileFilters>,
    cookie_settings: net_policy::CookieSettings,
    preflights: BrowserPreflights,
    transport_security: TransportSecurity,
    https_upgrades: HttpAllowance,
    downloads: crate::download::DownloadContext,
    #[cfg(test)]
    cookie_dispatch_gate: RefCell<Option<(Sender<bool>, Receiver<()>)>>,
}

struct LocalTransport {
    relay: SocketAddr,
    counter: Arc<ConnectionCounter>,
    tls: BrowserTls,
    sessions: crate::https::DocumentSessions,
}

enum Transport {
    Local(LocalTransport),
    Process(ProcessDocuments),
}

enum TransportConfig {
    Local { relay: SocketAddr, counter: Arc<ConnectionCounter>, tls: Box<dyn FnOnce() -> BrowserTls + Send> },
    Process(NetworkRole),
}

impl TransportConfig {
    fn local(relay: SocketAddr, counter: Arc<ConnectionCounter>, tls: impl FnOnce() -> BrowserTls + Send + 'static) -> Self {
        Self::Local { relay, counter, tls: Box::new(tls) }
    }
}

impl PageNetwork {
    async fn debugger_cookies(&self, page_url: &str, urls: &[String]) -> io::Result<Vec<devtools_endpoint::cookie_access::CookieDetails>> {
        use cookies::{ContextType, CookieOptions, PartitionCollection};
        let page_site = url::Url::parse(page_url).ok().and_then(|url| net_policy::site::SchemefulSite::of_url(&url));
        let mut unique = std::collections::BTreeMap::new();
        for url in urls {
            let Ok(parsed) = url::Url::parse(url) else { continue; };
            let destination = net_policy::site::SchemefulSite::of_url(&parsed);
            let partition = page_site.as_ref().map(|top| profile_cookies::PartitionKey {
                top_level_site: format!("{}://{}", top.scheme(), top.host()), has_cross_site_ancestor: destination.as_ref() != Some(top),
            });
            let cookies = match &self.transport {
                Transport::Process(process) if process.uses_cookie_owner() => process.cookie_list(url, partition.clone()).await?,
                _ => {
                    let options = CookieOptions { exclude_httponly: false, return_excluded_cookies: false, update_access_time: false, context: ContextType::SameSiteStrict };
                    let collection = partition.map_or(PartitionCollection::Empty, |key| PartitionCollection::One(Some(key)));
                    self.cookies.borrow_mut().cookie_list(&parsed, &options, collection).0.into_iter().map(|(cookie, _)| cookie).collect()
                }
            };
            for cookie in cookies {
                let key = (cookie.name.clone(), cookie.domain.clone(), cookie.path.clone(), cookie.secure, cookie.partition_key.clone());
                unique.insert(key, cookie);
            }
        }
        Ok(unique.into_values().map(crate::debugger_cookies::details).collect())
    }

    async fn cookie_command(&self, command: &CookieCommand) -> Result<CookieReply, CookieError> {
        match command {
            CookieCommand::Get { urls, page_url } => self.debugger_cookies(page_url, urls).await
                .map(CookieReply::Cookies).map_err(|_| CookieError::StoreUnavailable),
            CookieCommand::Manage { method, browser, message } => {
                let operation = crate::debugger_cookies::Operation::decode(*method, *browser, message)?;
                let reply = match &self.transport {
                    Transport::Process(process) if process.uses_cookie_owner() => process.manage_cookies(operation).await,
                    _ => operation.execute_local(&mut self.cookies.borrow_mut()),
                };
                reply.map_err(|_| CookieError::StoreUnavailable)?.into_protocol()
            }
        }
    }

    fn network_owns_cookies(&self) -> bool {
        matches!(&self.transport, Transport::Process(process) if process.uses_cookie_owner())
    }

    fn local_navigation_cookie_header(&self, url: &str) -> Vec<u8> {
        if self.network_owns_cookies() { Vec::new() }
        else { self.cookies.borrow_mut().navigation_header(url).into_bytes() }
    }

    async fn resume_download(&self, guid: &str) -> Result<(), crate::DownloadResumeError> {
        let prepared = self.downloads.prepare_resume(guid).await?;
        let crate::download::PreparedResume::Fetch { url, request, download } = prepared else { return Ok(()); };
        let url = url::Url::parse(&url).ok().and_then(|parsed| self.transport_security.upgrade(&parsed)).map_or(url, String::from);
        self.send_download_resume(&url, request, &download).await?;
        if let Some(request) = download.retry_short_resume() {
            self.send_download_resume(&url, request, &download).await?;
        }
        if download.resume_completed() { Ok(()) } else { Err(crate::DownloadResumeError::Incomplete) }
    }

    async fn send_download_resume(&self, url: &str, mut request: crate::download::DownloadRequest,
        download: &Rc<crate::download::DownloadStream>) -> Result<(), crate::DownloadResumeError> {
        use crate::DownloadResumeError::Network;
        let mut url = url.to_owned();
        let log = NetLog::disabled();
        for attempt in 0..MAX_DOCUMENT_REQUESTS {
            let headers = crate::DocumentHeaders { cache: None, cache_load: http1::request::CacheLoad::Normal,
                download: Some(request), cookie_line: self.local_navigation_cookie_header(&url),
                referrer: None, authorization: None, extra_headers: Vec::new() };
            let mut cdp = Cdp::disabled();
            cdp.receive_downloads(Rc::clone(download));
            let response = smol::future::or(async { download.wait_canceled().await; Err(FetchError::Cancelled) },
                self.request(&url, headers, &log, &cdp)).await.map_err(Network)?;
            self.save_cookies(&url, response.headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case(b"set-cookie"))
                .map(|(_, value)| value.as_slice()));
            let Some(location) = download.take_resume_redirect() else { return Ok(()); };
            if attempt + 1 == MAX_DOCUMENT_REQUESTS { return Err(Network(FetchError::Redirect(RedirectFailure::TooMany))); }
            let next = http1::redirect::resolve(&url, &location).map_err(|_| Network(FetchError::Redirect(RedirectFailure::Invalid)))?;
            if !crate::canonical_http_target(&next) && !crate::https::canonical_https_target(&next)
                || !crate::download_resume::same_origin(&url, &next) {
                return Err(Network(FetchError::Redirect(RedirectFailure::Unsafe)));
            }
            download.follow_resume_redirect(&next)?;
            url = next;
            request = crate::download::DownloadRequest::full();
        }
        unreachable!("the final resume request returns a response or redirect-limit failure")
    }

    async fn request(&self, url: &str, headers: crate::DocumentHeaders, log: &NetLog, cdp: &Cdp) -> Result<NetworkResponse, FetchError> {
        let decision = self.filters.as_ref().and_then(|filters| filters.document(url));
        let url = match decision.as_ref() {
            Some(decision) if decision.blocked && !decision.exception => {
                cdp.navigation_request_will_be_sent("GET", url, &[], None);
                cdp.loading_failed(&crate::cdp::error_text(crate::cdp::ERR_BLOCKED_BY_CLIENT), false);
                return Err(FetchError::BlockedByClient);
            }
            Some(decision) if !decision.exception => decision.rewritten_url.as_deref()
                .filter(|rewritten| http1::request_url::RequestUrl::parse(rewritten).is_ok()).unwrap_or(url),
            _ => url,
        };
        let auth_url = url::Url::parse(url).ok().filter(|url| matches!(url.scheme(), "http" | "https"));
        let fetched = auth_url.map(|parsed| cdp.bind_credentials(url, parsed, &self.credentials));
        let url = fetched.as_deref().unwrap_or(url);
        let referrer = headers.referrer.clone();
        let extra_headers = headers.extra_headers.clone();
        let cache_load = headers.cache_load;
        let mut result = self.transport_request(url, headers, log, cdp).await;
        while let Some(authorization) = cdp.take_auth_retry() {
            let challenge = result?;
            self.save_cookies(url, challenge.headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case(b"set-cookie"))
                .map(|(_, value)| value.as_slice()));
            let retry = crate::DocumentHeaders { download: None, cache: None, cache_load, referrer: referrer.clone(),
                authorization: Some(authorization), cookie_line: self.local_navigation_cookie_header(url), extra_headers: extra_headers.clone() };
            result = self.transport_request(url, retry, log, cdp).await;
        }
        if cdp.authentication_refused() {
            result?;
            return Err(FetchError::InvalidAuthCredentials);
        }
        result
    }

    async fn transport_request(&self, url: &str, headers: crate::DocumentHeaders, log: &NetLog, cdp: &Cdp) -> Result<NetworkResponse, FetchError> {
        let Transport::Local(local) = &self.transport else {
            return self.process_request(url, headers, cdp).await;
        };
        let counter = Arc::clone(&local.counter);
        if url.starts_with("http://") {
            http_navigate(local.relay, counter, url, headers, None, log, cdp, crate::content_decoding::BodyMode::Document).await
        } else {
            let head = |_, fields: &[(&[u8], &[u8])], _: &str, _: &str| {
                self.transport_security.authenticated_head(url, fields);
                crate::resource_fetch::HeadAction::Read.into()
            };
            crate::https::https_navigation(local.relay, counter, url, &local.tls, &local.sessions, headers, log, cdp, &head).await.outcome
        }
    }

    async fn process_request(&self, url: &str, mut headers: crate::DocumentHeaders, cdp: &Cdp) -> Result<NetworkResponse, FetchError> {
        let Transport::Process(process) = &self.transport else { unreachable!("process requests use the process transport"); };
        if !crate::canonical_http_target(url) && !crate::https::canonical_https_target(url) { return Err(FetchError::InvalidTarget); }
        if process.uses_cookie_owner() {
            headers.cookie_line = process.navigation_cookie_header(url).await.map_err(|error| FetchError::NetworkRole(error.into()))?.into_bytes();
        }
        let (agent, language) = crate::network_role::NetworkContextHeaders::values(process.headers.as_ref());
        let mut expected = crate::navigation_info_with_defaults(url, agent.as_bytes(), language.as_bytes());
        headers.apply(&mut expected);
        let mut request = http1::client::PreparedRequest::new(&expected).map_err(|_| FetchError::InvalidTarget)?;
        let mut guard = crate::https::CdpRequestGuard::new(cdp);
        let authorized = match cdp.document_request(url, &mut expected, &mut request).await? {
            crate::cdp::DocumentAction::Send { authorized } => authorized,
            crate::cdp::DocumentAction::Fulfill(response) => {
                if process.uses_cookie_owner() {
                    let values = response.headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case(b"set-cookie"))
                        .filter_map(|(_, value)| String::from_utf8(value.clone()).ok()).collect();
                    process.manage_cookies(crate::debugger_cookies::Operation::Receive { url: url.to_owned(), values }).await
                        .map_err(|error| FetchError::NetworkRole(RequestError::Control(error)))?;
                }
                let response = cdp.fulfill_document(response).await;
                guard.disarm();
                return response;
            }
        };
        let intercept_head = cdp.needs_authentication_head();
        let transfer = if headers.download.is_some() {
            DocumentTransfer::DownloadRecovery
        } else if intercept_head {
            DocumentTransfer::AuthenticatingNavigation
        } else {
            DocumentTransfer::Navigation
        };
        let cache = headers.cache.as_ref().filter(|_| !authorized && !intercept_head);
        for attempt in 0..3 {
            let mut attempt_info = expected.clone();
            if attempt != 0 {
                attempt_info.cookie_line = process.navigation_cookie_header(url).await.map_err(|error| FetchError::NetworkRole(error.into()))?.into_bytes();
                // A prior cache selection used a different cookie. Do not send that
                // representation's validators, including on a Vary mismatch.
                attempt_info.cache_load = http1::request::CacheLoad::BypassCache;
            }
            let mut request = http1::client::PreparedRequest::new(&attempt_info).map_err(|_| FetchError::InvalidTarget)?;
            let pending = match crate::document_cache::lookup(cache, url, &mut attempt_info, &mut request, cdp).await {
                crate::document_cache::Lookup::Hit(response) => {
                    cdp.finish_download().await;
                    return Ok(response);
                }
                crate::document_cache::Lookup::Reading(reader) => return reader.receive(cdp).await,
                crate::document_cache::Lookup::Fetch(pending) => pending,
                crate::document_cache::Lookup::Repair(repair) => {
                    let result = repair.deliver(&attempt_info, cdp, |request, read| async move {
                        let mut fields = RequestFields::from_info(request, process.headers.as_ref());
                        if process.uses_cookie_owner() { fields.expect_current_cookie_line(); }
                        let parameters = RequestParameters::Document { fields,
                            transfer: DocumentTransfer::CacheRepair { tail_limit: read.tail_limit() }, capture_cache_body: false };
                        let identity = RefCell::new(None);
                        let reply = process.request(url, parameters, |response| {
                            let head = response.head;
                            if head.verified_chain.is_some() {
                                let fields: Vec<_> = head.headers.iter().map(|(name, value)| (name.as_slice(), value.as_slice())).collect();
                                self.transport_security.authenticated_head(url, &fields);
                            }
                            identity.replace(Some(crate::cdp::ResponseIdentity { protocol: head.protocol, status_text: head.status_text,
                                chain: head.verified_chain, ct: response.certificate_transparency.map(|ct| ct.0),
                                tls: head.tls.map(|tls| (tls.version, tls.suite)) }));
                            Ok(read.action(head.status))
                        }).await.map_err(FetchError::NetworkRole)?;
                        let identity = identity.into_inner().ok_or(FetchError::InvalidTarget)?;
                        Ok(crate::document_cache::RangeReply { response: reply.response, identity, transferred: reply.encoded_length })
                    }).await;
                    let result = match result {
                        Err(FetchError::NetworkRole(RequestError::Network(crate::network_role::ERR_COOKIE_SNAPSHOT_CHANGED))) => {
                            cdp.cache_flight().unavailable();
                            cdp.take_validated();
                            continue;
                        }
                        other => other?,
                    };
                    if let Some(response) = result { return Ok(response); }
                    None
                }
            };
            let capture_cache_body = pending.as_ref().is_some_and(crate::document_cache::Pending::writes_disk);
            let mut fields = RequestFields::from_info(attempt_info, process.headers.as_ref());
            if process.uses_cookie_owner() { fields.expect_current_cookie_line(); }
            let parameters = RequestParameters::Document { fields, transfer, capture_cache_body };
            #[cfg(test)]
            let cookie_gate = self.cookie_dispatch_gate.borrow_mut().take();
            #[cfg(test)]
            if let Some((started, resume)) = cookie_gate {
                started.send(request.header(b"if-none-match").is_some()).await.map_err(|_| FetchError::Cancelled)?;
                resume.recv().await.map_err(|_| FetchError::Cancelled)?;
            }
            let reply = process.request_with_body(url, parameters, cdp.document_capture(), |response| async move {
                let head = response.head;
                let fields: Vec<_> = head.headers.iter().map(|(name, value)| (name.as_slice(), value.as_slice())).collect();
                if head.verified_chain.is_some() { self.transport_security.authenticated_head(url, &fields); }
                cdp.set_verified_chain(head.verified_chain.as_deref());
                cdp.set_certificate_transparency(response.certificate_transparency.map(|ct| ct.0));
                cdp.set_empty_body(response.empty_body);
                if let Some(tls) = head.tls { cdp.set_tls_parameters(Some(tls.version), Some(tls.suite)); }
                let action = cdp.authenticate_response(response.auth_preferences.unwrap_or_default(), head.status, &fields).await;
                if matches!(action, HeadAction::Finish) { return Ok(action); }
                cdp.response_received_head(head.status, &head.mime_type, &head.protocol, false, &head.status_text, &fields);
                cdp.yield_to_navigation().await;
                Ok(if cdp.authentication_refused() || cdp.finish_at_download_recovery_head() { HeadAction::Finish }
                    else { cdp.download_head_action(head.status, &head.mime_type, &fields) })
            }, |chunk| async move { cdp.receive_download_chunk(&chunk).await }).await;
            match reply {
                Ok(reply) if cdp.has_auth_retry() || cdp.authentication_refused() => {
                    guard.disarm();
                    return Ok(reply.response);
                }
                Ok(reply) => {
                    cdp.finish_download().await;
                    let fields: Vec<_> = reply.response.headers.iter().map(|(name, value)| (name.as_slice(), value.as_slice())).collect();
                    cdp.body_finished(reply.encoded_length, &fields, &reply.response.body);
                    return Ok(match pending { Some(write) => write.finish(reply.response, reply.encoded_body, cdp), None => reply.response });
                }
                Err(failure) if matches!(failure.error, RequestError::Network(crate::network_role::ERR_COOKIE_SNAPSHOT_CHANGED)) => {
                    if pending.is_some() { cdp.cache_flight().unavailable(); }
                    cdp.take_validated();
                    continue;
                }
                Err(failure) => {
                    if let (Some(write), Some(body)) = (pending, cdp.take_refused_prefix().or(failure.truncated_body)) {
                        write.store_truncated(body);
                    }
                    let error = FetchError::NetworkRole(failure.error);
                    let code = error.net_error().unwrap_or(crate::cdp::ERR_FAILED);
                    cdp.loading_failed(&crate::cdp::error_text(code), code == crate::cdp::ERR_ABORTED);
                    return Err(error);
                }
            }
        }
        let error = FetchError::NetworkRole(RequestError::Network(crate::cdp::ERR_FAILED));
        cdp.loading_failed(&crate::cdp::error_text(crate::cdp::ERR_FAILED), false);
        Err(error)
    }

    fn receive_cookies(&self, url: &str, head: &crate::cdp::ResponseHead) {
        self.save_cookies(url, head.set_cookies.iter().map(Vec::as_slice));
    }

    fn save_cookies<'a>(&self, url: &str, values: impl Iterator<Item = &'a [u8]>) {
        if self.network_owns_cookies() { return; }
        let mut jar = self.cookies.borrow_mut();
        for value in values {
            if let Ok(line) = std::str::from_utf8(value) { jar.set_from_navigation(url, line); }
        }
    }
}

async fn serve_cookie_queries(requests: devtools_endpoint::cookie_access::CookieQueries, network: Rc<PageNetwork>) {
    while let Some(query) = requests.recv().await {
        let result = smol::future::or(network.cookie_command(query.command()), async {
            query.wait_closed().await;
            Err(CookieError::StoreUnavailable)
        }).await;
        query.complete(result);
    }
}

const MAX_ACTIVE_NAVIGATIONS: usize = 32;
const MAX_ACTIVE_RESOURCES: usize = 32;
const MAX_RESOURCE_REDIRECTS: usize = 20;
pub(crate) const MAX_DOCUMENT_REQUESTS: usize = 20;
const MAX_DOWNLOAD_RETRIES: usize = 5;
const HTTPS_UPGRADE_TIMEOUT: Duration = Duration::from_secs(3);

struct UpgradeAttempt {
    original: url::Url,
    expires_at: Instant,
}

/// The stop command that interrupted a navigation, for the navigation to answer at its current stage.
type StopSlot = Rc<RefCell<Option<StopLoadingCommand>>>;

struct ActiveNavigation {
    delivery: Rc<Cell<crate::download::Delivery>>,
    stop: StopSlot,
    trigger: DeadlineTrigger,
    task: smol::Task<()>,
}

enum Next {
    Completed,
    TargetClosed,
    Command(Option<PageCommand>),
    Resume(ResumeJob),
}

struct CompletedNavigation {
    completion: NavigationCompletion,
    target_closed: TargetLifetime,
}

/// Storage and immutable request-policy inputs for a profile opened exclusively in this browser.
#[derive(Debug)]
pub struct NavigationProfile {
    /// Chromium's user data directory, which contains `Default`.
    /// Relative paths resolve against the caller's working directory at startup.
    pub directory: PathBuf,
    /// Chromium's `--disk-cache-dir` override. Without it, cache data lives in the profile.
    pub disk_cache_root: Option<PathBuf>,
    /// Verified, extracted offline filter bundle for the request policy.
    pub adblock_seed: Option<PathBuf>,
    /// The verified static HSTS snapshot, if the caller supplied one for this assembly.
    pub hsts_preloads: Option<HstsPreloads>,
}

/// The received result of a page's most recent completed navigation.
pub struct NavigationCompletion {
    /// The top-level frame targeted by the command.
    pub frame_id: String,
    /// The identifier allocated for this navigation.
    pub loader_id: String,
    /// The final URL after redirects and navigation upgrades.
    pub final_url: String,
    /// The verified response or the typed request failure.
    pub outcome: Result<NetworkResponse, FetchError>,
}

impl std::fmt::Debug for NavigationCompletion {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("NavigationCompletion").field("frame_id", &self.frame_id)
            .field("loader_id", &self.loader_id).field("outcome", &self.outcome).finish_non_exhaustive()
    }
}

/// A resource request from the currently committed top-level document of a page.
pub struct DocumentResourceRequest {
    pub frame_id: String,
    pub loader_id: String,
    pub url: String,
    pub method: http::Method,
    pub headers: http::HeaderMap,
    pub body: Vec<u8>,
    pub credentials: net_policy::cors::CredentialsMode,
    pub mode: ResourceMode,
    pub redirect: ResourceRedirectMode,
}

/// A resource request with a lengthless, non-replayable body.
pub struct DocumentStreamedResourceRequest {
    pub frame_id: String,
    pub loader_id: String,
    pub url: String,
    pub method: http::Method,
    pub headers: http::HeaderMap,
    pub credentials: net_policy::cors::CredentialsMode,
    pub mode: ResourceMode,
    pub redirect: ResourceRedirectMode,
}

impl std::fmt::Debug for DocumentStreamedResourceRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DocumentStreamedResourceRequest").field("frame_id", &self.frame_id).field("loader_id", &self.loader_id)
            .field("method", &self.method).field("header_count", &self.headers.len()).finish_non_exhaustive()
    }
}

impl std::fmt::Debug for DocumentResourceRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DocumentResourceRequest").field("frame_id", &self.frame_id).field("loader_id", &self.loader_id)
            .field("method", &self.method).field("header_count", &self.headers.len()).field("body_len", &self.body.len())
            .finish_non_exhaustive()
    }
}

/// Admission, lifetime and network errors for a document resource.
#[derive(Debug)]
pub enum DocumentResourceError {
    DocumentClosed,
    QueueFull,
    ServiceClosed,
    Fetch(CorsResourceError),
}

impl std::fmt::Display for DocumentResourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DocumentClosed => f.write_str("the specified document is no longer committed"),
            Self::QueueFull => f.write_str("the document resource queue is full"),
            Self::ServiceClosed => f.write_str("the document resource service closed"),
            Self::Fetch(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for DocumentResourceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Fetch(error) => Some(error),
            Self::DocumentClosed | Self::QueueFull | Self::ServiceClosed => None,
        }
    }
}

struct ResourceJob {
    document: CommittedDocument,
    task: ResourceTask,
}

struct ResourceRequest {
    url: String,
    method: http::Method,
    headers: http::HeaderMap,
    body: Vec<u8>,
    upload: Option<Box<dyn futures_io::AsyncRead + Send + Unpin>>,
    credentials: net_policy::cors::CredentialsMode,
    mode: ResourceMode,
    redirect: ResourceRedirectMode,
}

impl From<DocumentResourceRequest> for ResourceRequest {
    fn from(request: DocumentResourceRequest) -> Self {
        let DocumentResourceRequest { url, method, headers, body, credentials, mode, redirect, .. } = request;
        Self { url, method, headers, body, upload: None, credentials, mode, redirect }
    }
}

enum ResourceTask {
    Fetch {
        request: ResourceRequest,
        deadline: Deadline,
        reply: Sender<Result<ResourceResponse, DocumentResourceError>>,
    },
    EventSource {
        url: url::Url,
        credentials: EventSourceCredentials,
        events: Sender<EventSourceEvent>,
    },
}

struct ResumeJob {
    guid: String,
    reply: Sender<Result<(), crate::DownloadResumeError>>,
}

const PROFILE_STARTUP_TIMEOUT: Duration = Duration::from_secs(15);

/// The profile cookie store did not open within the startup deadline.
#[derive(Debug)]
pub struct CookieProfileOpenTimeout;

impl std::fmt::Display for CookieProfileOpenTimeout {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("opening the profile cookie store timed out")
    }
}

impl std::error::Error for CookieProfileOpenTimeout {}

fn cookie_profile_result<T>(result: io::Result<T>, deadline: std::time::Instant) -> io::Result<T> {
    if std::time::Instant::now() >= deadline {
        Err(io::Error::new(io::ErrorKind::TimedOut, CookieProfileOpenTimeout))
    } else { result }
}

#[test]
fn cookie_profile_open_timeout_has_a_typed_source() {
    let error = cookie_profile_result(Ok(()), std::time::Instant::now()).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert!(error.get_ref().is_some_and(|source| source.is::<CookieProfileOpenTimeout>()));
}

/// The pages a browser shows when it starts.
#[derive(Debug, Default)]
pub enum InitialPages {
    #[default]
    Blank,
    /// One page loading this URL.
    At(url::Url),
    /// The tabs of the profile's last clean session, or one blank page if it has none.
    Restored,
}

/// A DevTools endpoint that loads HTTP and verified HTTPS documents through SOCKS.
pub struct NavigationService {
    endpoint: Endpoint,
    session_lease: Option<profile_sessions::SessionLease>,
    completed: Arc<Mutex<HashMap<String, CompletedNavigation>>>,
    resources: Sender<ResourceJob>,
    resumes: Sender<ResumeJob>,
    network_diagnostics: Option<Arc<OnceLock<diagnostics::Collector>>>,
    worker: Option<JoinHandle<io::Result<()>>>,
}

impl std::fmt::Debug for NavigationService {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("NavigationService").field("address", &self.endpoint.local_addr()).finish_non_exhaustive()
    }
}

impl NavigationService {
    /// Starts the endpoint and its bounded navigation consumer.
    /// The TLS factory runs on the consumer thread, where the verifier is owned.
    ///
    /// # Errors
    /// Returns an I/O error if the endpoint or its consumer thread cannot start.
    pub fn start(address: SocketAddr, relay: SocketAddr, counter: Arc<ConnectionCounter>, tls: impl FnOnce() -> BrowserTls + Send + 'static) -> io::Result<Self> {
        Self::start_for_profile(address, TransportConfig::local(relay, counter, tls), None, devtools_endpoint::endpoint::DOWNLOAD_DIRECTORY.into())
    }

    /// Starts the in-memory document witness with egress owned by the network role.
    ///
    /// # Errors
    /// Returns an error if the CDP listener or its document service cannot start.
    pub fn start_with_network_role(address: SocketAddr, role: NetworkRole) -> io::Result<Self> {
        Self::start_with_network_role_and_download_directory(address, role, devtools_endpoint::endpoint::DOWNLOAD_DIRECTORY.into())
    }

    /// Starts the process-backed service with an in-memory profile and the specified download share.
    ///
    /// # Errors
    /// Returns an error if the CDP listener or its document service cannot start.
    pub fn start_with_network_role_and_download_directory(address: SocketAddr, role: NetworkRole, downloads: PathBuf) -> io::Result<Self> {
        Self::start_for_profile(address, TransportConfig::Process(role), None, downloads)
    }

    /// Starts the process-backed document service with exclusive Chromium profile stores.
    ///
    /// # Errors
    /// Returns an error if the listener, profile stores, or document service cannot start.
    pub fn start_with_profile_and_network_role(address: SocketAddr, profile: NavigationProfile, role: NetworkRole) -> io::Result<Self> {
        Self::start_process_with_profile(address, role, profile, devtools_endpoint::endpoint::DOWNLOAD_DIRECTORY.into())
    }

    /// Starts the process-backed browser on a persistent profile with the given first pages.
    /// Restoring requires that no other browser use the profile concurrently.
    ///
    /// # Errors
    /// Returns an error if the listener, profile stores, session records or document service cannot start.
    pub fn start_browser(address: SocketAddr, profile: NavigationProfile, role: NetworkRole, pages: InitialPages) -> io::Result<Self> {
        Self::start_for_profile_with_pages(address, TransportConfig::Process(role), Some(profile), devtools_endpoint::endpoint::DOWNLOAD_DIRECTORY.into(), pages)
    }

    /// Starts the process-backed browser with a persistent profile and a specified download share.
    ///
    /// # Errors
    /// Returns an error if the listener, profile stores, or document service cannot start.
    pub fn start_process_with_profile(address: SocketAddr, role: NetworkRole, profile: NavigationProfile, downloads: PathBuf) -> io::Result<Self> {
        Self::start_for_profile(address, TransportConfig::Process(role), Some(profile), downloads)
    }

    /// Starts with the Cookies, History, TransportSecurity and HTTP cache stores in the profile's Default directory.
    ///
    /// # Errors
    /// Returns an I/O error if the endpoint, profile databases or document worker cannot start.
    pub fn start_with_profile(address: SocketAddr, relay: SocketAddr, counter: Arc<ConnectionCounter>, tls: impl FnOnce() -> BrowserTls + Send + 'static, profile: PathBuf) -> io::Result<Self> {
        Self::start_with_profile_storage(address, relay, counter, tls, NavigationProfile { directory: profile, disk_cache_root: None, adblock_seed: None, hsts_preloads: None })
    }

    /// Starts with Chromium profile storage and the appliance download share.
    ///
    /// # Errors
    /// Returns an I/O error if the endpoint, profile databases or document worker cannot start.
    pub fn start_with_profile_storage(address: SocketAddr, relay: SocketAddr, counter: Arc<ConnectionCounter>, tls: impl FnOnce() -> BrowserTls + Send + 'static, profile: NavigationProfile) -> io::Result<Self> {
        Self::start_for_profile(address, TransportConfig::local(relay, counter, tls), Some(profile), devtools_endpoint::endpoint::DOWNLOAD_DIRECTORY.into())
    }

    /// Starts with an in-memory profile and a host directory mounted as the appliance download share.
    pub fn start_with_download_directory(address: SocketAddr, relay: SocketAddr, counter: Arc<ConnectionCounter>, tls: impl FnOnce() -> BrowserTls + Send + 'static, downloads: PathBuf) -> io::Result<Self> {
        Self::start_for_profile(address, TransportConfig::local(relay, counter, tls), None, downloads)
    }

    /// Starts with the specified profile and the host directory mounted as the appliance download share.
    ///
    /// # Errors
    /// Returns an I/O error if the endpoint, profile databases or document worker cannot start.
    pub fn start_with_profile_and_download_directory(address: SocketAddr, relay: SocketAddr, counter: Arc<ConnectionCounter>, tls: impl FnOnce() -> BrowserTls + Send + 'static, profile: PathBuf, downloads: PathBuf) -> io::Result<Self> {
        Self::start_for_profile(address, TransportConfig::local(relay, counter, tls), Some(NavigationProfile { directory: profile, disk_cache_root: None, adblock_seed: None, hsts_preloads: None }), downloads)
    }

    /// Starts a profile-backed browser and restores tabs from its last clean session.
    /// Other browsers must not use the profile concurrently.
    ///
    /// # Errors
    /// Rejects unreadable or unsupported session records and startup failures.
    pub fn restore_with_profile_storage(address: SocketAddr, relay: SocketAddr, counter: Arc<ConnectionCounter>, tls: impl FnOnce() -> BrowserTls + Send + 'static, profile: NavigationProfile) -> io::Result<Self> {
        Self::start_for_profile_with_pages(address, TransportConfig::local(relay, counter, tls), Some(profile), devtools_endpoint::endpoint::DOWNLOAD_DIRECTORY.into(), InitialPages::Restored)
    }

    /// Starts the process-backed browser and restores tabs from its last clean session.
    /// Other browsers must not use the profile concurrently.
    ///
    /// # Errors
    /// Rejects unreadable or unsupported session records and startup failures.
    pub fn restore_with_profile_and_network_role(address: SocketAddr, profile: NavigationProfile, role: NetworkRole) -> io::Result<Self> {
        Self::start_browser(address, profile, role, InitialPages::Restored)
    }

    fn start_for_profile(address: SocketAddr, transport: TransportConfig, profile: Option<NavigationProfile>, downloads: PathBuf) -> io::Result<Self> {
        Self::start_for_profile_with_pages(address, transport, profile, downloads, InitialPages::Blank)
    }

    fn start_for_profile_with_pages(address: SocketAddr, transport: TransportConfig, profile: Option<NavigationProfile>, downloads: PathBuf, pages: InitialPages) -> io::Result<Self> {
        Self::start_for_profile_until(address, transport, profile, downloads, pages, std::time::Instant::now() + PROFILE_STARTUP_TIMEOUT)
    }

    #[cfg(test)]
    pub(crate) fn start_for_profile_test(address: SocketAddr, role: Option<NetworkRole>, profile: NavigationProfile,
        timeout: Duration) -> io::Result<Self> {
        let transport = match role {
            Some(role) => TransportConfig::Process(role),
            None => TransportConfig::local("127.0.0.1:9".parse().unwrap(), Arc::new(ConnectionCounter::default()),
                || panic!("profile timeout must precede TLS initialization")),
        };
        Self::start_for_profile_until(address, transport, Some(profile), devtools_endpoint::endpoint::DOWNLOAD_DIRECTORY.into(),
            InitialPages::Blank, std::time::Instant::now() + timeout)
    }

    fn start_for_profile_until(address: SocketAddr, transport: TransportConfig, mut profile: Option<NavigationProfile>, downloads: PathBuf,
        pages: InitialPages, deadline: std::time::Instant) -> io::Result<Self> {
        if let Some(profile) = &mut profile && profile.directory.is_relative() {
            profile.directory = std::env::current_dir()?.join(&profile.directory);
        }
        let session_lease = if matches!(pages, InitialPages::Restored) {
            let profile = profile.as_ref().ok_or_else(|| io::Error::other("session restore requires a profile"))?;
            Some(profile_sessions::SessionLease::open(&profile.directory)?)
        } else { None };
        let has_restored = session_lease.as_ref().is_some_and(|lease| !lease.tabs().is_empty());
        let start_url = match &pages {
            InitialPages::At(url) => Some(url.as_str()),
            InitialPages::Blank | InitialPages::Restored => None,
        };
        let mut registry = match start_url {
            Some(url) => launch::random_registry_on(url),
            None if has_restored => launch::random_restore_registry(),
            None => launch::random_registry(),
        };
        if let Some(lease) = &session_lease { registry.reserve_window_ids_through(lease.max_id()); }
        if let Some(lease) = &session_lease {
            let mut selected_targets = std::collections::BTreeMap::new();
            let mut window_tabs = std::collections::BTreeMap::<i32, Vec<String>>::new();
            for (tab, history) in lease.tabs().iter().zip(lease.histories()) {
                let window = tab.window_id;
                let target = registry.restore_history(history.clone(), tab.namespace.clone(), window, lease.window_bounds().get(&window).copied());
                window_tabs.entry(window).or_default().push(target.id.clone());
            }
            for (&window, &index) in lease.selected_windows() {
                if let Some(id) = window_tabs.get(&window).and_then(|tabs| tabs.get(index)) {
                    registry.activate(id);
                    selected_targets.insert(window, id.clone());
                }
            }
            if let Some(active) = lease.active_window().and_then(|window| selected_targets.get(&window)) {
                registry.activate(active);
            }
        }
        let network_diagnostics = matches!(transport, TransportConfig::Process(_)).then(|| Arc::new(OnceLock::new()));
        let diagnostics = network_diagnostics.clone();
        let (endpoint, receiver) = Endpoint::start_browser(address, launch::embedded_config(), registry)?;
        let clears = endpoint.register_cache_owner()?;
        let storage_requests = endpoint.register_local_storage()?;
        let cookie_requests = endpoint.register_cookie_owner()?;
        let storage_profile = profile.as_ref().map(|profile| profile.directory.clone());
        let completed = Arc::new(Mutex::new(HashMap::new()));
        let results = Arc::clone(&completed);
        let publisher = endpoint.event_publisher();
        let (resources, resource_jobs) = smol::channel::bounded(MAX_ACTIVE_RESOURCES);
        let (resumes, resume_jobs) = smol::channel::bounded(MAX_ACTIVE_NAVIGATIONS);
        let (ready, initialized) = std::sync::mpsc::sync_channel(1);
        let worker = std::thread::Builder::new().name("page-navigation".into()).spawn(move || {
            let cookie_cleanup = BrowserStoreCleanup::default();
            let executor = Rc::new(smol::LocalExecutor::new());
            let mut cookie_settings = net_policy::CookieSettings::new();
            let preferences = profile.as_ref().map(|profile| profile_preferences::Preferences::load(&profile.directory));
            let (https_upgrades, allowance_writer) = match (&profile, &preferences) {
                (Some(profile), Some(Ok(preferences))) => {
                    cookie_settings.set_block_third_party_cookies(preferences.blocks_third_party_cookies());
                    let (policy, writer) = HttpAllowance::from_preferences(profile.directory.clone(), preferences);
                    (policy, Some(writer))
                }
                (_, Some(Err(error))) => {
                    eprintln!("loading profile preferences: {error}");
                    (HttpAllowance::default(), None)
                }
                _ => (HttpAllowance::default(), None),
            };
            let mut transport = transport;
            let (cookies, cookie_store, history, disk, filters, transport_security, hsts_writer) = match profile {
                Some(NavigationProfile { directory, disk_cache_root, adblock_seed, hsts_preloads }) => {
                    let default = directory.join("Default");
                    let (transport_security, writer) = match std::fs::create_dir_all(&default)
                        .and_then(|()| TransportSecurity::open(&default, hsts_preloads)) {
                        Ok(state) => state,
                        Err(error) => { let _ = ready.send(Err(error)); return Ok(()); }
                    };
                    let filters = match adblock_seed.as_ref().map(|seed| match preferences.expect("profile has preferences") {
                        Ok(preferences) => crate::adblock_seed::ProfileFilters::open(seed, &preferences),
                        Err(error) => Err(io::Error::other(error)),
                    }).transpose() {
                        Ok(filters) => filters.flatten(),
                        Err(error) => { let _ = ready.send(Err(error)); return Ok(()); }
                    };
                    let config = profile_cookies::StoreConfig::new(profile_cookies::SessionCookies::Discard, Some(profile_cookies::CookieCrypto::posix()));
                    let (jar, cookie_store) = if let TransportConfig::Process(role) = &transport {
                        if role.context_headers().is_none() {
                            let _ = ready.send(Err(io::Error::other("a profile requires a network process with a native network context")));
                            return Ok(());
                        }
                        let started = BrowserStore::start_with_deadline(default.join("Cookies"), config, &cookie_cleanup, Some(deadline))
                            .and_then(|mut starting| smol::block_on(starting.ready()));
                        match cookie_profile_result(started, deadline) {
                            Ok(store) => (cookies::CookieJar::in_memory(), Some(store)),
                            Err(error) => { let _ = ready.send(Err(error)); return Ok(()); }
                        }
                    } else {
                        let opened = cookies::CookieJar::open_until(&default, config, deadline)
                            .ok_or_else(|| io::Error::other("could not open the profile cookie database"));
                        let jar = match cookie_profile_result(opened, deadline) {
                            Ok(jar) => jar,
                            Err(error) => { let _ = ready.send(Err(error)); return Ok(()); }
                        };
                        (jar, None)
                    };
                    let opened = profile_history::HistoryStore::open_with_downloads_until(&default.join("History"), deadline)
                        .map_err(io::Error::other);
                    let opened = if std::time::Instant::now() >= deadline {
                        Err(io::Error::new(io::ErrorKind::TimedOut, "opening the profile history store timed out"))
                    } else { opened };
                    match opened {
                        Ok((history, guids)) => {
                            publisher.restore_downloads(guids);
                            let root = disk_cache_root.as_ref().unwrap_or(&directory);
                            let disk = match &mut transport {
                                TransportConfig::Local { .. } => crate::network_role::storage::cache::Disk::Local(
                                    http_cache::simple::SimpleCache::new(root.join(crate::document_cache::PROFILE_CACHE))),
                                TransportConfig::Process(role) => match role.disk_cache(root) {
                                    Ok(disk) => disk,
                                    Err(error) => { let _ = ready.send(Err(error)); return Ok(()); }
                                },
                            };
                            (jar, cookie_store, Some(Arc::new(Mutex::new(history))), Some(disk), filters,
                                transport_security, Some(writer))
                        }
                        Err(error) => {
                            let _ = ready.send(Err(error));
                            return Ok(());
                        }
                    }
                }
                None => (cookies::CookieJar::in_memory(), None, None, None, None, TransportSecurity::default(), None),
            };
            let cache = Rc::new(crate::document_cache::DocumentCache::new(disk));
            let cache_to_clear = Rc::clone(&cache);
            let _clear_worker = executor.spawn(clears.serve(move || cache_to_clear.clear()));
            let (storage_stop, storage_stopped) = smol::channel::bounded(1);
            let (download_checkpoints, checkpoint_worker) = storage_profile.clone().map(|profile| {
                let (checkpoints, pending) = crate::download_checkpoints::DownloadCheckpoints::new(profile);
                let owner = Rc::clone(&checkpoints);
                (checkpoints, executor.spawn(async move { owner.run(pending).await }))
            }).unzip();
            let storage_worker = executor.spawn(crate::local_storage::serve(storage_requests, storage_stopped, storage_profile));
            let downloads = match &mut transport {
                TransportConfig::Local { .. } => crate::download::files::Destination::Local(downloads),
                TransportConfig::Process(role) => match role.downloads(&downloads) {
                    Ok(destination) => destination,
                    Err(error) => { let _ = ready.send(Err(error)); return Ok(()); }
                }
            };
            let (transport, process_worker) = match transport {
                TransportConfig::Local { relay, counter, tls } => (Transport::Local(LocalTransport {
                    relay, counter, tls: tls(), sessions: crate::https::DocumentSessions::new(&executor) }), None),
                TransportConfig::Process(role) => {
                    let trace = diagnostics.expect("the process transport has a diagnostics handle");
                    let (process, worker) = match cookie_store {
                        Some(store) => ProcessDocuments::start_with_cookie_store(&executor, role, trace, store),
                        None => ProcessDocuments::start(&executor, role, trace),
                    };
                    (Transport::Process(process), Some(worker))
                }
            };
            let (transfer_lifetime, transfers_closed) = smol::channel::bounded(1);
            let downloads = crate::download::DownloadContext::new(downloads, publisher.clone(), history, download_checkpoints, transfer_lifetime);
            let network = Rc::new(PageNetwork { executor: Rc::downgrade(&executor), transport, publisher,
                #[cfg(feature = "blink-renderer")] renderers: RefCell::default(),
                downloads, cache, filters, cookies: RefCell::new(cookies), cookie_settings,
                preflights: BrowserPreflights::new(), transport_security, https_upgrades, credentials: Rc::default(),
                #[cfg(test)] cookie_dispatch_gate: RefCell::new(None) });
            let resource_worker = executor.spawn(serve_resources(resource_jobs.clone(), Rc::clone(&network)));
            let cookie_worker = executor.spawn(serve_cookie_queries(cookie_requests, Rc::clone(&network)));
            let writer = hsts_writer.map(|writer| {
                let network = Rc::clone(&network);
                executor.spawn(async move { writer.run(&network.transport_security).await })
            });
            let allowance_writer = allowance_writer.map(|writer| {
                let network = Rc::clone(&network);
                executor.spawn(async move { writer.run(&network.https_upgrades).await })
            });
            let _ = ready.send(Ok(()));
            let stopped = smol::block_on(executor.run(async {
                consume(receiver, &resume_jobs, Rc::clone(&network), results, &executor).await;
                crate::close_inbox(&resource_jobs);
                crate::close_inbox(&resume_jobs);
                storage_stop.close();
                resource_worker.cancel().await;
                cookie_worker.cancel().await;
                if let Some(worker) = checkpoint_worker { worker.cancel().await; }
                if let Transport::Process(process) = &network.transport { process.close(); }
                network.transport_security.close();
                network.https_upgrades.close();
                let hsts = match writer { Some(writer) => writer.await, None => Ok(()) };
                let allowance = match allowance_writer { Some(writer) => writer.await, None => Ok(()) };
                let process = match process_worker { Some(worker) => worker.await, None => Ok(()) };
                // The browser's own shutdown may reach a session that is still starting.
                let process = process.or_else(|error| {
                    if error.get_ref().is_some_and(|source| source.is::<StartupCancelled>()) { Ok(()) } else { Err(error) }
                });
                let storage = storage_worker.await;
                hsts.and(allowance).and(process).and(storage)
            }));
            drop(network);
            drop(executor);
            let _ = transfers_closed.recv_blocking();
            let joined = smol::block_on(cookie_cleanup.finish());
            stopped.and(joined)
        })?;
        if let Err(error) = initialized.recv().unwrap_or_else(|_| Err(io::Error::other("the navigation worker failed to initialize"))) {
            let _ = worker.join();
            return Err(error);
        }
        if (has_restored || start_url.is_some()) && let Err(error) = endpoint.navigate_initial_pages() {
            endpoint.request_shutdown();
            let _ = worker.join();
            return Err(error);
        }
        Ok(Self { endpoint, session_lease, completed, resources, resumes, network_diagnostics, worker: Some(worker) })
    }

    /// The browser target's WebSocket URL, as announced to a launching client.
    pub fn debugger_url(&self) -> String {
        self.endpoint.browser_url()
    }

    /// Collects future requests in a bounded local trace shared by the browser and network processes.
    /// Each call returns the same collector. An in-process service has no network child to trace.
    pub fn enable_network_diagnostics(&self) -> Option<diagnostics::Collector> {
        self.network_diagnostics.as_ref().map(|trace| trace.get_or_init(|| diagnostics::Collector::new(4096, 256)).clone())
    }

    /// Returns the endpoint serving HTTP discovery and WebSocket sessions.
    pub fn endpoint(&self) -> &Endpoint { &self.endpoint }

    /// Runs a resource hop using the committed document's origin and browser cookie jar.
    /// Closing or replacing the document cancels the hop, including a pending preflight.
    ///
    /// # Errors
    /// Rejects invalid or closed document identifiers and returns admission and network errors.
    pub async fn fetch_document_resource(&self, request: DocumentResourceRequest, deadline: Deadline) -> Result<ResourceResponse, DocumentResourceError> {
        let document = self.endpoint.committed_document(&request.frame_id, &request.loader_id).ok_or(DocumentResourceError::DocumentClosed)?;
        let (reply, outcome) = smol::channel::bounded(1);
        self.queue_resource(ResourceJob { document, task: ResourceTask::Fetch { request: request.into(), deadline, reply } })?;
        outcome.recv().await.map_err(|_| DocumentResourceError::ServiceClosed)?
    }

    /// Sends a lengthless resource body once through the committed document's network policy.
    /// HTTPS with HTTP/2 is required, and no-CORS mode is unsupported. Cross-origin requests use CORS preflight;
    /// redirects that would replay the body fail, while a 303 follows as GET.
    ///
    /// # Errors
    /// Rejects a stale document, an unsupported transport, or a failed resource request.
    pub async fn fetch_document_resource_streamed<R>(&self, request: DocumentStreamedResourceRequest, body: R, deadline: Deadline)
        -> Result<ResourceResponse, DocumentResourceError>
    where R: futures_io::AsyncRead + Send + Unpin + 'static {
        let document = self.endpoint.committed_document(&request.frame_id, &request.loader_id).ok_or(DocumentResourceError::DocumentClosed)?;
        let (reply, outcome) = smol::channel::bounded(1);
        let DocumentStreamedResourceRequest { url, method, headers, credentials, mode, redirect, .. } = request;
        let request = ResourceRequest { url, method, headers, body: Vec::new(), upload: Some(Box::new(body)), credentials, mode, redirect };
        self.queue_resource(ResourceJob { document, task: ResourceTask::Fetch { request, deadline, reply } })?;
        outcome.recv().await.map_err(|_| DocumentResourceError::ServiceClosed)?
    }

    /// Opens a GET event stream with the origin, lifetime and policy of the committed document.
    ///
    /// # Errors
    /// Rejects a stale document, an invalid HTTP(S) URL, or admission failure.
    pub fn open_event_source(&self, request: EventSourceRequest) -> Result<EventSourceStream, DocumentResourceError> {
        let document = self.endpoint.committed_document(&request.frame_id, &request.loader_id).ok_or(DocumentResourceError::DocumentClosed)?;
        let invalid = || DocumentResourceError::Fetch(CorsResourceError::InvalidRequest);
        let base = url::Url::parse(document.url()).map_err(|_| invalid())?;
        let url = base.join(&request.url).map_err(|_| invalid())?;
        if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() || url.password().is_some() {
            return Err(invalid());
        }
        let (send, events) = smol::channel::bounded(1);
        self.queue_resource(ResourceJob { document, task: ResourceTask::EventSource { url, credentials: request.credentials, events: send } })?;
        Ok(EventSourceStream { events })
    }

    fn queue_resource(&self, job: ResourceJob) -> Result<(), DocumentResourceError> {
        self.resources.try_send(job).map_err(|error| {
            if error.is_full() { DocumentResourceError::QueueFull } else { DocumentResourceError::ServiceClosed }
        })
    }

    /// Explicitly resumes a crash-interrupted download and waits for file publication.
    ///
    /// # Errors
    /// Returns an error for an unavailable or inactive profile, an invalid GUID or checkpoint,
    /// an already active download, a full queue, or failure to complete the transfer.
    pub async fn resume_download(&self, guid: &str) -> Result<(), crate::DownloadResumeError> {
        use crate::DownloadResumeError;
        if !crate::download_resume::valid_guid(guid) { return Err(DownloadResumeError::NotFound); }
        let (reply, outcome) = smol::channel::bounded(1);
        self.resumes.try_send(ResumeJob { guid: guid.to_owned(), reply }).map_err(|error| {
            if error.is_full() { DownloadResumeError::QueueFull } else { DownloadResumeError::ServiceClosed }
        })?;
        outcome.recv().await.map_err(|_| DownloadResumeError::ServiceClosed)?
    }

    /// Waits for browser shutdown and queued TransportSecurity writes, joins the document worker and releases the listener and sockets.
    pub fn wait_for_shutdown(mut self) -> io::Result<()> {
        self.worker.take().expect("the navigation service owns its worker").join()
            .map_err(|_| io::Error::other("navigation worker failed during shutdown"))??;
        if let Some(lease) = &self.session_lease {
            let session = self.endpoint.session_pages()?;
            let tabs: Vec<_> = session.pages.into_iter().map(|page| profile_sessions::SessionUpdate {
                tab: profile_sessions::RestoredTab { window_id: page.window_id, url: page.url, namespace: page.namespace },
                navigations: profile_sessions::SessionNavigations::Snapshot(page.history),
            }).collect();
            lease.save_updates_with_session_state(&tabs, &session.selected_by_window, session.active_window, &session.window_bounds)?;
        }
        Ok(())
    }

    /// Serves until a client closes the browser or `interrupt` completes, then shuts down the
    /// same way for both.
    ///
    /// # Errors
    /// Returns the interrupt's error, a worker shutdown error or a session persistence error.
    pub fn wait_for_shutdown_or(self, interrupt: impl Future<Output = io::Result<()>>) -> io::Result<()> {
        let interrupted = smol::block_on(smol::future::or(
            async { self.endpoint.wait_for_shutdown().await; Ok(()) },
            interrupt,
        ));
        self.endpoint.request_shutdown();
        self.wait_for_shutdown()?;
        interrupted
    }

    /// Requests browser shutdown and waits for the endpoint, document worker and profile writes to finish.
    ///
    /// # Errors
    /// Returns a worker shutdown or session persistence error.
    pub fn shutdown(self) -> io::Result<()> {
        self.endpoint.request_shutdown();
        self.wait_for_shutdown()
    }

    /// Takes the most recent completion for `frame_id`.
    /// A replacement navigation discards the previous completion for that frame.
    /// An explicit download override delivers attachments through the download manager.
    pub fn take_completion(&self, frame_id: &str) -> Option<NavigationCompletion> {
        let mut completed = self.completed.lock().expect("navigation completions are not poisoned");
        completed.remove(frame_id).filter(|result| !result.target_closed.is_closed()).map(|result| result.completion)
    }
}

impl Drop for NavigationService {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            self.endpoint.request_shutdown();
            match worker.join() {
                Ok(Ok(())) => (),
                Ok(Err(error)) => eprintln!("navigation worker failed: {error}"),
                Err(error) => eprintln!("navigation worker failed: {error:?}"),
            }
        }
    }
}

async fn serve_resources(jobs: Receiver<ResourceJob>, network: Rc<PageNetwork>) {
    let (wake, finished) = smol::channel::bounded(1);
    let mut active = Vec::<smol::Task<()>>::new();
    loop {
        while let Some(index) = active.iter().position(smol::Task::is_finished) {
            active.swap_remove(index).await;
        }
        if active.len() == MAX_ACTIVE_RESOURCES {
            let _ = finished.recv().await;
            continue;
        }
        let job = match smol::future::or(async { Some(jobs.recv().await) }, async { let _ = finished.recv().await; None }).await {
            Some(Ok(job)) => job,
            Some(Err(_)) => return,
            None => continue,
        };
        let Some(executor) = network.executor.upgrade() else { return; };
        let network = Rc::clone(&network);
        let wake = wake.clone();
        active.push(executor.spawn(async move {
            let ResourceJob { document, task } = job;
            match task {
                ResourceTask::Fetch { request, deadline, reply } => {
                    let gone = async { document.wait_closed().await; Err(DocumentResourceError::DocumentClosed) };
                    let abandoned = async { reply.closed().await; Err(DocumentResourceError::ServiceClosed) };
                    let timed = async { Err(DocumentResourceError::Fetch(crate::resource_fetch::cancelled(deadline).await)) };
                    let stop = smol::future::or(smol::future::or(gone, abandoned), timed);
                    let result = smol::future::or(stop, network.resource(&document, request, None)).await;
                    let _ = reply.try_send(result);
                }
                ResourceTask::EventSource { url, credentials, events } => {
                    let stop = smol::future::or(document.wait_closed(), events.closed());
                    smol::future::or(stop, network.event_source(&document, url, credentials, &events)).await;
                }
            }
            let _ = wake.try_send(());
        }));
    }
}

impl PageNetwork {
    async fn event_source(&self, document: &CommittedDocument, mut url: url::Url, credentials: EventSourceCredentials, events: &Sender<EventSourceEvent>) {
        use net_policy::cors::CredentialsMode;

        let credentials = match credentials {
            EventSourceCredentials::SameOrigin => CredentialsMode::SameOrigin,
            EventSourceCredentials::Include => CredentialsMode::Include,
        };
        let mut parser = event_source::EventSource::default();
        loop {
            let (head, heads) = smol::channel::bounded(1);
            let (chunks, body) = smol::channel::bounded(1);
            let (abort, aborted) = smol::channel::bounded(1);
            let mut headers = http::HeaderMap::new();
            headers.insert(http::header::ACCEPT, http::HeaderValue::from_static("text/event-stream"));
            let request = ResourceRequest { url: url.to_string(), method: http::Method::GET,
                headers, body: Vec::new(), upload: None, credentials, mode: ResourceMode::Cors, redirect: ResourceRedirectMode::Follow };
            let stream = ResponseStream { last_event_id: parser.last_event_id().to_owned(), chunks, head };
            let request = smol::future::or(async {
                if aborted.recv().await.is_ok() { return None; }
                std::future::pending().await
            }, async move { Some(self.resource(document, request, Some(&stream)).await) });
            let receive = crate::event_stream::consume(heads, body, &mut parser, events, abort);
            let (result, head) = smol::future::zip(request, receive).await;
            let close = match head {
                Some(ResponseHead::Refused(reason)) => Some(reason),
                head => {
                    if let Some(ResponseHead::Open { url: final_url, .. }) = head { url = final_url; }
                    match result {
                        Some(Ok(_) | Err(DocumentResourceError::Fetch(CorsResourceError::Network(
                            FetchError::Http1(_) | FetchError::Http2(_) | FetchError::NetworkRole(RequestError::Network(_)),
                        )))) | None => None,
                        Some(Err(DocumentResourceError::Fetch(error))) => Some(EventSourceClose::Fetch(error)),
                        Some(Err(_)) => return,
                    }
                }
            };
            if let Some(close) = close {
                let _ = events.send(EventSourceEvent::Closed(close)).await;
                return;
            }
            let retry_at = Instant::now().checked_add(Duration::from_millis(parser.retry_millis()));
            if events.send(EventSourceEvent::Reconnecting).await.is_err() { return; }
            if let Some(retry_at) = retry_at {
                smol::Timer::at(retry_at).await;
            } else {
                std::future::pending::<()>().await;
            }
        }
    }

    #[cfg(feature = "blink-renderer")]
    pub(crate) async fn renderer_resource(&self, frame: &str, loader: &str, url: String, mime: &str) -> Option<Vec<u8>> {
        let document = self.publisher.committed_document(frame, loader)?;
        let destination = url::Url::parse(&url).ok()?;
        if destination.origin() != url::Url::parse(document.url()).ok()?.origin()
            || !destination.username().is_empty() || destination.password().is_some() { return None; }
        let mut headers = http::HeaderMap::new();
        for (name, value) in self.publisher.renderer_resource_headers(frame) {
            let name = http::HeaderName::from_bytes(&name).ok()?;
            if matches!(name, http::header::USER_AGENT | http::header::ACCEPT_LANGUAGE) {
                headers.insert(name, http::HeaderValue::from_bytes(&value).ok()?);
            }
        }
        let request = ResourceRequest {
            url, method: http::Method::GET, headers, body: Vec::new(), upload: None,
            credentials: net_policy::cors::CredentialsMode::SameOrigin, mode: ResourceMode::SameOrigin,
            redirect: ResourceRedirectMode::Error,
        };
        let response = smol::future::or(async { document.wait_closed().await; None },
            async { self.resource(&document, request, None).await.ok() }).await?;
        let ResourceResponse::Readable(response) = response else { return None; };
        let (_, content_type) = response.headers.iter().find(|(name, _)| name.eq_ignore_ascii_case(b"content-type"))?;
        (response.status == 200 && response.body.len() <= 1 << 20 &&
            crate::mime_sniffing::media_type(content_type).eq_ignore_ascii_case(mime)).then_some(response.body)
    }

    async fn resource(
        &self, document: &CommittedDocument, mut request: ResourceRequest, stream: Option<&ResponseStream>,
    ) -> Result<ResourceResponse, DocumentResourceError> {
        use net_policy::site::SiteForCookies;
        use cookies::{ResourceCookieContext, ResourceSameSite};

        let transport = match &self.transport {
            Transport::Local(local) => ResourceTransport::Local { relay: local.relay, counter: Arc::clone(&local.counter), tls: &local.tls,
                sessions: Some(&local.sessions) },
            Transport::Process(process) => ResourceTransport::Process(process),
        };
        let invalid = |_| DocumentResourceError::Fetch(CorsResourceError::InvalidRequest);
        let document_url = url::Url::parse(document.url()).map_err(invalid)?;
        let mut destination = url::Url::parse(&request.url).map_err(invalid)?;
        request.method = crate::resource_fetch::normalized_method(request.method);
        let initiator = document_url.origin();
        let mut origin = HopOrigin::Unchanged;
        let mut referrer = document.url().to_owned();
        let mut referrer_policy = fetch::referrer::REDUCE_ON_CROSS_ORIGIN;
        let cookies_site = SiteForCookies::from_url(&document_url);
        let top_level_site = cookies_site.representative_url().map(|url| url.origin().ascii_serialization());
        let redirect_error = |reason| DocumentResourceError::Fetch(CorsResourceError::Network(FetchError::Redirect(reason)));
        for redirects in 0..=MAX_RESOURCE_REDIRECTS {
            let upgraded = self.transport_security.upgrade(&destination);
            if let Some(upgraded) = upgraded { destination = upgraded; }
            if let Some(decision) = self.filters.as_ref().and_then(|filters| filters.resource(destination.as_str(), document.url(), request.method.as_str()))
                && !decision.exception {
                if decision.blocked { return Err(DocumentResourceError::Fetch(CorsResourceError::Network(FetchError::BlockedByClient))); }
                if matches!(request.method, http::Method::GET | http::Method::HEAD | http::Method::OPTIONS)
                    && let Some(rewritten) = decision.rewritten_url.as_deref().and_then(|url| url::Url::parse(url).ok())
                    && rewritten.origin() == destination.origin() {
                    destination = rewritten;
                }
            }
            let same_site = cookies_site.is_first_party(&destination);
            let partition = top_level_site.as_ref().map(|site| profile_cookies::PartitionKey {
                top_level_site: site.clone(), has_cross_site_ancestor: !same_site,
            });
            use net_policy::setting::PrivacySetting;
            let privacy = self.cookie_settings.is_privacy_mode_enabled(
                &destination, &cookies_site, Some(&net_policy::site::Origin::of(&document_url)), Default::default());
            let cookies = (privacy != PrivacySetting::StateDisallowed).then_some(ResourceCookieAccess {
                jar: &self.cookies, context: ResourceCookieContext {
                    same_site: if same_site { ResourceSameSite::SameSite } else { ResourceSameSite::CrossSite }, partition,
                    partitioned_only: privacy == PrivacySetting::PartitionedStateAllowedOnly,
                },
            });
            let fetch = CorsRequest { document_url: document.url(), url: destination.as_str(), method: request.method.clone(), headers: &request.headers,
                body: request.body.clone(), credentials: request.credentials, cookies };
            let preflights = top_level_site.as_ref().map(|site| PreflightPartition { browser: &self.preflights, site });
            let policy = ResourceHopPolicy { mode: request.mode, origin, referrer: &referrer, referrer_policy, preflights,
                transport_security: Some(&self.transport_security), top_level_site: top_level_site.as_deref(), redirect: Some(request.redirect), cache: Some(&self.cache) };
            let mut upload = request.upload.take();
            let streamed = upload.is_some();
            let reader = upload.as_mut().map(|reader| &mut **reader as &mut (dyn futures_io::AsyncRead + Send + Unpin));
            let hop = transport.fetch(fetch, policy, stream, reader).await
                .map_err(DocumentResourceError::Fetch)?;
            let Some(redirect) = hop.redirect else {
                if request.redirect == ResourceRedirectMode::Manual && hop.redirect_status { return Ok(ResourceResponse::OpaqueRedirect); }
                return Ok(hop.response);
            };
            let next = http1::redirect::resolve(destination.as_str(), &redirect.location).map_err(|_| redirect_error(RedirectFailure::Invalid))?;
            let next = url::Url::parse(&next).map_err(|_| redirect_error(RedirectFailure::Invalid))?;
            match request.redirect {
                ResourceRedirectMode::Manual => return Ok(ResourceResponse::OpaqueRedirect),
                ResourceRedirectMode::Error => return Err(DocumentResourceError::Fetch(CorsResourceError::RedirectDisallowed)),
                ResourceRedirectMode::Follow => {}
            }
            if streamed && redirect.status != 303 {
                return Err(DocumentResourceError::Fetch(CorsResourceError::Network(
                    FetchError::StreamedUpload(crate::StreamingUploadFailure::Redirect))));
            }
            if redirects == MAX_RESOURCE_REDIRECTS { return Err(redirect_error(RedirectFailure::TooMany)); }
            if !matches!(next.scheme(), "http" | "https") { return Err(redirect_error(RedirectFailure::Unsafe)); }

            let current_origin = destination.origin();
            if current_origin != initiator && origin == HopOrigin::Unchanged { origin = HopOrigin::CrossOrigin; }
            if current_origin != next.origin() {
                if current_origin != initiator { origin = HopOrigin::Tainted; }
                request.headers.remove(http::header::AUTHORIZATION);
            }
            let method = http1::redirect::redirected_method(redirect.status, request.method.as_str());
            if method != request.method.as_str() {
                request.method = http::Method::GET;
                request.body.clear();
                for name in [http::header::CONTENT_TYPE, http::header::CONTENT_ENCODING, http::header::CONTENT_LANGUAGE, http::header::CONTENT_LOCATION] {
                    request.headers.remove(name);
                }
            }
            if let Some(policy) = redirect.referrer_policy { referrer_policy = policy; }
            referrer = hop.sent_referrer;
            destination = next;
        }
        unreachable!("the final resource hop returns a response or a redirect-limit error")
    }
}

async fn consume(
    receiver: NavigationReceiver, resume_jobs: &Receiver<ResumeJob>, network: Rc<PageNetwork>,
    completed: Arc<Mutex<HashMap<String, CompletedNavigation>>>,
    executor: &smol::LocalExecutor<'_>,
) {
    let mut ids = RandomIds;
    let mut active: HashMap<String, ActiveNavigation> = HashMap::new();
    let mut downloads: Vec<ActiveNavigation> = Vec::new();
    let mut resumes: HashMap<String, smol::Task<()>> = HashMap::new();
    let mut pending: VecDeque<NavigationCommand> = VecDeque::new();
    let (wake, finished) = smol::channel::bounded::<()>(1);
    loop {
        let finished_ids: Vec<_> = active.iter().filter(|(_, navigation)| navigation.task.is_finished())
            .map(|(frame, _)| frame.clone()).collect();
        for frame in finished_ids {
            active.remove(&frame).expect("the completed navigation is owned").task.await;
        }
        pending.retain(|command| !command.target_lifetime().is_closed());
        for index in (0..downloads.len()).rev() {
            if downloads[index].task.is_finished() { downloads.swap_remove(index).task.await; }
        }
        resumes.retain(|_, task| !task.is_finished());
        while active.len() + downloads.len() + resumes.len() < MAX_ACTIVE_NAVIGATIONS {
            let Some(mut command) = pending.pop_front() else { break; };
            command.start();
            let frame_id = command.target_id().to_owned();
            completed.lock().expect("navigation completions are not poisoned").remove(&frame_id);
            let loader_id = ids.target_id();
            let (trigger, deadline) = Deadline::controlled();
            let delivery = Rc::new(Cell::default());
            let stop = StopSlot::default();
            let task = executor.spawn(navigate(command, loader_id, Rc::clone(&network),
                deadline, Arc::clone(&completed), wake.clone(), Rc::clone(&delivery), Rc::clone(&stop)));
            active.insert(frame_id, ActiveNavigation { trigger, task, delivery, stop });
        }
        let completed_task = async { let _ = finished.recv().await; Next::Completed };
        let mut completion_targets: Vec<_> = completed.lock().expect("navigation completions are not poisoned")
            .values().map(|result| result.target_closed.clone()).collect();
        completion_targets.extend(pending.iter().map(NavigationCommand::target_lifetime));
        let target_closed = async {
            let mut waits: Vec<_> = completion_targets.into_iter().map(|closed| Box::pin(async move { closed.wait_closed().await })).collect();
            std::future::poll_fn(|cx| {
                for wait in &mut waits {
                    if wait.as_mut().poll(cx).is_ready() { return std::task::Poll::Ready(()); }
                }
                std::task::Poll::Pending
            }).await;
            Next::TargetClosed
        };
        let resume = async {
            if active.len() + downloads.len() + resumes.len() < MAX_ACTIVE_NAVIGATIONS
                && let Ok(job) = resume_jobs.recv().await { return Next::Resume(job); }
            std::future::pending().await
        };
        let stopped = async { receiver.wait_for_shutdown().await; Next::Command(None) };
        let next = smol::future::or(stopped, smol::future::or(target_closed,
            smol::future::or(completed_task, smol::future::or(resume, async { Next::Command(receiver.recv().await) })))).await;
        let command = match next {
            Next::Command(None) => {
                network.publisher.cancel_downloads_for_shutdown();
                drop(receiver);
                drop(pending);
                for navigation in active.into_values().chain(downloads) { navigation.task.cancel().await; }
                for task in resumes.into_values() { task.cancel().await; }
                #[cfg(feature = "blink-renderer")]
                for task in network.renderers.take().into_values() { task.cancel().await; }
                return;
            }
            Next::Completed => continue,
            Next::TargetClosed => {
                completed.lock().expect("navigation completions are not poisoned")
                    .retain(|_, result| !result.target_closed.is_closed());
                continue;
            }
            Next::Command(Some(PageCommand::Navigate(command))) => command,
            Next::Command(Some(PageCommand::StopLoading(stop))) => {
                let frame_id = stop.target_id().to_owned();
                abort_queued(&mut pending, &frame_id, &mut ids);
                match active.remove(&frame_id) {
                    Some(navigation) if !navigation.delivery.get().outlives_navigation() => {
                        navigation.stop.replace(Some(stop));
                        let _ = navigation.trigger.fire(std::time::Duration::ZERO);
                        navigation.task.await;
                        if let Some(unused) = navigation.stop.take() { unused.respond(); }
                    }
                    download => {
                        downloads.extend(download);
                        stop.respond();
                    }
                }
                continue;
            }
            Next::Resume(ResumeJob { guid, reply }) => {
                if reply.is_closed() { continue; }
                if resumes.contains_key(&guid) {
                    let _ = reply.try_send(Err(crate::DownloadResumeError::AlreadyActive));
                    continue;
                }
                let network = Rc::clone(&network);
                let wake = wake.clone();
                let requested = guid.clone();
                let task = executor.spawn(async move {
                    let outcome = smol::future::or(async { reply.closed().await; None },
                        async { Some(network.resume_download(&requested).await) }).await;
                    if let Some(outcome) = outcome { let _ = reply.try_send(outcome); }
                    let _ = wake.try_send(());
                });
                resumes.insert(guid, task);
                continue;
            }
        };
        let frame_id = command.target_id().to_owned();
        abort_queued(&mut pending, &frame_id, &mut ids);
        if let Some(previous) = active.remove(&frame_id) {
            if previous.delivery.get().outlives_navigation() {
                downloads.push(previous);
            } else {
                let _ = previous.trigger.fire(std::time::Duration::ZERO);
                previous.task.await;
            }
        }
        pending.push_back(command);
    }
}

/// Rejects the navigation a page still has queued, which a newer command supersedes.
fn abort_queued(pending: &mut VecDeque<NavigationCommand>, frame_id: &str, ids: &mut RandomIds) {
    let Some(index) = pending.iter().position(|queued| queued.target_id() == frame_id) else { return; };
    let queued = pending.remove(index).expect("the queued navigation exists");
    queued.respond(NavigationResult { frame_id: frame_id.to_owned(), loader_id: Some(ids.target_id()), error_text: Some(crate::cdp::error_text(crate::cdp::ERR_ABORTED)), is_download: false });
}

#[cfg_attr(not(feature = "blink-renderer"), expect(unused_assignments, reason = "only the renderer reads whether a document commits"))]
async fn navigate(
    command: NavigationCommand, loader_id: String, network: Rc<PageNetwork>,
    deadline: Deadline, completed: Arc<Mutex<HashMap<String, CompletedNavigation>>>, wake: Sender<()>, delivery: Rc<Cell<crate::download::Delivery>>,
    stop: StopSlot,
) {
    let frame_id = command.target_id().to_owned();
    let cache_load = match command.cache_policy() {
        CachePolicy::Default => http1::request::CacheLoad::Normal,
        CachePolicy::Validate => http1::request::CacheLoad::ValidateCache,
        CachePolicy::Bypass => http1::request::CacheLoad::BypassCache,
    };
    let target_closed = command.target_lifetime();
    #[cfg(feature = "blink-renderer")]
    let reload_script = command.reload_script().map(str::to_owned);
    let extra_headers = command.extra_headers().to_vec();
    let mut url = command.url().to_owned();
    let mut referrer = command.referrer().and_then(|input| {
        let url = fetch::referrer::set_referrer(&input.url);
        http1::request_url::RequestUrl::parse(&url).ok()?;
        Some((url, referrer_policy_for_navigation(input.policy)))
    });
    crate::cdp::navigation_started(&network.publisher, &frame_id, &url, &loader_id);
    let capture = network.publisher.observe_document(&frame_id, &loader_id);
    let tab_url = command.current_url().unwrap_or_default();
    let mut command = Some(command);
    let log = NetLog::disabled();
    let mut cancellation = Box::pin(deadline.wait());
    let download_cancel = Arc::new(devtools_endpoint::endpoint::DownloadCancellation::default());
    let download = Rc::new(crate::download::DownloadStream::new(&network.downloads, frame_id.clone(), Rc::clone(&delivery),
        Arc::clone(&download_cancel), tab_url));
    let mut redirect_response = None;
    let mut hops = 0;
    let mut upgraded_urls = Vec::new();
    let mut fallback: Option<UpgradeAttempt> = None;
    #[cfg_attr(not(feature = "blink-renderer"), expect(unused_variables, reason = "only the renderer reads whether a document commits"))]
    let mut commits_document = true;
    let result = loop {
        if url == "about:blank" {
            let command = command.take().expect("the command is pending");
            if !command.commit_loader(&url, None, &loader_id) {
                let _ = wake.try_send(());
                return;
            }
            command.respond(NavigationResult { frame_id: frame_id.clone(), loader_id: Some(loader_id.clone()),
                error_text: None, is_download: false });
            break Ok(NetworkResponse::head_only(200, &[(b"Content-Type", b"text/html")]));
        }
        if let Ok(parsed) = url::Url::parse(&url) {
            let redirect = if let Some(upgraded) = network.transport_security.upgrade(&parsed) {
                fallback = None;
                Some((upgraded, NavigationRedirect::Hsts))
            } else if let Some(upgraded) = network.https_upgrades.destination(&parsed) {
                if upgraded_urls.contains(&parsed) && let Some(UpgradeAttempt { original, .. }) = fallback.take() {
                    network.https_upgrades.allow_fallback(&original);
                    Some((original, NavigationRedirect::HttpsUpgrades))
                } else {
                    upgraded_urls.push(parsed.clone());
                    let expires_at = fallback.as_ref().map_or_else(|| Instant::now() + HTTPS_UPGRADE_TIMEOUT, |attempt| attempt.expires_at);
                    fallback = Some(UpgradeAttempt { original: parsed, expires_at });
                    Some((upgraded, NavigationRedirect::HttpsUpgrades))
                }
            } else { None };
            if let Some((destination, reason)) = redirect {
                let (cdp, head) = watch_navigation(&network.publisher, &frame_id, &loader_id);
                cdp.set_redirect_response(redirect_response.take());
                cdp.navigation_request_will_be_sent("GET", &url, &[], None);
                redirect_response = Some(synthetic_redirect(&cdp, &head, &destination, reason));
                url = destination.into();
                hops += 1;
                continue;
            }
        }
        hops += 1;
        download.follow(&url);
        if let Some((source, policy)) = &mut referrer {
            *source = fetch::referrer::compute(*policy, source, &url);
        }
        let headers = crate::DocumentHeaders { download: None, cache: Some(Rc::clone(&network.cache)), cache_load,
            cookie_line: network.local_navigation_cookie_header(&url), extra_headers: extra_headers.clone(),
            referrer: referrer.as_ref().and_then(|(source, _)| (!source.is_empty()).then(|| source.clone())), authorization: None };
        let (mut cdp, head_rx) = watch_navigation(&network.publisher, &frame_id, &loader_id);
        cdp.capture_document(capture.clone());
        cdp.receive_downloads(Rc::clone(&download));
        cdp.set_redirect_response(redirect_response.take());
        if fallback.is_some() { cdp.defer_navigation_failure(); }
        let flight = Rc::clone(cdp.cache_flight());
        let cdp = Rc::new(cdp);
        let transport = Rc::clone(&network);
        let observer = Rc::clone(&cdp);
        let address = url.clone();
        let (complete, response) = smol::channel::bounded(1);
        let writer = Rc::clone(&flight);
        let task = Rc::new(network.executor.upgrade().expect("the navigation executor is running").spawn(async move {
            let result = transport.request(&address, headers, &NetLog::disabled(), &observer).await;
            writer.finish(&result);
            let _ = complete.try_send(result);
        }));
        flight.bind(&task);
        let mut request = Box::pin(async { response.recv().await.expect("the request worker returns its result") });
        let closed = || async {
            target_closed.wait_closed().await;
            if delivery.get().outlives_navigation() { std::future::pending::<()>().await; }
        };
        let upgrade_timeout = async {
            match fallback.as_ref() {
                Some(attempt) if hops < MAX_DOCUMENT_REQUESTS => { smol::Timer::at(attempt.expires_at).await; }
                _ => std::future::pending::<()>().await,
            }
            FirstNavigationResult::UpgradeTimedOut
        };
        let first = smol::future::or(async { closed().await; FirstNavigationResult::TargetClosed },
            smol::future::or(async { let _ = cancellation.as_mut().await; FirstNavigationResult::Cancelled },
            smol::future::or(async { FirstNavigationResult::Head(head_rx.recv().await.expect("the request owns the head sender")) },
                smol::future::or(async { FirstNavigationResult::Finished(request.as_mut().await) }, upgrade_timeout)))).await;
        if let FirstNavigationResult::Head(head) = &first {
            network.receive_cookies(&url, head);
        }
        match first {
            FirstNavigationResult::TargetClosed => { let _ = wake.try_send(()); return; }
            FirstNavigationResult::Cancelled => {
                drop(request);
                let stopped = stop.take();
                if stopped.is_some() { cdp.ensure_navigation_request(&url); }
                command.take().expect("the command is pending").respond(NavigationResult { frame_id: frame_id.clone(), loader_id: Some(loader_id.clone()), error_text: Some(crate::cdp::error_text(crate::cdp::ERR_ABORTED)), is_download: false });
                if let Some(stopped) = stopped {
                    // The transfer holds the request's pause, which ends before the stop is answered.
                    if let Some(task) = Rc::into_inner(task) { task.cancel().await; }
                    cdp.detach_document();
                    capture.discard();
                    crate::cdp::navigation_stopped(&network.publisher, &frame_id);
                    stopped.respond();
                }
                break Err(FetchError::Cancelled);
            }
            FirstNavigationResult::UpgradeTimedOut => {
                let attempt = fallback.take().expect("the upgrade timeout belongs to a provisional HTTPS request");
                network.https_upgrades.allow_fallback(&attempt.original);
                cdp.ensure_navigation_request(&url);
                redirect_response = Some(synthetic_redirect(&cdp, &head_rx, &attempt.original, NavigationRedirect::HttpsUpgrades));
                cdp.follow_redirect();
                drop(request);
                drop(task);
                url = attempt.original.into();
                continue;
            }
            FirstNavigationResult::Head(mut head) if head.redirect.is_some() => {
                let (location, response) = head.redirect.take().expect("a redirect has a location");
                let next = http1::redirect::resolve(&url, &location).map_err(|_| RedirectFailure::Invalid)
                    .and_then(|next| if !next.starts_with("http://") && !next.starts_with("https://") { Err(RedirectFailure::Unsafe) } else if hops >= MAX_DOCUMENT_REQUESTS { Err(RedirectFailure::TooMany) } else { Ok(next) });
                match next {
                    Ok(next) => {
                        if let (Some((_, policy)), Some(next_policy)) = (&mut referrer, head.referrer_policy) { *policy = next_policy; }
                        cdp.follow_redirect(); drop(request); url = next; redirect_response = Some(response); continue;
                    }
                    Err(reason) => {
                        let error_text = crate::cdp::error_text(reason.net_error());
                        cdp.publish_deferred_failure();
                        cdp.loading_failed(&error_text, false);
                        cdp.follow_redirect();
                        drop(request);
                        command.take().expect("the command is pending").respond(NavigationResult { frame_id: frame_id.clone(), loader_id: Some(loader_id.clone()), error_text: Some(error_text), is_download: false });
                        break Err(FetchError::Redirect(reason));
                    }
                }
            }
            FirstNavigationResult::Head(head) => {
                cdp.publish_deferred_failure();
                match reply_to_head(command.take().expect("the command is pending"), &frame_id, &loader_id, &url, head, &capture, &network.publisher) {
                    HeadReply::TargetClosed => { let _ = wake.try_send(()); return; }
                    reply => commits_document = matches!(reply, HeadReply::Document),
                }
                let canceled = smol::future::or(async { let _ = cancellation.as_mut().await; }, async {
                    if delivery.get() == crate::download::Delivery::Download {
                        download_cancel.wait_canceled().await;
                    } else { std::future::pending::<()>().await; }
                });
                let result = smol::future::or(async { closed().await; None },
                    smol::future::or(async { canceled.await; Some(Err(FetchError::Cancelled)) }, async { Some(request.as_mut().await) })).await;
                let Some(result) = result else { cdp.detach_document(); let _ = wake.try_send(()); return; };
                if matches!(result, Err(FetchError::Cancelled)) {
                    match stop.take() {
                        Some(stopped) => {
                            cdp.stop_document();
                            stopped.respond();
                            crate::cdp::navigation_stopped(&network.publisher, &frame_id);
                        }
                        None => cdp.detach_document(),
                    }
                }
                break result;
            }
            FirstNavigationResult::Finished(result) => {
                if let Ok(head) = head_rx.try_recv() {
                    cdp.publish_deferred_failure();
                    network.receive_cookies(&url, &head);
                    match reply_to_head(command.take().expect("the command is pending"), &frame_id, &loader_id, &url, head, &capture, &network.publisher) {
                        HeadReply::TargetClosed => { let _ = wake.try_send(()); return; }
                        reply => commits_document = matches!(reply, HeadReply::Document),
                    }
                } else {
                    if hops < MAX_DOCUMENT_REQUESTS
                        && result.as_ref().is_err_and(permits_http_fallback)
                        && let Some(UpgradeAttempt { original, .. }) = fallback.take() {
                        network.https_upgrades.allow_fallback(&original);
                        redirect_response = Some(synthetic_redirect(&cdp, &head_rx, &original, NavigationRedirect::HttpsUpgrades));
                        cdp.follow_redirect();
                        url = original.into();
                        continue;
                    }
                    cdp.publish_deferred_failure();
                    let error_text = result.as_ref().err().map(|error| crate::cdp::error_text(error.net_error().unwrap_or(crate::cdp::ERR_FAILED)));
                    command.take().expect("the command is pending").respond(NavigationResult { frame_id: frame_id.clone(), loader_id: Some(loader_id.clone()), error_text, is_download: false });
                }
                break result;
            }
        }
    };
    let mut result = result;
    if delivery.get() == crate::download::Delivery::Download {
        for attempt in 0..=MAX_DOWNLOAD_RETRIES {
            use http1::net_error::NetError;
            let Some(code) = result.as_ref().err().and_then(FetchError::net_error) else { break; };
            let reason = if code == NetError::ContentLengthMismatch.code() as i32 {
                profile_history::DownloadInterruption::ContentLengthMismatch
            } else if [NetError::IncompleteChunkedEncoding, NetError::ConnectionClosed, NetError::ConnectionAborted, NetError::ConnectionReset]
                .iter().any(|kind| kind.code() as i32 == code) {
                profile_history::DownloadInterruption::NetworkFailed
            } else { break; };
            let Some(recovery) = download.recovery(reason) else { break; };
            if attempt == MAX_DOWNLOAD_RETRIES { break; }
            let headers = crate::DocumentHeaders { cache: None, cache_load: http1::request::CacheLoad::Normal,
                download: Some(recovery), cookie_line: network.local_navigation_cookie_header(&url),
                referrer: referrer.as_ref().and_then(|(source, _)| (!source.is_empty()).then(|| source.clone())), authorization: None, extra_headers: Vec::new() };
            let mut cdp = Cdp::disabled();
            cdp.receive_downloads(Rc::clone(&download));
            result = smol::future::or(async { download_cancel.wait_canceled().await; Err(FetchError::Cancelled) },
                network.request(&url, headers, &log, &cdp)).await;
        }
    }
    if delivery.get().reports_completion() && !target_closed.is_closed() {
        #[cfg(feature = "blink-renderer")]
        if commits_document && let Ok(response) = &result
            && let Some(executor) = network.executor.upgrade() {
            match crate::renderer::commit(&executor, &network.publisher, &network, &frame_id, &loader_id, &url, response, reload_script).await {
                Ok(Some(task)) => {
                    let mut renderers = network.renderers.borrow_mut();
                    renderers.retain(|_, task| !task.is_finished());
                    renderers.insert(frame_id.clone(), task);
                }
                Ok(None) => (),
                Err(error) => eprintln!("renderer commit failed: {error}"),
            }
        }
        completed.lock().expect("navigation completions are not poisoned").insert(frame_id.clone(), CompletedNavigation {
            completion: NavigationCompletion { frame_id, loader_id, final_url: url, outcome: result }, target_closed,
        });
    }
    let _ = wake.try_send(());
}

/// Chromium returns an upgraded navigation to HTTP after any network failure except a local block
/// or an abort.
fn permits_http_fallback(error: &FetchError) -> bool {
    matches!(error, FetchError::Http1(_) | FetchError::Http2(_) | FetchError::SharedDocument(_)
        | FetchError::NetworkRole(RequestError::Network(_)) | FetchError::Interception(_))
        && !matches!(error.net_error(), Some(crate::cdp::ERR_BLOCKED_BY_CLIENT | crate::cdp::ERR_ABORTED))
}

enum NavigationRedirect {
    Hsts,
    HttpsUpgrades,
}

fn synthetic_redirect(cdp: &Cdp, head: &Receiver<crate::cdp::ResponseHead>, url: &url::Url, reason: NavigationRedirect) -> String {
    let location = (b"Location".as_slice(), url.as_str().as_bytes());
    let reason_field = b"Non-Authoritative-Reason".as_slice();
    match reason {
        NavigationRedirect::Hsts => {
            let fields = [(b"Cross-Origin-Resource-Policy".as_slice(), b"Cross-Origin".as_slice()),
                location, (reason_field, b"HSTS")];
            cdp.response_received_head(307, "", "http/1.1", false, "Internal Redirect", &fields);
        }
        NavigationRedirect::HttpsUpgrades => {
            let fields = [location, (reason_field, b"HttpsUpgrades")];
            cdp.response_received_head(307, "", "http/1.1", false, "Temporary Redirect", &fields);
        }
    }
    let (_, response) = head.try_recv().expect("the internal redirect publishes its head")
        .redirect.expect("the internal redirect has a Location");
    response
}

fn watch_navigation(publisher: &EventPublisher, frame_id: &str, loader_id: &str) -> (Cdp, Receiver<crate::cdp::ResponseHead>) {
    let (head, incoming) = smol::channel::bounded(1);
    let publisher = publisher.clone();
    let page = Session::Page(frame_id.to_owned());
    let events = publisher.clone();
    let mut cdp = Cdp::with_navigation(head, frame_id.to_owned(), loader_id.to_owned(), move |event| { events.publish(&page, event); });
    cdp.connect_fetch(publisher);
    (cdp, incoming)
}

fn referrer_policy_for_navigation(policy: NavigationReferrerPolicy) -> u8 {
    use fetch::referrer;
    match policy {
        NavigationReferrerPolicy::NoReferrer => referrer::NO_REFERRER,
        NavigationReferrerPolicy::NoReferrerWhenDowngrade => referrer::CLEAR_ON_SECURE_TO_INSECURE,
        NavigationReferrerPolicy::Origin => referrer::ORIGIN,
        NavigationReferrerPolicy::OriginWhenCrossOrigin => referrer::ORIGIN_ON_CROSS_ORIGIN,
        NavigationReferrerPolicy::SameOrigin => referrer::CLEAR_ON_CROSS_ORIGIN,
        NavigationReferrerPolicy::StrictOrigin => referrer::ORIGIN_CLEAR_ON_SECURE_TO_INSECURE,
        NavigationReferrerPolicy::StrictOriginWhenCrossOrigin => referrer::REDUCE_ON_CROSS_ORIGIN,
        NavigationReferrerPolicy::UnsafeUrl => referrer::NEVER_CLEAR,
    }
}

enum HeadReply {
    TargetClosed,
    Document,
    NoDocument,
}

fn reply_to_head(command: NavigationCommand, frame_id: &str, loader_id: &str, url: &str, head: crate::cdp::ResponseHead, capture: &devtools_endpoint::endpoint::DocumentCapture, publisher: &devtools_endpoint::endpoint::EventPublisher) -> HeadReply {
    let error = head.navigation_error();
    let commits = error.is_none() && head.status >= 200;
    if commits {
        if !command.commit_loader(url, head.verified_chain, loader_id) { return HeadReply::TargetClosed; }
        capture.commit();
    } else if error == Some(crate::cdp::ERR_ABORTED) {
        capture.discard();
    }
    command.respond(NavigationResult {
        frame_id: frame_id.to_owned(), loader_id: Some(loader_id.to_owned()),
        error_text: error.map(crate::cdp::error_text), is_download: head.is_download,
    });
    if matches!(error, Some(crate::cdp::ERR_HTTP_RESPONSE_CODE_FAILURE | crate::cdp::ERR_INVALID_RESPONSE)) {
        crate::cdp::error_page_finished(publisher, frame_id, loader_id);
    }
    if commits { HeadReply::Document } else { HeadReply::NoDocument }
}

#[cfg(test)]
mod cookie_cache_tests {
    use super::*;
    use crate::test_support::{RelayMode, spawn_relay};
    use profile_cookies::{SessionCookies, StoreConfig};

    #[test]
    fn staged_owner_drives_cookie_vary_miss_then_hit() {
        let root = std::env::var_os("TMPDIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir)
            .join(format!("cookie-vary-owner-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let mut cleanup = BrowserStoreCleanup::default();
        let mut starting = BrowserStore::start(root.join("Cookies"), StoreConfig::new(SessionCookies::Restore, None), &mut cleanup).unwrap();
        let store = smol::block_on(starting.ready()).unwrap();
        drop(starting);
        let mut relay = spawn_relay(RelayMode::Concurrent(vec![
            RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nVary: Cookie\r\nSet-Cookie: variant=b; Path=/; Max-Age=3600\r\nCache-Control: max-age=3600\r\nContent-Length: 3\r\nConnection: close\r\n\r\none".to_vec() },
            RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nVary: Cookie\r\nETag: \"variant-b\"\r\nCache-Control: max-age=3600\r\nContent-Length: 3\r\nConnection: close\r\n\r\ntwo".to_vec() },
            RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nSet-Cookie: variant=c; Path=/; Max-Age=3600\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec() },
            RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nVary: Cookie\r\nCache-Control: max-age=3600\r\nContent-Length: 5\r\nConnection: close\r\n\r\nthree".to_vec() },
            RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nSet-Cookie: variant=d; Path=/; Max-Age=3600\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec() },
            RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nSet-Cookie: variant=e; Path=/; Max-Age=3600\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec() },
            RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nSet-Cookie: variant=f; Path=/; Max-Age=3600\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec() },
        ]));
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command.args(["--ignored", "--exact", "network_role::document_lifetime_tests::native_child", "--nocapture"])
            .env("MANGANESE_RESOURCE_TEST_RELAY", relay.address().to_string());
        let role = NetworkRole::spawn_with_trust_anchor(command, crate::test_support::ROOT).unwrap();
        let endpoint = Endpoint::start("127.0.0.1:0".parse().unwrap(), launch::config(), launch::random_registry()).unwrap();
        let cookie_requests = endpoint.register_cookie_owner().unwrap();
        let executor = Rc::new(smol::LocalExecutor::new());
        smol::block_on(executor.run(smol::future::or(async {
            let (documents, worker) = ProcessDocuments::start_with_cookie_store(&executor, role, Arc::default(), store);
            let publisher = endpoint.event_publisher();
            let (lifetime, _closed) = smol::channel::bounded(1);
            let downloads = crate::download::DownloadContext::new(crate::download::files::Destination::Local(root.clone()), publisher.clone(), None, None, lifetime);
            let cache = Rc::new(crate::document_cache::DocumentCache::new(None));
            let network = Rc::new(PageNetwork { executor: std::rc::Weak::new(), transport: Transport::Process(documents), publisher,
                #[cfg(feature = "blink-renderer")] renderers: RefCell::default(),
                cookies: RefCell::new(cookies::CookieJar::in_memory()), credentials: Rc::default(), cache: Rc::clone(&cache),
                filters: None, cookie_settings: net_policy::CookieSettings::new(), preflights: BrowserPreflights::new(),
                transport_security: TransportSecurity::default(), https_upgrades: HttpAllowance::default(), downloads,
                cookie_dispatch_gate: RefCell::new(None) });
            let cookie_worker = executor.spawn(serve_cookie_queries(cookie_requests, Rc::clone(&network)));
            let target = "http://forms.test/vary";
            for expected in [b"one".as_slice(), b"two", b"two"] {
                let headers = crate::DocumentHeaders { download: None, cache: Some(Rc::clone(&cache)), cache_load: http1::request::CacheLoad::Normal,
                    cookie_line: network.local_navigation_cookie_header(target), extra_headers: Vec::new(), referrer: None, authorization: None };
                let (cdp, _heads) = watch_navigation(&network.publisher, "frame", "loader");
                let response = network.request(target, headers, &NetLog::disabled(), &cdp).await.unwrap();
                assert_eq!(response.body, expected);
            }
            assert!(network.cookies.borrow_mut().navigation_header(target).is_empty());
            let Transport::Process(documents) = &network.transport else { unreachable!() };
            assert_eq!(documents.navigation_cookie_header(target).await.unwrap(), "variant=b");
            let address = endpoint.local_addr();
            let reply = smol::unblock(move || {
                use std::io::{Read, Write};
                let mut stream = std::net::TcpStream::connect(address).unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                write!(stream, "GET /devtools/page/{} HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n", launch::PAGE_ID).unwrap();
                let mut response = Vec::new();
                while !response.ends_with(b"\r\n\r\n") { let mut byte = [0]; stream.read_exact(&mut byte).unwrap(); response.push(byte[0]); }
                assert!(response.starts_with(b"HTTP/1.1 101"));
                let command = br#"{"id":7,"method":"Network.getCookies","params":{"urls":["http://forms.test/"]}}"#;
                let mask = [1, 2, 3, 4];
                let mut frame = vec![0x81, 0x80 | command.len() as u8];
                frame.extend_from_slice(&mask);
                frame.extend(command.iter().enumerate().map(|(index, byte)| byte ^ mask[index % 4]));
                stream.write_all(&frame).unwrap();
                let mut head = [0; 2]; stream.read_exact(&mut head).unwrap();
                let length = if head[1] == 126 { let mut size = [0; 2]; stream.read_exact(&mut size).unwrap(); u16::from_be_bytes(size) as usize } else { head[1] as usize };
                let mut body = vec![0; length]; stream.read_exact(&mut body).unwrap();
                serde_json_lenient::from_slice::<serde_json_lenient::Value>(&body).unwrap()
            }).await;
            assert_eq!(reply["result"]["cookies"][0]["name"], "variant");
            assert_eq!(reply["result"]["cookies"][0]["value"], "b");
            assert_eq!(reply["result"]["cookies"][0]["domain"], "forms.test");
            assert_eq!(reply["result"]["cookies"][0]["path"], "/");
            assert_eq!(reply["result"]["cookies"][0]["priority"], "Medium");
            assert_eq!(reply["result"]["cookies"][0]["sourceScheme"], "NonSecure");
            assert_eq!(reply["result"]["cookies"][0]["sourcePort"], 80);
            assert_eq!(reply["result"]["cookies"][0]["httpOnly"], false);
            assert_eq!(reply["result"]["cookies"][0]["session"], false);
            let (entered, entered_receive) = smol::channel::bounded(1);
            let (resume, resume_receive) = smol::channel::bounded(1);
            network.cookie_dispatch_gate.replace(Some((entered, resume_receive)));
            let headers = crate::DocumentHeaders { download: None, cache: Some(Rc::clone(&cache)), cache_load: http1::request::CacheLoad::ValidateCache,
                cookie_line: network.local_navigation_cookie_header(target), extra_headers: Vec::new(), referrer: None, authorization: None };
            let (cdp, _heads) = watch_navigation(&network.publisher, "frame", "loader");
            let log = NetLog::disabled();
            let revalidate = network.request(target, headers, &log, &cdp);
            let mutate = async {
                assert!(entered_receive.recv().await.unwrap(), "the stale attempt must contain a validator before the cookie changes");
                let url = "http://forms.test/mutate";
                let fields = RequestFields::from_info(crate::navigation_request_info(url), documents.headers.as_ref());
                let parameters = RequestParameters::Document { fields, transfer: DocumentTransfer::Navigation, capture_cache_body: false };
                documents.request(url, parameters, |_| Ok(HeadAction::Read)).await.unwrap();
                resume.send(()).await.unwrap();
            };
            let (response, ()) = smol::future::zip(revalidate, mutate).await;
            assert_eq!(response.unwrap().body, b"three");
            {
                let wire = relay.observations().request_bytes.lock().unwrap();
                assert!(wire.windows(b"Cookie: variant=c\r\n".len()).any(|part| part == b"Cookie: variant=c\r\n"));
                assert!(!wire.windows(b"If-None-Match:".len()).any(|part| part.eq_ignore_ascii_case(b"If-None-Match:")));
            }
            let (entered, mut entered_receive) = smol::channel::bounded(1);
            let (mut resume, resume_receive) = smol::channel::bounded(1);
            network.cookie_dispatch_gate.replace(Some((entered, resume_receive)));
            let headers = crate::DocumentHeaders { download: None, cache: None, cache_load: http1::request::CacheLoad::Normal,
                cookie_line: Vec::new(), extra_headers: Vec::new(), referrer: None, authorization: None };
            let (cdp, _heads) = watch_navigation(&network.publisher, "frame", "churn");
            let request = network.request("http://forms.test/never-sent", headers, &log, &cdp);
            let churn = async {
                for index in 0..3 {
                    entered_receive.recv().await.unwrap();
                    let url = format!("http://forms.test/churn{index}");
                    let fields = RequestFields::from_info(crate::navigation_request_info(&url), documents.headers.as_ref());
                    let parameters = RequestParameters::Document { fields, transfer: DocumentTransfer::Navigation, capture_cache_body: false };
                    documents.request(&url, parameters, |_| Ok(HeadAction::Read)).await.unwrap();
                    if index < 2 {
                        let (next, next_receive) = smol::channel::bounded(1);
                        let (next_resume, next_resume_receive) = smol::channel::bounded(1);
                        network.cookie_dispatch_gate.replace(Some((next, next_resume_receive)));
                        resume.send(()).await.unwrap();
                        entered_receive = next_receive;
                        resume = next_resume;
                    } else { resume.send(()).await.unwrap(); }
                }
            };
            let (result, ()) = smol::future::zip(request, churn).await;
            assert!(matches!(result, Err(FetchError::NetworkRole(RequestError::Network(crate::cdp::ERR_FAILED)))));
            assert!(!relay.observations().request_bytes.lock().unwrap().windows(b"never-sent".len()).any(|part| part == b"never-sent"));
            let fallback_url = "http://forms.test/fallback-never-sent";
            let mut fallback = crate::navigation_request_info(fallback_url);
            fallback.method = b"POST".to_vec();
            fallback.cookie_line = b"variant=old".to_vec();
            let mut fields = RequestFields::from_info(fallback, documents.headers.as_ref());
            fields.expect_current_cookie_line();
            let parameters = RequestParameters::Document { fields, transfer: DocumentTransfer::Navigation, capture_cache_body: false };
            let result = documents.request(fallback_url, parameters, |_| Ok(HeadAction::Read)).await;
            assert!(matches!(result, Err(RequestError::Network(crate::network_role::ERR_COOKIE_SNAPSHOT_CHANGED))));
            assert!(!relay.observations().request_bytes.lock().unwrap().windows(b"fallback-never-sent".len()).any(|part| part == b"fallback-never-sent"));
            documents.close();
            worker.await.unwrap();
            cookie_worker.cancel().await;
        }, async { smol::Timer::after(Duration::from_secs(30)).await; panic!("cookie Vary test timed out"); })));
        drop(executor);
        smol::block_on(cleanup.finish()).unwrap();
        relay.stop_and_join();
        std::fs::remove_dir_all(root).unwrap();
    }
}
