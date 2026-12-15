use std::cell::RefCell;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

use cookies::{CookieJar, ResourceCookieContext};
use http::{HeaderMap, Method};
use http1::request::{CacheLoad, RequestInfo, UploadBody};
use http1::request_url::{RequestUrl, Scheme};
use net_policy::cors::{self, CorsError, CredentialsMode, InitiatorOrigin, NonWildcardHeaders, PreflightRequest};
use net_policy::setting::PrivacySetting;
use runtime::Deadline;
use tls_client::BrowserTls;
use url::Url;

use crate::{Cdp, ConnectionCounter, FetchError, NetLog, NetworkResponse};
use crate::cdp::ResponseIdentity;
use crate::document_cache::{DocumentCache, resource::CachedResource};
use crate::event_stream::ResponseStream;
use crate::network_role::{RequestFields, RequestParameters};
use crate::network_role::cookie_persistence::{ResourceContext, ResourceCookies};
use crate::process_documents::ProcessDocuments;
use crate::transport_security::TransportSecurity;

pub(crate) type ResponseHeadGate<'a> = dyn Fn(i32, &[(&[u8], &[u8])], &str, &str) -> HeadDecision + 'a;

pub(crate) fn http1_response_identity(headers: &http1::response_headers::HttpResponseHeaders,
    alpn: Option<tls_client::NextProto>) -> (String, std::borrow::Cow<'_, str>) {
    let version = headers.version();
    let reason = headers.status_line().splitn(3, |&byte| byte == b' ').nth(2).unwrap_or_default();
    let protocol = match alpn {
        Some(tls_client::NextProto::Http11) => "http/1.1".to_owned(),
        _ => format!("http/{}.{}", version.major, version.minor),
    };
    (protocol, String::from_utf8_lossy(reason))
}

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub(crate) enum HeadAction { Read, Finish, Reject, ReadAvailable }

pub(crate) enum HeadDecision {
    Immediate(HeadAction),
    Await(smol::channel::Receiver<HeadAction>),
}

impl HeadDecision {
    pub(crate) async fn resolve(self) -> HeadAction {
        match self {
            Self::Immediate(action) => action,
            Self::Await(action) => action.recv().await.unwrap_or(HeadAction::Reject),
        }
    }
}

impl From<HeadAction> for HeadDecision {
    fn from(action: HeadAction) -> Self { Self::Immediate(action) }
}

pub(crate) struct BrowserPreflights {
    cache: RefCell<cors::PreflightCache<String>>,
    epoch: Instant,
}

impl BrowserPreflights {
    pub(crate) fn new() -> Self { Self { cache: RefCell::new(cors::PreflightCache::new()), epoch: Instant::now() } }
}

pub(crate) struct PreflightPartition<'a> {
    pub(crate) browser: &'a BrowserPreflights,
    pub(crate) site: &'a String,
}

/// A browser-owned resource request before redirect handling.
pub struct CorsRequest<'a> {
    pub document_url: &'a str,
    pub url: &'a str,
    pub method: Method,
    pub headers: &'a HeaderMap,
    pub body: Vec<u8>,
    /// Controls CORS checks for the actual request. The preflight always omits credentials.
    pub credentials: CredentialsMode,
    /// The browser-selected cookie state after applying its content settings.
    pub cookies: Option<ResourceCookieAccess<'a>>,
}

/// The jar and request context selected by the trusted browser process.
pub struct ResourceCookieAccess<'a> {
    /// The browser worker's jar, borrowed only while checking or applying a cookie.
    pub jar: &'a RefCell<CookieJar>,
    pub context: ResourceCookieContext,
}

/// The Fetch mode for a resource requested by a committed document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResourceMode {
    SameOrigin,
    Cors,
    NoCors,
}

/// The Fetch redirect mode for a request from a document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResourceRedirectMode {
    Follow,
    Error,
    Manual,
}

/// The resource result exposed to a browser consumer.
#[derive(Debug, PartialEq, Eq)]
pub enum ResourceResponse {
    Readable(CorsResponse),
    Opaque,
    OpaqueRedirect,
}

