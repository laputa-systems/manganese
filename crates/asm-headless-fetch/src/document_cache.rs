use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::io;
use std::rc::{Rc, Weak};
use std::time::{SystemTime, UNIX_EPOCH};

use http1::client::PreparedRequest;
use http1::request::{CacheLoad, RequestInfo};
use http1::request_url::{RequestUrl, Scheme};
use http1::response_headers::HttpVersion;
use http_cache::cache::Cached;
use http_cache::chromium_metadata::{self, HttpsConnection, HttpsProtocol};
use crate::network_role::storage::cache::Disk;

use crate::content_decoding;
use crate::{Cdp, FetchError, NetworkResponse};

mod sparse;
pub(crate) const PROFILE_CACHE: &str = "Default/Cache/Cache_Data";
mod truncated;
pub(crate) mod resource;

pub(crate) struct RangeReply {
    pub(crate) response: NetworkResponse,
    pub(crate) identity: crate::cdp::ResponseIdentity,
    pub(crate) transferred: usize,
}

#[derive(Clone, Copy)]
pub(crate) enum RangeRead {
    Complete,
    Tail { limit: usize, refused: bool },
}

impl RangeRead {
    pub(crate) fn action(self, status: i32) -> crate::resource_fetch::HeadAction {
        use crate::resource_fetch::HeadAction;
        match self {
            Self::Tail { refused: true, .. } if status == 206 => HeadAction::ReadAvailable,
            Self::Tail { .. } | Self::Complete => HeadAction::Read,
        }
    }

    pub(crate) fn tail_limit(self) -> Option<usize> {
        match self {
            Self::Tail { limit, .. } => Some(limit),
            Self::Complete => None,
        }
    }
}

pub(crate) enum Repair {
    Sparse(sparse::Repair),
    Truncated(truncated::Resume),
}

impl Repair {
    pub(crate) async fn deliver<F, Fut>(self, base: &RequestInfo, cdp: &Cdp, fetch: F) -> Result<Option<NetworkResponse>, FetchError>
    where F: FnMut(RequestInfo, RangeRead) -> Fut, Fut: Future<Output = Result<RangeReply, FetchError>> {
        let result = match self {
            Self::Sparse(repair) => {
                let mut fetch = fetch;
                repair.deliver(base, cdp, |request| fetch(request, RangeRead::Complete)).await
            }
            Self::Truncated(resume) => resume.deliver(base, cdp, fetch).await,
        };
        if let Err(error) = &result && !matches!(error, FetchError::NetworkRole(crate::network_role::RequestError::Network(crate::network_role::ERR_COOKIE_SNAPSHOT_CHANGED))) {
            let code = error.net_error().unwrap_or(crate::cdp::ERR_FAILED);
            cdp.loading_failed(&crate::cdp::error_text(code), matches!(error, FetchError::Cancelled));
        }
        result
    }
}

const ENTRY_LOCK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);
const MAX_CACHE_BYTES: usize = 32 * 1024 * 1024;
const MAX_CACHE_ENTRIES: usize = 256;
pub(crate) const MAX_ENTRY_BYTES: usize = MAX_CACHE_BYTES / 8;

pub(crate) fn now() -> i64 {
    i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH).expect("the clock follows the Unix epoch").as_micros())
        .expect("the current time fits in signed microseconds")
}

#[derive(Debug)]
pub(crate) struct ResponseInfo {
    pub(crate) protocol: String,
    pub(crate) status_text: String,
    pub(crate) mime_type: String,
    pub(crate) chain: Option<Vec<Vec<u8>>>,
    pub(crate) ct: Option<tls_client::CtCompliance>,
    pub(crate) tls: Option<(u16, u16)>,
}

#[derive(Debug)]
pub(crate) struct Document {
    head: Rc<CachedHead>,
    body: Vec<u8>,
    encoded: Option<Rc<Vec<u8>>>,
    size: usize,
}

#[derive(Debug)]
struct CachedHead {
    policy: Cached,
    info: ResponseInfo,
}

