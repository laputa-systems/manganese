use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::Future;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use http1::client::PreparedRequest;
use http1::request::CacheLoad;
use http_cache::cache::Cached;

use crate::{Cdp, FetchError, NetworkResponse};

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

struct Document {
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
}

struct Entry {
    key: String,
    document: Option<Document>,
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
    pub(crate) async fn fetch(
        &self, url: &str, load: CacheLoad, request: &PreparedRequest, cdp: &Cdp,
        network: impl Future<Output = Result<NetworkResponse, FetchError>>,
    ) -> Result<NetworkResponse, FetchError> {
        let Some(key) = http_cache::key::cache_key(url, http_cache::cache::load_flags::NORMAL) else { return network.await; };
        if key.len() > MAX_CACHE_BYTES / 8 { return network.await; }
        let request_time = now();
        let slot = {
            let mut entries = self.entries.borrow_mut();
            entries.retain(|entry| Rc::strong_count(entry) > 1 || entry.borrow().document.is_some());
            if let Some(index) = entries.iter().position(|entry| entry.borrow().key == key) {
                let entry = entries.remove(index).expect("the cache entry exists");
                let hit = entry.borrow().document.as_ref()
                    .filter(|stored| load == CacheLoad::Normal && stored.policy.fresh_for(|name| request.header(name), request_time))
                    .map(|stored| stored.serve(cdp));
                if let Some(hit) = hit { entries.push_back(entry); return Ok(hit); }
            }
            let slot = Rc::new(RefCell::new(Entry { key, document: None }));
            entries.push_back(Rc::clone(&slot));
            evict(&mut entries);
            slot
        };
        let response = network.await?;
        if response.status != 200 || response.body.len() > MAX_CACHE_BYTES / 8 { return Ok(response); }
        let Some(info) = cdp.take_cache_response() else { return Ok(response); };
        let fields = http_cache::headers::build(b"HTTP/1.1 200 OK", &response.headers);
        let Some(policy) = Cached::complete_get(&fields, |name| request.header(name), request_time, info.response_time) else { return Ok(response); };
        let certs = info.chain.iter().flatten().map(Vec::len).sum::<usize>();
        let size = response.body.len() + policy.metadata_length() + certs
            + info.status_text.len() + info.mime_type.len() + info.protocol.len();
        if size + slot.borrow().key.len() > MAX_CACHE_BYTES / 8 { return Ok(response); }
        let mut entries = self.entries.borrow_mut();
        if !entries.iter().any(|entry| Rc::ptr_eq(entry, &slot)) { return Ok(response); }
        slot.borrow_mut().document = Some(Document { policy, info, body: response.body.clone(), size });
        evict(&mut entries);
        Ok(response)
    }
}