impl std::fmt::Debug for CorsRequest<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CorsRequest").field("method", &self.method).field("header_count", &self.headers.len())
            .field("body_len", &self.body.len()).field("credentials", &self.credentials).finish_non_exhaustive()
    }
}

impl std::fmt::Debug for ResourceCookieAccess<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResourceCookieAccess").finish_non_exhaustive()
    }
}

/// The resource bytes that passed the access check.
#[derive(PartialEq, Eq)]
pub struct CorsResponse {
    pub status: i32,
    /// The ordered response fields the listener may expose to the document.
    pub headers: Vec<(Vec<u8>, Vec<u8>)>,
    pub body: Vec<u8>,
}

impl std::fmt::Debug for CorsResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CorsResponse").field("status", &self.status).field("header_count", &self.headers.len())
            .field("body_len", &self.body.len()).finish()
    }
}

/// Why the resource hop could not deliver a response.
#[derive(Debug)]
pub enum CorsResourceError {
    InvalidRequest,
    CrossOriginDenied,
    MixedContent,
    RedirectDisallowed,
    InvalidResponseFields,
    Preflight(CorsError),
    Access(CorsError),
    Network(FetchError),
}

impl std::fmt::Display for CorsResourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidRequest => f.write_str("invalid resource request"),
            Self::CrossOriginDenied => f.write_str("the request requires a same-origin destination"),
            Self::MixedContent => f.write_str("an active resource is insecure in a secure document"),
            Self::RedirectDisallowed => f.write_str("the request's redirect mode forbids redirects"),
            Self::InvalidResponseFields => f.write_str("invalid CORS response fields"),
            Self::Preflight(error) => write!(f, "CORS preflight rejected: {error}"),
            Self::Access(error) => write!(f, "CORS access rejected: {error}"),
            Self::Network(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for CorsResourceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Preflight(error) | Self::Access(error) => Some(error),
            Self::Network(error) => Some(error),
            Self::InvalidRequest | Self::CrossOriginDenied | Self::MixedContent | Self::RedirectDisallowed | Self::InvalidResponseFields => None,
        }
    }
}

/// Loads a single resource response over SOCKS, with a CORS preflight when required.
/// The browser caller selects the initiator and applies its content and mixed-content policies.
///
/// # Errors
/// Rejects invalid URLs, caller-owned forbidden headers, transport errors and CORS failures.
/// The deadline cancels the preflight or the actual request and closes its transport.
pub async fn fetch_cors_resource(
    relay: SocketAddr, counter: Arc<ConnectionCounter>, tls: &BrowserTls, request: CorsRequest<'_>, deadline: Deadline,
) -> Result<CorsResponse, CorsResourceError> {
    let policy = ResourceHopPolicy { mode: ResourceMode::Cors, origin: HopOrigin::Unchanged,
        referrer: request.document_url, referrer_policy: fetch::referrer::REDUCE_ON_CROSS_ORIGIN, preflights: None,
        transport_security: None, top_level_site: None, redirect: None, cache: None };
    let cancel = async {
        Err(cancelled(deadline).await)
    };
    let transport = ResourceTransport::Local { relay, counter, tls, sessions: None };
    let hop = smol::future::or(cancel, transport.fetch(request, policy, None, None)).await?;
    match hop.response {
        ResourceResponse::Readable(response) => Ok(response),
        ResourceResponse::Opaque | ResourceResponse::OpaqueRedirect => unreachable!("CORS returns a readable response or an error"),
    }
}

pub(crate) async fn cancelled(deadline: Deadline) -> CorsResourceError {
    let error = if deadline.wait().await.is_ok() { FetchError::Cancelled } else { FetchError::CancellationSourceClosed };
    CorsResourceError::Network(error)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HopOrigin {
    Unchanged,
    CrossOrigin,
    Tainted,
}

pub(crate) struct ResourceHopPolicy<'a> {
    pub(crate) mode: ResourceMode,
    pub(crate) redirect: Option<ResourceRedirectMode>,
    pub(crate) origin: HopOrigin,
    pub(crate) referrer: &'a str,
    pub(crate) referrer_policy: u8,
    pub(crate) preflights: Option<PreflightPartition<'a>>,
    pub(crate) transport_security: Option<&'a TransportSecurity>,
    pub(crate) top_level_site: Option<&'a str>,
    pub(crate) cache: Option<&'a DocumentCache>,
}