impl CachedHead {
    fn publish(&self, mime: &str, cdp: &Cdp) {
        let info = &self.info;
        cdp.set_verified_chain(info.chain.as_deref());
        cdp.set_certificate_transparency(info.ct);
        let (version, suite) = info.tls.unzip();
        cdp.set_tls_parameters(version, suite);
        let stored = self.policy.headers();
        let fields = stored.header_lines();
        cdp.response_received_head(stored.response_code(), mime, &info.protocol, true, &info.status_text, &fields);
    }

    fn deliver(&self, body: Vec<u8>, cdp: &Cdp) -> NetworkResponse {
        let fields = self.policy.headers();
        cdp.body_finished(0, &fields.header_lines(), &body);
        NetworkResponse { status: fields.response_code(), headers: http_cache::headers::lines(fields), body }
    }
}

impl Document {
    async fn from_disk(disk: &Disk, key: &str, scheme: Scheme) -> Option<Self> {
        let streams = disk.read(key).ok()??;
        let (policy, security) = match scheme {
            Scheme::Http => (chromium_metadata::decode(&streams.metadata)?, None),
            Scheme::Https => {
                let (policy, security) = chromium_metadata::decode_https(&streams.metadata)?;
                crate::cdp::tls_security_names(security.connection.tls_version, security.connection.cipher_suite)?;
                (policy, Some(security))
            }
        };
        let headers = policy.headers();
        if headers.content_length().is_some_and(|len| len != streams.body.len() as i64) {
            return None;
        }
        let protocol = match (security.as_ref().map(|info| info.connection.protocol), headers.version()) {
            (Some(HttpsProtocol::H2), _) => "h2",
            (_, HttpVersion { major: 1, minor: 0 }) => "http/1.0",
            (_, HttpVersion { major: 1, minor: 1 }) => "http/1.1",
            _ => return None,
        };
        let status = headers.status_line().splitn(3, |&byte| byte == b' ').nth(2).unwrap_or_default();
        let tls = security.as_ref().map(|info| (info.connection.tls_version, info.connection.cipher_suite));
        let info = ResponseInfo {
            protocol: protocol.into(),
            status_text: String::from_utf8_lossy(status).into_owned(),
            mime_type: crate::mime_sniffing::declared_type(&headers.header_lines()),
            ct: tls.map(|_| tls_client::CtCompliance::DetailsNotAvailable),
            chain: security.map(|info| info.chain),
            tls,
        };
        let fields = headers.header_lines();
        let (body, encoded) = if headers.has_header(b"content-encoding") {
            let codings = content_decoding::codings(&fields);
            if codings.is_empty() || streams.body.is_empty() { return None; }
            let limit = MAX_ENTRY_BYTES.checked_sub(key.len() + streams.metadata.len() + streams.body.len())?;
            let body = content_decoding::decode_codings(&codings, streams.body.clone(), limit).await.ok()?;
            (body, Some(Rc::new(streams.body)))
        } else {
            (streams.body, None)
        };
        let size = body.len() + encoded.as_ref().map_or(0, |bytes| bytes.len()) + streams.metadata.len();
        Some(Self { head: Rc::new(CachedHead { policy, info }), body, encoded, size })
    }

    fn navigation_type(&self, cdp: &Cdp) -> String {
        let headers = self.head.policy.headers();
        cdp.stored_type(headers.response_code(), &headers.header_lines(), &self.body)
    }

    fn replayable(&self, cdp: &Cdp) -> bool {
        let headers = self.head.policy.headers();
        self.encoded.is_some() || !headers.has_header(b"content-encoding")
            || !crate::download::is_download(headers.response_code(), &headers.header_lines(), &self.navigation_type(cdp))
    }

    fn wire_body(&self) -> Vec<u8> { self.encoded.as_deref().unwrap_or(&self.body).clone() }

    fn serve(&self, cdp: &Cdp) -> NetworkResponse {
        cdp.set_empty_body(self.body.is_empty());
        self.head.publish(&self.navigation_type(cdp), cdp);
        let body = if cdp.consumes_download() {
            cdp.replay_download(self.wire_body());
            Vec::new()
        } else {
            self.body.clone()
        };
        self.head.deliver(body, cdp)
    }

