use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use http1::client::PreparedRequest;
use http1::request::{CacheLoad, RequestInfo};
use http_cache::cache::Cached;

use crate::{Cdp, NetworkResponse};

const MAX_CACHE_BYTES: usize = 32 * 1024 * 1024;
const MAX_CACHE_ENTRIES: usize = 256;

pub(crate) fn now() -> i64 {
    i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH).expect("the clock follows the Unix epoch").as_micros())
        .expect("the current time fits in signed microseconds")
}

#[derive(Debug)]
pub(crate) struct ResponseInfo {
    pub(crate) protocol: String,
    pub(crate) status_text: String,
    pub(crate) mime_type: String,
    pub(crate) response_time: i64,
    pub(crate) chain: Option<Vec<Vec<u8>>>,
    pub(crate) ct: Option<tls_client::CtCompliance>,
    pub(crate) tls: Option<(u16, u16)>,
}

#[derive(Debug)]
pub(crate) struct Document {
    policy: Cached,
    info: ResponseInfo,
    body: Vec<u8>,
    size: usize,
}

impl Document {
    fn serve(&self, cdp: &Cdp) -> NetworkResponse {
        let info = &self.info;
        cdp.set_verified_chain(info.chain.as_deref());
        cdp.set_certificate_transparency(info.ct);
        let (version, suite) = info.tls.unzip();
        cdp.set_tls_parameters(version, suite);
        let stored = self.policy.headers();
        let fields = stored.header_lines();
        cdp.response_received_head(stored.response_code(), &info.mime_type, &info.protocol, true, &info.status_text, &fields);
        cdp.body_finished(0, &fields, &self.body);
        NetworkResponse { status: stored.response_code(), headers: http_cache::headers::lines(stored), body: self.body.clone() }
    }

    pub(crate) fn revalidate(&self, fields: &[(&[u8], &[u8])], cdp: &Cdp) -> NetworkResponse {
        let updated: Vec<_> = fields.iter().map(|(name, value)| (name.to_vec(), value.to_vec())).collect();
        let head = http_cache::headers::build(b"HTTP/1.1 304 Not Modified", &updated);
        let merged = http_cache::headers::update(self.policy.headers(), &head);
        let mut headers = http_cache::headers::lines(&merged);
        headers.retain(|(name, _)| !name.eq_ignore_ascii_case(b"set-cookie"));
        headers.extend(updated.into_iter().filter(|(name, _)| name.eq_ignore_ascii_case(b"set-cookie")));
        let lines: Vec<_> = headers.iter().map(|(n, v)| (n.as_slice(), v.as_slice())).collect();
        let mime = crate::cdp::media_type(&merged.normalized_header(b"content-type").unwrap_or_default());
        cdp.publish_response_head(merged.response_code(), &mime, &self.info.protocol, false, &self.info.status_text, &lines);
        NetworkResponse { status: merged.response_code(), headers, body: self.body.clone() }
    }
}

struct Entry {
    key: String,
    document: Option<Rc<Document>>,
}

impl Entry {
    fn size(&self) -> usize { self.key.len() + self.document.as_ref().map_or(0, |document| document.size) }
}

type Slots = VecDeque<Rc<RefCell<Entry>>>;

fn evict(entries: &mut Slots) {
    let mut bytes: usize = entries.iter().map(|entry| entry.borrow().size()).sum();
    while bytes > MAX_CACHE_BYTES || entries.len() > MAX_CACHE_ENTRIES {
        let oldest = entries.pop_front().expect("a full cache contains entries");
        bytes -= oldest.borrow().size();
    }
}

#[derive(Default)]
pub(crate) struct DocumentCache {
    entries: RefCell<Slots>,
}

impl DocumentCache {
    pub(crate) fn clear(&self) { self.entries.borrow_mut().clear(); }
}

pub(crate) enum Lookup {
    Hit(NetworkResponse),
    Fetch(Option<Pending>),
}

pub(crate) struct Pending {
    cache: Rc<DocumentCache>,
    slot: Rc<RefCell<Entry>>,
    request_time: i64,
}

pub(crate) fn lookup(cache: Option<&Rc<DocumentCache>>, url: &str, info: &mut RequestInfo, request: &mut PreparedRequest, cdp: &Cdp) -> Lookup {
    let Some(cache) = cache else { return Lookup::Fetch(None); };
    let Some(key) = http_cache::key::cache_key(url, http_cache::cache::load_flags::NORMAL) else { return Lookup::Fetch(None); };
    if key.len() > MAX_CACHE_BYTES / 8 { return Lookup::Fetch(None); }
    let request_time = now();
    let mut entries = cache.entries.borrow_mut();
    entries.retain(|entry| Rc::strong_count(entry) > 1 || entry.borrow().document.is_some());
    let existing = entries.iter().position(|entry| entry.borrow().key == key)
        .and_then(|index| entries.remove(index));
    let previous = existing.as_ref().and_then(|entry| entry.borrow().document.clone())
        .filter(|_| info.cache_load != CacheLoad::BypassCache);
    if let Some(stored) = &previous {
        if info.cache_load == CacheLoad::Normal && stored.policy.fresh_for(|name| request.header(name), request_time) {
            let hit = stored.serve(cdp);
            entries.push_back(existing.expect("a stored representation has an entry"));
            return Lookup::Hit(hit);
        }
        let validators = stored.policy.validation_headers(|name| request.header(name));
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
    let slot = Rc::new(RefCell::new(Entry { key, document: previous }));
    entries.push_back(Rc::clone(&slot));
    evict(&mut entries);
    Lookup::Fetch(Some(Pending { cache: Rc::clone(cache), slot, request_time }))
}

impl Pending {
    pub(crate) fn finish(self, response: NetworkResponse, request: &PreparedRequest, cdp: &Cdp) -> NetworkResponse {
        let response = cdp.take_validated().unwrap_or(response);
        let Self { cache, slot, request_time } = self;
        slot.borrow_mut().document.take();
        if response.status != 200 || response.body.len() > MAX_CACHE_BYTES / 8 { return response; }
        let fields: Vec<_> = response.headers.iter().map(|(n, v)| (n.as_slice(), v.as_slice())).collect();
        let Some(info) = cdp.take_cache_response() else { return response; };
        if crate::download::is_download(response.status, &fields, &info.mime_type) { return response; }
        let version = match info.protocol.as_str() {
            "h2" => "HTTP/2.0", "http/1.1" => "HTTP/1.1", "http/1.0" => "HTTP/1.0", _ => return response,
        };
        let status = format!("{version} {} {}", response.status, info.status_text);
        let fields = http_cache::headers::build(status.as_bytes(), &response.headers);
        let Some(policy) = Cached::complete_get(&fields, |name| request.header(name), request_time, info.response_time) else { return response; };
        let certs = info.chain.iter().flatten().map(Vec::len).sum::<usize>();
        let size = response.body.len() + policy.metadata_length() + certs
            + info.status_text.len() + info.mime_type.len() + info.protocol.len();
        if size + slot.borrow().key.len() > MAX_CACHE_BYTES / 8 { return response; }
        let mut entries = cache.entries.borrow_mut();
        if !entries.iter().any(|entry| Rc::ptr_eq(entry, &slot)) { return response; }
        slot.borrow_mut().document = Some(Rc::new(Document { policy, info, body: response.body.clone(), size }));
        evict(&mut entries);
        response
    }
}