#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ResourcePoolKey {
    top_level_site: String,
    credentials: CredentialsMode,
    privacy: PrivacySetting,
}

impl ResourcePoolKey {
    pub(crate) fn new(top_level_site: &str, credentials: CredentialsMode, privacy: PrivacySetting) -> Self {
        Self { top_level_site: top_level_site.into(), credentials, privacy }
    }
}

pub(crate) struct ResourceHop {
    pub(crate) response: ResourceResponse,
    pub(crate) redirect: Option<RedirectHead>,
    pub(crate) redirect_status: bool,
    pub(crate) sent_referrer: String,
}

pub(crate) struct RedirectHead {
    pub(crate) status: i32,
    pub(crate) location: Vec<u8>,
    pub(crate) referrer_policy: Option<u8>,
}

pub(crate) enum ResourceTransport<'a> {
    Local { relay: SocketAddr, counter: Arc<ConnectionCounter>, tls: &'a BrowserTls,
        sessions: Option<&'a crate::https::DocumentSessions> },
    Process(&'a ProcessDocuments),
}

impl ResourceTransport<'_> {
    pub(crate) async fn fetch(
        &self, mut request: CorsRequest<'_>, policy: ResourceHopPolicy<'_>, stream: Option<&ResponseStream>,
        upload: Option<&mut (dyn futures_io::AsyncRead + Send + Unpin)>,
    ) -> Result<ResourceHop, CorsResourceError> {
        let mode = policy.mode;
        let document = Url::parse(request.document_url).map_err(|_| CorsResourceError::InvalidRequest)?;
        let mut destination = Url::parse(request.url).map_err(|_| CorsResourceError::InvalidRequest)?;
        destination.set_fragment(None);
        let url = destination.as_str();
        let target = RequestUrl::parse(url).map_err(|_| CorsResourceError::InvalidRequest)?;
        request.method = normalized_method(request.method);
        if !matches!(document.scheme(), "http" | "https") || !destination.username().is_empty() || destination.password().is_some()
            || forbidden_method(request.method.as_str().as_bytes())
            || (matches!(request.method, Method::GET | Method::HEAD) && (!request.body.is_empty() || upload.is_some()))
            || (upload.is_some() && (target.scheme() != Scheme::Https || mode == ResourceMode::NoCors))
            || request.headers.iter().any(|(name, value)| forbidden_header(name.as_str(), value.as_bytes())) {
            return Err(CorsResourceError::InvalidRequest);
        }
        let cross_origin = policy.origin != HopOrigin::Unchanged || document.origin() != destination.origin();
        if cross_origin && mode == ResourceMode::SameOrigin { return Err(CorsResourceError::CrossOriginDenied); }
        if document.scheme() == "https" && target.scheme() == Scheme::Http && !target.is_localhost() {
            return Err(CorsResourceError::MixedContent);
        }
        let (origin, serialized) = if policy.origin == HopOrigin::Tainted {
            (InitiatorOrigin::Url(url::Origin::new_opaque()), "null".to_owned())
        } else {
            (InitiatorOrigin::from_url(&document), document.origin().ascii_serialization())
        };
        let origin_header = (b"Origin".to_vec(), serialized.into_bytes());
        let combined = combined_headers(request.headers);
        let names = unsafe_header_names(&combined);
        let safe_method = matches!(request.method, Method::GET | Method::HEAD | Method::POST);
        if mode == ResourceMode::NoCors && (!safe_method || !names.is_empty() || request.headers.contains_key(http::header::RANGE)) {
            return Err(CorsResourceError::InvalidRequest);
        }
        let referrer = fetch::referrer::compute(policy.referrer_policy, policy.referrer, url);
        let (user_agent, language) = crate::network_role::NetworkContextHeaders::values(match self {
            Self::Local { .. } => None, Self::Process(process) => process.headers.as_ref(),
        });
        let request_info = |method: &Method, caller_headers, upload| RequestInfo {
            url: target.clone(), method: method.as_str().as_bytes().to_vec(), cache_load: CacheLoad::Normal,
            upload, caller_headers, referrer: (!referrer.is_empty()).then(|| referrer.clone()),
            user_agent: user_agent.as_bytes().to_vec(), accept_language: language.as_bytes().to_vec(), cookie_line: Vec::new(),
        };
        let preflight_request = PreflightRequest {
            method: request.method.as_str(), unsafe_header_names: &names, non_wildcard_headers: NonWildcardHeaders::ChromiumDefault,
        };
        let pool_key = |credentials, privacy| policy.top_level_site.map(|site| ResourcePoolKey::new(site, credentials, privacy));
        let network_cookie_owner = matches!(self, Self::Process(process) if process.uses_cookie_owner());
        if cross_origin && mode == ResourceMode::Cors && (!safe_method || !names.is_empty() || upload.is_some())
            && !policy.preflights.as_ref().is_some_and(|partition| partition.browser.cache.borrow_mut().allows(
                &origin, url, partition.site, request.credentials, preflight_request, partition.browser.epoch.elapsed(),
            )) {
            let mut preflight = vec![origin_header.clone(), (b"Accept".to_vec(), b"*/*".to_vec()),
                (b"Access-Control-Request-Method".to_vec(), request.method.as_str().as_bytes().to_vec())];
            if !names.is_empty() { preflight.push((b"Access-Control-Request-Headers".to_vec(), names.join(",").into_bytes())); }
            self.hop(url, request_info(&Method::OPTIONS, preflight, UploadBody::None), policy.transport_security,
                pool_key(CredentialsMode::Omit, PrivacySetting::StateDisallowed), None, None, network_cookie_owner.then_some(ResourceCookies::Omit), None, |status, headers, _| {
                let headers = access_headers(headers, AccessCheck::Preflight)?;
                let checked = if let Some(partition) = &policy.preflights {
                    partition.browser.cache.borrow_mut().insert(&origin, url, partition.site.clone(), request.credentials,
                        preflight_request, status as u16, &headers, partition.browser.epoch.elapsed())
                } else {
                    cors::check_preflight(&origin, request.credentials, preflight_request, status as u16, &headers)
                };
                checked.map(|()| HeadAction::Finish).map_err(CorsResourceError::Preflight)
            }).await?;
        }

        let mut headers: Vec<_> = combined.into_iter().map(|(name, value)| (name.as_bytes().to_vec(), value)).collect();
        if !request.headers.contains_key(http::header::ACCEPT) {
            headers.push((b"Accept".to_vec(), b"*/*".to_vec()));
        }
        if (cross_origin && mode == ResourceMode::Cors) || !matches!(request.method, Method::GET | Method::HEAD) { headers.push(origin_header); }
        let buffered = if request.body.is_empty() { UploadBody::None } else { UploadBody::Bytes(request.body) };
        let mut actual = request_info(&request.method, headers, buffered);
        if let Some(stream) = stream {
            actual.cache_load = CacheLoad::BypassCache;
            if !stream.last_event_id.is_empty() {
                actual.caller_headers.push((b"Last-Event-ID".to_vec(), stream.last_event_id.as_bytes().to_vec()));
            }
        }
        let include_cookies = request.credentials == CredentialsMode::Include
            || (request.credentials == CredentialsMode::SameOrigin && !cross_origin);
        let cookies = request.cookies.as_ref().filter(|_| include_cookies);
        let privacy = match cookies {
            None => PrivacySetting::StateDisallowed,
            Some(access) if access.context.partitioned_only => PrivacySetting::PartitionedStateAllowedOnly,
            Some(_) => PrivacySetting::StateAllowed,
        };
        let cookie_policy = if network_cookie_owner {
            Some(match cookies {
                Some(access) => ResourceCookies::Include(ResourceContext {
                    same_site: access.context.same_site == cookies::ResourceSameSite::SameSite,
                    partition: access.context.partition.as_ref().map(|key| (key.top_level_site.clone(), key.has_cross_site_ancestor)),
                    partitioned_only: access.context.partitioned_only,
                }),
                None => ResourceCookies::Omit,
            })
        } else { None };
        if !network_cookie_owner && let Some(access) = cookies {
            actual.cookie_line = access.jar.borrow_mut().resource_header(url, &access.context).into_bytes();
        }
        let cache_partition = policy.cache.filter(|cache| cache.has_disk()).zip(policy.top_level_site)
            .filter(|_| request.method == Method::GET && stream.is_none());
        let mut retry = None;
        let mut entry = if let Some((cache, site)) = cache_partition {
            let can_lookup = match (self, &cookie_policy) {
                (Self::Process(process), Some(ResourceCookies::Include(context))) => {
                    if let Ok(line) = process.resource_cookie_header(url, context).await {
                        retry = Some(actual.clone());
                        actual.cookie_line = line.into_bytes();
                        true
                    } else {
                        false
                    }
                }
                _ => true,
            };
            if can_lookup { CachedResource::prepare(cache, site, url, &mut actual).await } else { None }
        } else { None };
        let check_head = |status, headers: &[(&[u8], &[u8])]| {
            if cross_origin && mode == ResourceMode::Cors {
                cors::check_response(&origin, request.credentials, &access_headers(headers, AccessCheck::Actual)?).map_err(CorsResourceError::Access)?;
            }
            if http1::redirect::is_redirect_status(status) && policy.redirect.is_some() {
                let mut locations = headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case(b"location"));
                let first = locations.next();
                if policy.redirect == Some(ResourceRedirectMode::Manual) || locations.next().is_some()
                    || first.is_some_and(|(_, value)| !value.trim_ascii().is_empty()) {
                    return Ok(HeadAction::Finish);
                }
            }
            Ok(stream.map_or(HeadAction::Read, |stream| {
                let fields: Vec<_> = headers.iter().copied().filter(|(name, value)| {
                    !http1::redirect::is_redirect_status(status) || !name.eq_ignore_ascii_case(b"location") || !value.trim_ascii().is_empty()
                }).collect();
                stream.check_head(status, &fields, &destination)
            }))
        };
        let response = if let Some(hit) = entry.as_mut().and_then(CachedResource::hit) {
            let fields: Vec<_> = hit.headers.iter().map(|(name, value)| (name.as_slice(), value.as_slice())).collect();
            check_head(hit.status, &fields)?;
            hit
        } else {
            let check_network = |status, headers: &[(&[u8], &[u8])], merged: Option<&[(Vec<u8>, Vec<u8>)]>| {
                if !network_cookie_owner && let Some(access) = cookies {
                    let mut jar = access.jar.borrow_mut();
                    for (name, field) in headers {
                        if name.eq_ignore_ascii_case(b"set-cookie") && let Ok(line) = std::str::from_utf8(field) {
                            jar.set_from_resource(url, line, &access.context);
                        }
                    }
                }
                if let Some(merged) = merged {
                    let fields: Vec<_> = merged.iter().map(|(name, value)| (name.as_slice(), value.as_slice())).collect();
                    check_head(200, &fields)
                } else {
                    check_head(status, headers)
                }
            };
            let response = self.hop(url, actual, policy.transport_security, pool_key(request.credentials, privacy), stream, upload, cookie_policy.clone(),
                entry, &check_network).await;
            match (response, retry) {
                (Err(CorsResourceError::Network(FetchError::NetworkRole(crate::network_role::RequestError::Network(
                    crate::network_role::ERR_COOKIE_SNAPSHOT_CHANGED)))), Some(original)) =>
                    self.hop(url, original, policy.transport_security, pool_key(request.credentials, privacy), None, None, cookie_policy, None, check_network).await?,
                (response, _) => response?,
            }
        };
        let redirect_status = http1::redirect::is_redirect_status(response.status);
        let redirect = redirect_head(&response)?;
        let response = if cross_origin && mode == ResourceMode::NoCors {
            ResourceResponse::Opaque
        } else {
            let lines: Vec<_> = response.headers.iter().map(|(name, value)| (name.as_slice(), value.as_slice())).collect();
            let tainting = if cross_origin { cors::ResponseTainting::Cors(request.credentials) } else { cors::ResponseTainting::Basic };
            let headers = cors::filter_response_headers(tainting, &lines).into_iter()
                .map(|(name, value)| (name.to_vec(), value.to_vec())).collect();
            ResourceResponse::Readable(CorsResponse { status: response.status, headers, body: response.body })
        };
        Ok(ResourceHop { response, redirect, redirect_status, sent_referrer: referrer })
    }

    async fn hop(&self, url: &str, info: RequestInfo,
        transport_security: Option<&TransportSecurity>,
        pool_key: Option<ResourcePoolKey>,
        stream: Option<&ResponseStream>,
        upload: Option<&mut (dyn futures_io::AsyncRead + Send + Unpin)>,
        cookie_policy: Option<ResourceCookies>,
        entry: Option<CachedResource<'_>>,
        check_head: impl Fn(i32, &[(&[u8], &[u8])], Option<&[(Vec<u8>, Vec<u8>)]>) -> Result<HeadAction, CorsResourceError>,
    ) -> Result<NetworkResponse, CorsResourceError> {
        let rejection = RefCell::new(None);
        let gate = |status, headers: &[(&[u8], &[u8])]| {
            if let Some(state) = transport_security { state.authenticated_head(url, headers); }
            let merged = entry.as_ref().and_then(|entry| entry.revalidated_headers(status, headers));
            match check_head(status, headers, merged.as_deref()) {
                Ok(action) => action,
                Err(error) => { *rejection.borrow_mut() = Some(error); HeadAction::Reject }
            }
        };
        let capture = entry.is_some();
        let identity = RefCell::new(None);
        let encoded = RefCell::new(None);
        let result = match self {
            Self::Local { relay, counter, tls, sessions } => {
                let counter = Arc::clone(counter);
                let decide = |status, fields: &[(&[u8], &[u8])], _: &str, _: &str| gate(status, fields).into();
                let cdp = match stream {
                    Some(stream) => Cdp::stream_resource(stream.chunks.clone()),
                    None if capture => Cdp::recording_identity(),
                    None => Cdp::disabled(),
                };
                if capture { cdp.capture_cache_body(); }
                let result = match info.url.scheme() {
                    Scheme::Http => crate::http_request_through(*relay, counter, url, info, None, None, &NetLog::disabled(),
                        &cdp, crate::content_decoding::BodyMode::Document, Some(&decide)).await,
                    Scheme::Https => {
                        let pool = sessions.zip(pool_key.as_ref());
                        match upload {
                            Some(upload) => crate::https::https_streamed_resource(*relay, counter, url, &info, upload, tls, pool, &decide, &cdp).await,
                            None => crate::https::https_resource(*relay, counter, url, &info, tls, pool, &decide, &cdp).await,
                        }
                    }
                };
                identity.replace(cdp.take_response_identity());
                encoded.replace(cdp.take_encoded_body());
                result
            }
            Self::Process(process) => {
                let observe = |response: crate::network_role::TransportHead| {
                    let head = response.head;
                    let fields: Vec<_> = head.headers.iter().map(|(name, value)| (name.as_slice(), value.as_slice())).collect();
                    let action = gate(head.status, &fields);
                    if capture && matches!(action, HeadAction::Read) {
                        identity.replace(Some(ResponseIdentity { protocol: head.protocol, status_text: head.status_text,
                            chain: head.verified_chain, ct: None, tls: head.tls.map(|tls| (tls.version, tls.suite)) }));
                    }
                    Ok(action)
                };
                let mut fields = RequestFields::from_info(info, process.headers.as_ref());
                if capture && matches!(cookie_policy, Some(ResourceCookies::Include(_))) {
                    fields.expect_current_cookie_line();
                    fields.use_cookie_owner();
                }
                let response = match (stream, upload) {
                    (None, Some(upload)) => Box::pin(process.request_upload(url, fields, pool_key, cookie_policy, upload, observe)).await,
                    (Some(_), Some(_)) => return Err(CorsResourceError::InvalidRequest),
                    (Some(stream), None) => {
                        let parameters = RequestParameters::StreamedResource { fields, pool_key, cookie_policy };
                        Box::pin(process.request_with_body(url, parameters, None, |head| std::future::ready(observe(head)),
                            |bytes| stream.send(bytes))).await
                            .map_err(|failure| failure.error)
                    }
                    (None, None) => Box::pin(process.request(url, RequestParameters::Resource { fields, pool_key, cookie_policy,
                        capture_cache_body: capture }, observe)).await,
                };
                response.map(|completed| {
                    encoded.replace(completed.encoded_body);
                    completed.response
                }).map_err(FetchError::NetworkRole)
            }
        };
        match rejection.into_inner() {
            Some(error) => Err(error),
            None => result.map(|response| match entry {
                Some(entry) => entry.finish(response, encoded.into_inner(), identity.into_inner()),
                None => response,
            }).map_err(CorsResourceError::Network),
        }
    }
}