    pub(crate) fn revalidate(&self, fields: &[(&[u8], &[u8])], cdp: &Cdp) -> Validated {
        let updated: Vec<_> = fields.iter().map(|(name, value)| (name.to_vec(), value.to_vec())).collect();
        let head = http_cache::headers::build(b"HTTP/1.1 304 Not Modified", &updated);
        let merged = http_cache::headers::update(self.head.policy.headers(), &head);
        let mut headers = http_cache::headers::lines(&merged);
        headers.retain(|(name, _)| !name.eq_ignore_ascii_case(b"set-cookie"));
        headers.extend(updated.into_iter().filter(|(name, _)| name.eq_ignore_ascii_case(b"set-cookie")));
        let lines: Vec<_> = headers.iter().map(|(n, v)| (n.as_slice(), v.as_slice())).collect();
        let mime = cdp.stored_type(merged.response_code(), &lines, &self.body);
        cdp.set_empty_body(self.body.is_empty());
        cdp.publish_response_head(merged.response_code(), &mime, &self.head.info.protocol, false, &self.head.info.status_text, &lines);
        if cdp.consumes_download() { cdp.replay_download(self.wire_body()); }
        let encoded = self.encoded.as_ref().filter(|_| {
            content_decoding::codings(&lines) == content_decoding::codings(&self.head.policy.headers().header_lines())
        }).cloned();
        Validated { response: NetworkResponse { status: merged.response_code(), headers, body: self.body.clone() }, encoded }
    }
}

pub(crate) struct Validated {
    pub(crate) response: NetworkResponse,
    encoded: Option<Rc<Vec<u8>>>,
}

struct Entry {
    key: String,
    document: Option<Rc<Document>>,
    flight: Weak<Flight>,
    headers_ready: smol::channel::Receiver<()>,
}

impl Entry {
    fn size(&self) -> usize { self.key.len() + self.document.as_ref().map_or(0, |document| document.size) }
}

type Slots = VecDeque<Rc<RefCell<Entry>>>;

fn evict(entries: &mut Slots) {
    let mut bytes: usize = entries.iter().map(|entry| entry.borrow().size()).sum();
    while bytes > MAX_CACHE_BYTES || entries.len() > MAX_CACHE_ENTRIES {
        let oldest = entries.pop_front().expect("a full cache contains entries");
        oldest.borrow().headers_ready.close();
        bytes -= oldest.borrow().size();
    }
}

pub(crate) struct DocumentCache {
    entries: RefCell<Slots>,
    disk: Option<Disk>,
    disk_generation: Cell<u64>,
    clear_generation: Cell<u64>,
}

impl DocumentCache {
    pub(crate) fn new(disk: Option<Disk>) -> Self {
        Self { entries: RefCell::new(VecDeque::new()), disk, disk_generation: Cell::new(0), clear_generation: Cell::new(0) }
    }

    pub(crate) fn clear(&self) -> io::Result<()> {
        for entry in self.entries.borrow_mut().drain(..) { entry.borrow().headers_ready.close(); }
        self.clear_generation.set(self.clear_generation.get().wrapping_add(1));
        self.disk_changed();
        self.disk.as_ref().map_or(Ok(()), Disk::clear)
    }

    pub(crate) fn has_disk(&self) -> bool { self.disk.is_some() }

    fn disk_changed(&self) { self.disk_generation.set(self.disk_generation.get().wrapping_add(1)); }

    fn pending_headers(&self, key: &str) -> Option<smol::channel::Receiver<()>> {
        self.entries.borrow().iter().find_map(|entry| {
            let entry = entry.borrow();
            (entry.key == key && !entry.headers_ready.is_closed()).then(|| entry.headers_ready.clone())
        })
    }

    async fn wait_for_headers(&self, key: &str) -> bool {
        while let Some(headers) = self.pending_headers(key) {
            let ready = smol::future::or(async { let _ = headers.recv().await; true },
                async { smol::Timer::after(ENTRY_LOCK_TIMEOUT).await; false }).await;
            if !ready { return false; }
        }
        true
    }
}

fn document_key(url: &str) -> Option<(String, Scheme)> {
    let request = RequestUrl::parse(url).ok()?;
    let scheme = request.scheme();
    let scheme_name = match scheme { Scheme::Http => "http", Scheme::Https => "https" };
    let destination = request.destination();
    let host = destination.host();
    let site_host = manganese_url::registrable_domain(host, manganese_url::RegistryPolicy::IncludePrivate).unwrap_or(host);
    let site_host = if site_host.contains(':') { format!("[{site_host}]") } else { site_host.into() };
    let site = format!("{scheme_name}://{site_host}");
    Some((partitioned_key(&site, url)?, scheme))
}

fn partitioned_key(site: &str, url: &str) -> Option<String> {
    let resource = http_cache::key::spec_for_request(url)?;
    Some(format!("1/0/_dk_{site} {site} {resource}"))
}

pub(crate) enum Lookup<'a> {
    Hit(NetworkResponse),
    Reading(SharedRead),
    Fetch(Option<Pending<'a>>),
    Repair(Repair),
}

pub(crate) struct Pending<'a>(PendingWrite, Option<crate::cdp::CachePublication<'a>>);

enum PendingWrite {
    Complete(PendingDocument),
    Sparse(sparse::Write),
}

struct PendingDocument {
    cache: Rc<DocumentCache>,
    slot: Rc<RefCell<Entry>>,
    flight: Rc<Flight>,
    scheme: Scheme,
}

pub(crate) async fn lookup<'a>(cache: Option<&Rc<DocumentCache>>, url: &str, info: &mut RequestInfo, request: &mut PreparedRequest, cdp: &'a Cdp) -> Lookup<'a> {
    let Some(cache) = cache else { return Lookup::Fetch(None); };
    let Some((key, scheme)) = document_key(url) else { return Lookup::Fetch(None); };
    if key.len() > MAX_ENTRY_BYTES { return Lookup::Fetch(None); }
    if [b"authorization".as_slice(), b"if-range", b"if-match", b"if-unmodified-since", b"if-none-match", b"if-modified-since"]
        .iter().any(|name| request.header(name).is_some()) { return Lookup::Fetch(None); }
    if let Some(value) = request.header(b"range") {
        if let Some(range) = http_cache::cache::ByteRange::parse(value) {
            return sparse::lookup(cache, key, scheme, range, info, request, cdp);
        }
        return Lookup::Fetch(None);
    }
    let normal = info.cache_load == CacheLoad::Normal;
    if normal && !cache.wait_for_headers(&key).await { return Lookup::Fetch(None); }
    let generation = cache.disk_generation.get();
    let mut disk_document = None;
    if info.cache_load != CacheLoad::BypassCache && let Some(disk) = &cache.disk {
        let in_memory = cache.entries.borrow().iter().any(|entry| {
            let live = Rc::strong_count(entry) > 1;
            let entry = entry.borrow();
            entry.key == key && (live || entry.document.is_some())
        });
        if !in_memory {
            disk_document = Document::from_disk(disk, &key, scheme).await.map(Rc::new);
            if normal && !cache.wait_for_headers(&key).await { return Lookup::Fetch(None); }
            if normal && disk_document.is_none() && generation == cache.disk_generation.get() {
                if let Some(lookup) = truncated::lookup(cache, &key, scheme, request)
                    .or_else(|| sparse::lookup_complete(cache, &key, scheme, request, cdp)) { return lookup; }
            }
        }
    }
    let request_time = now();
    let mut entries = cache.entries.borrow_mut();
    entries.retain(|entry| Rc::strong_count(entry) > 1 || entry.borrow().document.is_some());
    let existing = entries.iter().position(|entry| entry.borrow().key == key).and_then(|index| entries.remove(index));
    if normal && let Some(entry) = &existing
        && let Some(flight) = entry.borrow().flight.upgrade()
        && let Some(reader) = flight.join(request, request_time) {
        entries.push_back(Rc::clone(entry));
        return Lookup::Reading(reader);
    }
    let previous = if info.cache_load == CacheLoad::BypassCache {
        None
    } else if let Some(entry) = &existing {
        entry.borrow().document.clone()
    } else if cache.disk_generation.get() == generation {
        disk_document
    } else {
        None
    };
    let previous = previous.filter(|document| document.replayable(cdp));
    if let Some(stored) = &previous {
        if normal && stored.head.policy.fresh_for(|name| request.header(name), request_time) {
            let hit = stored.serve(cdp);
            let slot = existing.unwrap_or_else(|| {
                let (_, headers_ready) = smol::channel::bounded(1);
                Rc::new(RefCell::new(Entry { key, document: Some(Rc::clone(stored)), flight: Weak::new(), headers_ready }))
            });
            entries.push_back(slot);
            evict(&mut entries);
            return Lookup::Hit(hit);
        }
        let validators = stored.head.policy.validation_headers(|name| request.header(name));
        if !validators.lines().is_empty() {
            let original = info.caller_headers.len();
            info.caller_headers.extend_from_slice(validators.lines());
            if let Ok(conditional) = PreparedRequest::new(info) {
                *request = conditional;
                cdp.validate_document(Rc::clone(stored));
            } else {
                info.caller_headers.truncate(original);
            }
        }
    }
    let flight = cdp.cache_flight();
    if let Some(entry) = existing { entry.borrow().headers_ready.close(); }
    let headers_ready = flight.prepare(request, request_time);
    let slot = Rc::new(RefCell::new(Entry { key, document: previous, headers_ready, flight: Rc::downgrade(flight) }));
    entries.push_back(Rc::clone(&slot));
    evict(&mut entries);
    Lookup::Fetch(Some(Pending(PendingWrite::Complete(PendingDocument { cache: Rc::clone(cache), slot, flight: Rc::clone(flight), scheme }),
        cache.disk.as_ref().map(|_| cdp.defer_cache_publication()))))
}