pub(crate) fn normalized_method(method: Method) -> Method {
    [Method::DELETE, Method::GET, Method::HEAD, Method::OPTIONS, Method::POST, Method::PUT].into_iter()
        .find(|known| known.as_str().eq_ignore_ascii_case(method.as_str())).unwrap_or(method)
}

fn redirect_head(response: &NetworkResponse) -> Result<Option<RedirectHead>, CorsResourceError> {
    if !http1::redirect::is_redirect_status(response.status) { return Ok(None); }
    let mut locations = response.headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case(b"location"));
    let Some((_, location)) = locations.next() else { return Ok(None); };
    if locations.next().is_some() {
        return Err(CorsResourceError::Network(FetchError::Redirect(crate::RedirectFailure::Invalid)));
    }
    if location.trim_ascii().is_empty() { return Ok(None); }
    let referrer_policy = response.headers.iter().rev().filter(|(name, _)| name.eq_ignore_ascii_case(b"referrer-policy"))
        .find_map(|(_, value)| fetch::referrer::from_header(value));
    Ok(Some(RedirectHead { status: response.status, location: location.clone(), referrer_policy }))
}

#[derive(Clone, Copy)]
enum AccessCheck {
    Preflight,
    Actual,
}

fn access_headers<'a>(headers: &[(&'a [u8], &'a [u8])], check: AccessCheck) -> Result<Vec<(&'a str, &'a str)>, CorsResourceError> {
    headers.iter().filter(|(name, _)| {
        name.eq_ignore_ascii_case(b"Access-Control-Allow-Origin") || name.eq_ignore_ascii_case(b"Access-Control-Allow-Credentials")
            || (matches!(check, AccessCheck::Preflight) && (name.eq_ignore_ascii_case(b"Access-Control-Allow-Methods")
                || name.eq_ignore_ascii_case(b"Access-Control-Allow-Headers") || name.eq_ignore_ascii_case(b"Access-Control-Max-Age")))
    })
        .map(|(name, value)| {
            let name = std::str::from_utf8(name).map_err(|_| CorsResourceError::InvalidResponseFields)?;
            let value = match std::str::from_utf8(value) {
                Ok(value) => value,
                Err(_) if name.eq_ignore_ascii_case("Access-Control-Max-Age") => "",
                Err(_) => return Err(CorsResourceError::InvalidResponseFields),
            };
            Ok((name, value))
        }).collect()
}