impl Pending<'_> {
    pub(crate) fn writes_disk(&self) -> bool {
        matches!(&self.0, PendingWrite::Complete(document) if document.cache.disk.is_some())
    }

    pub(crate) fn finish(self, response: NetworkResponse, encoded: Option<Vec<u8>>, cdp: &Cdp) -> NetworkResponse {
        let response = match self.0 {
            PendingWrite::Complete(write) => write.finish(response, encoded, cdp),
            PendingWrite::Sparse(write) => write.finish(response, cdp.take_response_identity()),
        };
        if let Some(publication) = self.1 { publication.finish(); }
        response
    }

    pub(crate) fn store_truncated(self, body: Vec<u8>) {
        let PendingWrite::Complete(write) = self.0 else { return; };
        let PendingDocument { cache, slot, flight, scheme } = write;
        let (Some(disk), Some(head)) = (cache.disk.as_ref(), flight.head.borrow().clone()) else { return; };
        let Some(length) = truncated::entity_length(&head.policy) else { return; };
        if body.len() as u64 >= length || !cache.entries.borrow().iter().any(|entry| Rc::ptr_eq(entry, &slot)) { return; }
        let metadata = match scheme {
            Scheme::Http => chromium_metadata::encode_truncated(&head.policy),
            Scheme::Https => head.info.tls.and_then(|tls| https_connection(&head.info.protocol, tls)).zip(head.info.chain.as_deref())
                .and_then(|(connection, chain)| chromium_metadata::encode_truncated_https(&head.policy, connection, chain)),
        };
        if let Some(metadata) = metadata {
            let mut entry = slot.borrow_mut();
            cache.disk_changed();
            if disk.write(&entry.key, &metadata, &body).is_ok() { entry.document = None; }
        }
    }
}

impl PendingDocument {
    fn finish(self, response: NetworkResponse, encoded: Option<Vec<u8>>, cdp: &Cdp) -> NetworkResponse {
        let Self { cache, slot, flight, scheme } = self;
        let diverted = flight.diverted.take();
        let (response, stored) = match cdp.take_validated() {
            Some(validated) => {
                let body = validated.response.body.clone();
                (validated.response, Some((body, validated.encoded)))
            }
            None => {
                let stored = match diverted {
                    Diverted::No => Some((response.body.clone(), encoded.map(Rc::new))),
                    Diverted::Decoded { body, encoded } => Some((body, encoded.map(Rc::new))),
                    Diverted::Collecting(_) | Diverted::Unstorable => None,
                };
                (response, stored)
            }
        };
        let mut entries = cache.entries.borrow_mut();
        if !entries.iter().any(|entry| Rc::ptr_eq(entry, &slot)) { return response; }
        let mut entry = slot.borrow_mut();
        let head = flight.head.borrow().clone().filter(|_| response.status == 200);
        entry.document = head.zip(stored).filter(|(_, (body, _))| body.len() <= MAX_ENTRY_BYTES).and_then(|(head, (body, encoded))| {
            let info = &head.info;
            let certs = info.chain.iter().flatten().map(Vec::len).sum::<usize>();
            let size = body.len() + head.policy.metadata_length() + certs
                + info.status_text.len() + info.mime_type.len() + info.protocol.len();
            if size + entry.key.len() > MAX_ENTRY_BYTES { return None; }
            let encoded = encoded.filter(|bytes| size + bytes.len() + entry.key.len() <= MAX_ENTRY_BYTES);
            let size = size + encoded.as_ref().map_or(0, |bytes| bytes.len());
            Some(Rc::new(Document { head, body, encoded, size }))
        });
        if let Some(disk) = &cache.disk {
            cache.disk_changed();
            let written = entry.document.as_ref().is_some_and(|document| {
                let policy = &document.head.policy;
                let body = if policy.headers().has_header(b"content-encoding") {
                    let Some(encoded) = &document.encoded else { return false; };
                    if policy.headers().content_length().is_some_and(|length| length != encoded.len() as i64) { return false; }
                    encoded.as_slice()
                } else { &document.body };
                document.head.disk_metadata(scheme).is_some_and(|metadata| disk.write(&entry.key, &metadata, body).is_ok())
            });
            if !written { let _ = disk.doom(&entry.key); }
        }
        drop(entry);
        evict(&mut entries);
        response
    }
}


impl CachedHead {
    fn disk_metadata(&self, scheme: Scheme) -> Option<Vec<u8>> {
        if scheme == Scheme::Http { return chromium_metadata::encode(&self.policy); }
        let connection = https_connection(&self.info.protocol, self.info.tls?)?;
        chromium_metadata::encode_https(&self.policy, connection, self.info.chain.as_deref()?)
    }

    fn new(info: ResponseInfo, fields: &[(&[u8], &[u8])], request: &PreparedRequest, request_time: i64) -> Option<Self> {
        let version = match info.protocol.as_str() {
            "h2" => "HTTP/2.0", "http/1.1" => "HTTP/1.1", "http/1.0" => "HTTP/1.0", _ => return None,
        };
        let status = format!("{version} 200 {}", info.status_text);
        let lines = fields.iter().map(|(name, value)| (name.to_vec(), value.to_vec())).collect::<Vec<_>>();
        let headers = http_cache::headers::build(status.as_bytes(), &lines);
        let policy = Cached::complete_get(&headers, |name| request.header(name), request_time, now())?;
        Some(Self { policy, info })
    }
}

fn https_connection(protocol: &str, (tls_version, cipher_suite): (u16, u16)) -> Option<HttpsConnection> {
    let protocol = match protocol {
        "http/1.0" => HttpsProtocol::Http10,
        "http/1.1" => HttpsProtocol::Http11,
        "h2" => HttpsProtocol::H2,
        _ => return None,
    };
    Some(HttpsConnection { protocol, tls_version, cipher_suite })
}

type SharedBody = Result<Rc<Vec<u8>>, i32>;

#[derive(Debug, Default)]
pub(crate) struct Flight {
    task: std::cell::OnceCell<Weak<smol::Task<()>>>,
    request: RefCell<Option<(PreparedRequest, i64, smol::channel::Sender<()>)>>,
    head: RefCell<Option<Rc<CachedHead>>>,
    readers: RefCell<Vec<smol::channel::Sender<SharedBody>>>,
    diverted: RefCell<Diverted>,
}

#[derive(Debug, Default)]
enum Diverted {
    #[default]
    No,
    Collecting(Vec<u8>),
    Decoded { body: Vec<u8>, encoded: Option<Vec<u8>> },
    Unstorable,
}