fn forbidden_method(value: &[u8]) -> bool {
    [b"CONNECT".as_slice(), b"TRACE", b"TRACK"].iter().any(|candidate| value.eq_ignore_ascii_case(candidate))
}

fn forbidden_header(name: &str, value: &[u8]) -> bool {
    if matches!(name, "x-http-method" | "x-http-method-override" | "x-method-override") {
        return value.split(|&byte| byte == b',').any(|method| forbidden_method(method.trim_ascii()));
    }
    name.starts_with("proxy-") || name.starts_with("sec-") || matches!(name,
        "accept-charset" | "accept-encoding" | "access-control-request-headers" | "access-control-request-method" |
        "connection" | "content-length" | "cookie" | "cookie2" | "date" | "dnt" | "expect" | "host" | "keep-alive" |
        "origin" | "referer" | "set-cookie" | "te" | "trailer" | "transfer-encoding" | "upgrade" | "via")
}

fn combined_headers(headers: &HeaderMap) -> Vec<(&str, Vec<u8>)> {
    headers.keys().map(|name| {
        let mut combined = Vec::new();
        for (index, value) in headers.get_all(name).iter().enumerate() {
            if index > 0 { combined.extend_from_slice(b", "); }
            combined.extend_from_slice(value.as_bytes().trim_ascii());
        }
        (name.as_str(), combined)
    }).collect()
}

fn unsafe_header_names<'a>(headers: &[(&'a str, Vec<u8>)]) -> Vec<&'a str> {
    let mut unsafe_names = Vec::new();
    let mut maybe_unsafe = Vec::new();
    let mut checked_bytes = 0usize;
    for &(name, ref value) in headers {
        if safelisted_value(name, value) {
            checked_bytes += value.len();
            maybe_unsafe.push(name);
        } else {
            unsafe_names.push(name);
        }
    }
    if checked_bytes > 1024 { unsafe_names.extend(maybe_unsafe); }
    unsafe_names.sort_unstable();
    unsafe_names
}

fn safelisted_value(name: &str, value: &[u8]) -> bool {
    if value.len() > 128 { return false; }
    let unsafe_byte = |byte: u8| (byte < b' ' && byte != b'\t') || byte == 0x7f || b"\"():<>?@[\\]{}".contains(&byte);
    match name {
        "accept" => !value.iter().copied().any(unsafe_byte),
        "accept-language" | "content-language" => value.iter().all(|byte| byte.is_ascii_alphanumeric() || b" *,-.;=".contains(byte)),
        "content-type" => !value.iter().copied().any(unsafe_byte) && std::str::from_utf8(value).is_ok_and(|value| {
            let essence = value.split(';').next().unwrap_or_default().trim_ascii();
            ["application/x-www-form-urlencoded", "multipart/form-data", "text/plain"].iter().any(|mime| essence.eq_ignore_ascii_case(mime))
        }),
        "range" => single_range(value),
        _ => false,
    }
}