impl Flight {
    pub(crate) fn bind(&self, task: &Rc<smol::Task<()>>) { self.task.set(Rc::downgrade(task)).expect("one transport owns the request"); }

    fn prepare(&self, request: &PreparedRequest, time: i64) -> smol::channel::Receiver<()> {
        let (ready, headers) = smol::channel::bounded(1);
        self.request.replace(Some((request.clone(), time, ready)));
        headers
    }

    pub(crate) fn unavailable(&self) { self.request.take(); }

    pub(crate) fn divert(&self) { self.diverted.replace(Diverted::Collecting(Vec::new())); }

    pub(crate) fn collect(&self, chunk: &[u8]) -> bool {
        let mut diverted = self.diverted.borrow_mut();
        let Diverted::Collecting(body) = &mut *diverted else {
            return !matches!(*diverted, Diverted::Unstorable);
        };
        if chunk.len() > MAX_ENTRY_BYTES - body.len() {
            *diverted = Diverted::Unstorable;
            return false;
        }
        body.extend_from_slice(chunk);
        true
    }

    pub(crate) fn take_prefix(&self) -> Option<Vec<u8>> {
        match self.diverted.take() {
            Diverted::Collecting(body) if !body.is_empty() => Some(body),
            _ => None,
        }
    }

    pub(crate) async fn decode_diverted(&self) {
        let wire = match &mut *self.diverted.borrow_mut() {
            Diverted::Collecting(body) => std::mem::take(body),
            _ => return,
        };
        let codings = self.head.borrow().as_ref().map(|head| content_decoding::codings(&head.policy.headers().header_lines()));
        let diverted = match codings {
            None => Diverted::Unstorable,
            Some(codings) if codings.is_empty() => Diverted::Decoded { body: wire, encoded: None },
            Some(codings) => match content_decoding::decode_codings(&codings, wire.clone(), MAX_ENTRY_BYTES).await {
                Ok(body) => Diverted::Decoded { body, encoded: Some(wire) },
                Err(_) => Diverted::Unstorable,
            },
        };
        self.diverted.replace(diverted);
    }

    pub(crate) fn response(&self, info: ResponseInfo, fields: &[(&[u8], &[u8])]) {
        if let Some((request, time, _ready)) = self.request.take() {
            self.head.replace(CachedHead::new(info, fields, &request, time).map(Rc::new));
        }
    }

    fn join(&self, request: &PreparedRequest, time: i64) -> Option<SharedRead> {
        if !matches!(*self.diverted.borrow(), Diverted::No) { return None; }
        let head = self.head.borrow().clone()?;
        if !head.policy.fresh_for(|name| request.header(name), time) { return None; }
        let task = self.task.get()?.upgrade()?;
        let (send, body) = smol::channel::bounded(1);
        let mut readers = self.readers.borrow_mut();
        readers.retain(|reader| !reader.is_closed());
        readers.push(send);
        Some(SharedRead { head, body, _task: task })
    }

    pub(crate) fn finish(&self, result: &Result<NetworkResponse, FetchError>) {
        self.unavailable();
        self.head.take();
        let readers = self.readers.take();
        if readers.is_empty() { return; }
        let body = result.as_ref().map(|response| Rc::new(response.body.clone()))
            .map_err(|err| err.net_error().unwrap_or(crate::cdp::ERR_FAILED));
        for reader in readers { let _ = reader.try_send(body.clone()); }
    }
}

pub(crate) struct SharedRead {
    head: Rc<CachedHead>,
    body: smol::channel::Receiver<SharedBody>,
    _task: Rc<smol::Task<()>>,
}

impl SharedRead {
    pub(crate) async fn receive(self, cdp: &Cdp) -> Result<NetworkResponse, FetchError> {
        self.head.publish(&self.head.info.mime_type, cdp);
        match self.body.recv().await.unwrap_or(Err(crate::cdp::ERR_ABORTED)) {
            Ok(body) => Ok(self.head.deliver(Rc::unwrap_or_clone(body), cdp)),
            Err(code) => {
                cdp.loading_failed(&crate::cdp::error_text(code), code == crate::cdp::ERR_ABORTED);
                Err(FetchError::SharedDocument(code))
            }
        }
    }
}