fn single_range(value: &[u8]) -> bool {
    let Some((start, end)) = std::str::from_utf8(value).ok().and_then(|text| text.strip_prefix("bytes=")).and_then(|rest| rest.split_once('-')) else {
        return false;
    };
    if !start.bytes().all(|byte| byte.is_ascii_digit()) || !end.bytes().all(|byte| byte.is_ascii_digit()) { return false; }
    start.parse::<u64>().is_ok_and(|start| end.is_empty() || end.parse::<u64>().is_ok_and(|end| start <= end))
}

#[cfg(test)]
mod tests {
    use super::{combined_headers, unsafe_header_names};
    use http::{HeaderMap, HeaderValue};

    #[test]
    fn combines_repeated_headers_before_applying_the_safelist() {
        let mut headers = HeaderMap::new();
        let value = HeaderValue::from_str(&"a".repeat(64)).unwrap();
        headers.append("accept-language", value.clone());
        headers.append("accept-language", value);
        headers.insert("range", HeaderValue::from_static("bytes=10-"));
        let combined = combined_headers(&headers);
        assert_eq!(combined.iter().find(|(name, _)| *name == "accept-language").unwrap().1.len(), 130);
        assert_eq!(unsafe_header_names(&combined), ["accept-language"]);
        headers.insert("range", HeaderValue::from_static("bytes=-100"));
        assert_eq!(unsafe_header_names(&combined_headers(&headers)), ["accept-language", "range"]);
    }
}
