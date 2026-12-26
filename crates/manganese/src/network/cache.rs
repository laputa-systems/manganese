use std::collections::VecDeque;
use std::io;
use std::rc::{Rc, Weak};
use std::time::{SystemTime, UNIX_EPOCH};

use http1::client::PreparedRequest;
use http1::request::CacheLoad;
use http1::response_headers::HttpResponseHeaders;
use http1::request_url::RequestUrl;
use http_cache::cache::Cached;
use http_cache::headers;

use super::{Kind, Request, Response, transport};

const MAX_BYTES: usize = 32 << 20;
const MAX_ENTRIES: usize = 128;
const MAX_VARY: usize = 16;
const MAX_FIELDS: usize = 256;

#[derive(Default, Clone, PartialEq, Eq)]
pub(super) struct Validators {
    etag: Vec<u8>,
    modified: Vec<u8>,
}

impl Validators {
    pub(super) const MAX_ETAG: usize = 4096;
    pub(super) const MAX_MODIFIED: usize = 128;

    pub(super) fn new(etag: &[u8], modified: &[u8]) -> Option<Self> {
        if !etag.is_empty() {
            let opaque = etag.strip_prefix(b"W/").unwrap_or(etag).strip_prefix(b"\"")?.strip_suffix(b"\"")?;
            if etag.len() > Self::MAX_ETAG || !opaque.iter().all(|b| matches!(b, 0x21 | 0x23..=0x7e | 0x80..=0xff)) {
                return None;
            }
        }
        if !modified.is_empty() && (modified.len() > Self::MAX_MODIFIED
            || !modified.iter().all(|b| (32..=126).contains(b)) || headers::parse_http_date(modified).is_none()) {
            return None;
        }
        Some(Self { etag: etag.to_vec(), modified: modified.to_vec() })
    }

    fn stored(head: &HttpResponseHeaders) -> Option<Self> {
        if head.enumerate_header(b"etag").nth(1).is_some()
            || head.enumerate_header(b"last-modified").nth(1).is_some() {
            return None;
        }
        let (etag, modified) = headers::validators(head);
        let validators = Self::new(etag.as_deref().unwrap_or_default(), modified.as_deref().unwrap_or_default())?;
        validators.present().then_some(validators)
    }

    pub(super) fn fields(&self) -> [(&'static [u8], &[u8]); 2] {
        [(b"If-None-Match", &self.etag), (b"If-Modified-Since", &self.modified)]
    }

    pub(super) fn present(&self) -> bool { !self.etag.is_empty() || !self.modified.is_empty() }

    fn agrees(&self, returned: &Self) -> bool {
        if !returned.etag.is_empty() && returned.etag != self.etag { return false; }
        if !returned.modified.is_empty() && returned.modified != self.modified { return false; }
        returned.present()
    }
}

#[derive(Default)]
pub(super) struct Cache {
    entries: VecDeque<Entry>,
    bytes: usize,
    pending: Vec<Weak<Key>>,
}

#[derive(PartialEq, Eq)]
struct Key {
    kind: Kind,
    url: String,
}

struct Entry {
    key: Rc<Key>,
    cookie: Vec<u8>,
    policy: Cached,
    requested: i64,
    received: i64,
    body: Vec<u8>,
    certificates: Vec<Vec<u8>>,
    charge: usize,
}

pub(super) enum Lookup { Hit(Response), Miss(Write) }

pub(super) struct Write {
    key: Rc<Key>,
    prepared: PreparedRequest,
    previous: Weak<Key>,
    requested: i64,
}

pub(super) fn now() -> io::Result<i64> {
    let time = SystemTime::now().duration_since(UNIX_EPOCH).map_err(io::Error::other)?;
    i64::try_from(time.as_micros()).map_err(io::Error::other)
}

impl Entry {
    fn response(&self, now: i64) -> Response {
        let stored = self.policy.headers();
        let seconds = headers::current_age(stored, self.requested, self.received, now) / 1_000_000;
        let mut fields = headers::lines(stored);
        headers::set_header(&mut fields, b"age", seconds.to_string().as_bytes());
        Response {
            head: headers::build(stored.status_line(), &fields),
            encoded_len: 0,
            body: self.body.clone(),
            certificates: self.certificates.clone(),
        }
    }
}

impl Cache {
    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.pending.clear();
        self.bytes = 0;
    }

    pub(super) fn lookup(&mut self, request: &mut Request, url: &RequestUrl, requested: i64) -> io::Result<Lookup> {
        let key = Key {
            kind: request.kind,
            url: http_cache::key::spec_for_request(&request.url).ok_or(io::ErrorKind::InvalidInput)?,
        };
        let prepared = PreparedRequest::new(&transport::prepare(request.clone(), url.clone()))
            .map_err(|_| io::ErrorKind::InvalidInput)?;
        let mut previous = Weak::new();
        if request.cache_load != CacheLoad::BypassCache
            && let Some(index) = self.entries.iter().position(|entry| *entry.key == key) {
            let entry = &self.entries[index];
            if requested >= entry.received && prepared.header(b"cookie").unwrap_or_default() == entry.cookie
                && entry.policy.matches_vary(|name| prepared.header(name)) {
                if request.cache_load == CacheLoad::Normal
                    && entry.policy.fresh_for(|name| prepared.header(name), requested) {
                    let hit = entry.response(requested);
                    let entry = self.entries.remove(index).expect("just located a cache entry");
                    self.entries.push_back(entry);
                    return Ok(Lookup::Hit(hit));
                }
                if let Some(validators) = Validators::stored(entry.policy.headers()) {
                    request.validators = validators;
                    previous = Rc::downgrade(&entry.key);
                }
            }
        }
        self.pending.retain(|token| token.upgrade().is_some_and(|current| *current != key));
        let key = Rc::new(key);
        self.pending.push(Rc::downgrade(&key));
        Ok(Lookup::Miss(Write { key, previous, prepared, requested }))
    }

    pub(super) fn validated(&self, write: &Write, response: Response) -> Option<Response> {
        let previous = write.previous.upgrade()?;
        let entry = self.entries.iter().find(|e| Rc::ptr_eq(&e.key, &previous))?;
        let stored = entry.policy.headers();
        if response.head.header_lines().len() > MAX_FIELDS
            || !Validators::stored(stored)?.agrees(&Validators::stored(&response.head)?) {
            return None;
        }
        let head = headers::update(stored, &response.head);
        let size = head.header_lines().iter().map(|(name, value)| name.len() + value.len() + 3).sum::<usize>();
        if size + head.status_line().len() + 2 > super::wire::HEAD { return None; }
        Some(Response { head, body: entry.body.clone(), ..response })
    }

    fn remove(&mut self, index: usize) {
        let entry = self.entries.remove(index).expect("an occupied cache slot");
        self.bytes -= entry.charge;
    }

    pub(super) fn finish(&mut self, write: Write, response: &Response, received: i64) {
        let Write { key, prepared, requested, .. } = write;
        let token = Rc::downgrade(&key);
        let Some(index) = self.pending.iter().position(|pending| pending.ptr_eq(&token)) else { return; };
        self.pending.swap_remove(index);
        if let Some(index) = self.entries.iter().position(|entry| entry.key == key) {
            self.remove(index);
        }
        let head = &response.head;
        if received < requested || head.header_lines().len() > MAX_FIELDS ||
            head.enumerate_header(b"cache-control").nth(MAX_FIELDS).is_some() ||
            head.enumerate_header(b"cache-control").any(|field| {
                field.iter().position(|b| *b == b'=').is_some_and(|i| field[..i].trim_ascii().eq_ignore_ascii_case(b"no-cache"))
            }) ||
            head.enumerate_header(b"vary").nth(MAX_VARY).is_some() ||
            head.enumerate_header(b"vary").any(|name| {
                !http1::http_util::is_valid_header_name(name) || name.eq_ignore_ascii_case(b"connection")
                    || name.eq_ignore_ascii_case(b"priority") || name.eq_ignore_ascii_case(b"if-none-match")
                    || name.eq_ignore_ascii_case(b"if-modified-since")
            }) {
            return;
        }
        let Some(policy) = Cached::complete_get(head, |name| prepared.header(name), requested, received) else {
            return;
        };
        if !policy.matches_vary(|name| prepared.header(name)) ||
            (!policy.fresh_for(|name| prepared.header(name), received) && Validators::stored(head).is_none()) {
            return;
        }
        let cookie = prepared.header(b"cookie").unwrap_or_default();
        let charge = response.body.len() + policy.metadata_length() + cookie.len() + key.url.len()
            + response.certificates.iter().map(Vec::len).sum::<usize>();
        if charge > MAX_BYTES { return; }
        while self.entries.len() >= MAX_ENTRIES || self.bytes + charge > MAX_BYTES {
            self.remove(0);
        }
        self.bytes += charge;
        self.entries.push_back(Entry {
            key, policy, requested, received, charge, cookie: cookie.to_vec(),
            body: response.body.clone(), certificates: response.certificates.clone(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> Request {
        Request { kind: Kind::Xhr, agent: Default::default(), url: "https://example.test/menu?q=1".into(),
            referer: "https://example.test/".into(), cookie: String::new(),
            cache_load: CacheLoad::Normal, validators: Validators::default() }
    }

    fn response(headers: &str, text: &str) -> Response {
        let fields = format!("HTTP/2.0 200 OK\r\nContent-Type: text/plain\r\n{headers}\r\n\r\n");
        Response {
            head: HttpResponseHeaders::try_to_create(fields.as_bytes()).unwrap(),
            encoded_len: text.len(), body: text.as_bytes().to_vec(), certificates: vec![vec![7; 64]],
        }
    }

    fn lookup(cache: &mut Cache, request: &Request, t: i64) -> Lookup {
        let url = RequestUrl::parse(&request.url).unwrap();
        cache.lookup(&mut request.clone(), &url, t).unwrap()
    }

    fn miss(cache: &mut Cache, request: &Request, t: i64) -> Write {
        let Lookup::Miss(write) = lookup(cache, request, t) else { panic!("unexpected cache hit") };
        write
    }

    fn hit(cache: &mut Cache, request: &Request, t: i64) -> Response {
        let Lookup::Hit(value) = lookup(cache, request, t) else { panic!("unexpected cache miss") };
        value
    }

    #[test]
    fn vary_matches_the_agent_and_language_sent_by_the_worker() {
        let mut cache = Cache::default();
        let mut req = request();
        req.agent = crate::network::AgentHeaders::new("Example/1", "fr,en;q=0.9").unwrap();
        let write = miss(&mut cache, &req, 0);
        let fields = "Cache-Control: max-age=100\r\nVary: User-Agent, Accept-Language";
        cache.finish(write, &response(fields, "salut"), 1_000_000);
        for (agent, language) in [("Example/1", "fr"), ("Example/2", "fr,en;q=0.9"), ("", "")] {
            let mut other = req.clone();
            other.agent = crate::network::AgentHeaders::new(agent, language).unwrap();
            drop(miss(&mut cache, &other, 2_000_000));
        }
        assert_eq!(hit(&mut cache, &req, 3_000_000).body, b"salut");
    }

    #[test]
    fn reuse_preserves_the_chain_and_expiry_and_strips_cookie_effects() {
        let mut cache = Cache::default();
        let mut req = request();
        let write = miss(&mut cache, &req, 0);
        let fields = "Cache-Control: private, max-age=10\r\nAge: 2\r\nSet-Cookie: auth=one\r\nVary: Referer";
        cache.finish(write, &response(fields, "tea"), 1_000_000);
        req.url.push_str("#fragment");
        let replay = hit(&mut cache, &req, 5_500_000);
        assert_eq!(replay.body, b"tea");
        assert_eq!(replay.encoded_len, 0);
        assert_eq!(replay.certificates, vec![vec![7; 64]]);
        assert_eq!(replay.head.version().major, 2);
        assert_eq!(replay.head.normalized_header(b"Age").unwrap(), b"7");
        assert!(!replay.head.has_header(b"Set-Cookie"));
        let mut changed = req.clone();
        changed.referer.push_str("other");
        drop(miss(&mut cache, &changed, 6_000_000));
        changed = req.clone();
        changed.cookie = "user=another".into();
        drop(miss(&mut cache, &changed, 6_000_000));
        changed = req.clone();
        changed.kind = Kind::Script;
        drop(miss(&mut cache, &changed, 6_000_000));
        assert_eq!(hit(&mut cache, &req, 7_999_999).body, b"tea");
        drop(miss(&mut cache, &req, 8_000_000));
        drop(miss(&mut cache, &req, 500_000));
    }

    #[test]
    fn stale_uncacheable_and_oversized_vary_sets_evict_the_previous_copy() {
        let mut cache = Cache::default();
        let mut req = request();
        for fields in [
            "Cache-Control: no-store, max-age=300".to_owned(),
            "Cache-Control: no-cache, max-age=300".to_owned(),
            "Cache-Control: max-age=0".to_owned(),
            "Cache-Control: max-age=0, no-cache=\"Set-Cookie\"\r\nETag: \"stale\"".to_owned(),
            "Cache-Control: max-age=0\r\nCache-Control: private, No-Cache = \"Vary,Age\"\r\nETag: \"v\"".to_owned(),
            "Cache-Control: max-age=90, No-Cache=\"Vary,Authorization\"\r\nVary: Referer".to_owned(),
            "Cache-Control: max-age=90\r\nAge: 99999999999999999999999999".to_owned(),
            format!("Cache-Control: max-age=90\r\n{}", "X-Test: ok\r\n".repeat(MAX_FIELDS)),
            "Cache-Control: max-age=300\r\nVary: *".to_owned(),
            "Cache-Control: max-age=300\r\nVary: Connection".to_owned(),
            "Cache-Control: max-age=300\r\nVary: PrIoRiTy".to_owned(),
            "Cache-Control: max-age=300\r\nVary: Invalid Field".to_owned(),
            format!("Cache-Control: max-age=300\r\nVary: {}x", "Cookie, ".repeat(MAX_VARY)),
        ] {
            let fresh = miss(&mut cache, &req, 1);
            cache.finish(fresh, &response("Cache-Control: max-age=300", "fresh"), 2);
            req.cache_load = CacheLoad::BypassCache;
            let replacement = miss(&mut cache, &req, 3);
            cache.finish(replacement, &response(&fields, "other"), 4);
            req.cache_load = CacheLoad::Normal;
            drop(miss(&mut cache, &req, 5));
            assert_eq!(cache.bytes, 0);
        }
    }

    #[test]
    fn clear_and_later_reads_prevent_stale_writes() {
        let mut cache = Cache::default();
        let req = request();
        let fresh = response("Cache-Control: max-age=300", "ok");
        let old = miss(&mut cache, &req, 1);
        cache.clear();
        cache.finish(old, &fresh, 2);
        let first = miss(&mut cache, &req, 3);
        let second = miss(&mut cache, &req, 4);
        cache.finish(second, &fresh, 5);
        cache.finish(first, &response("Cache-Control: no-store", "missed"), 6);
        assert_eq!(hit(&mut cache, &req, 7).body, b"ok");
        assert!(cache.pending.is_empty());
        cache.clear();
        assert_eq!(cache.bytes, 0);
        assert!(cache.entries.is_empty());
    }

    #[test]
    fn charge_includes_request_identity_metadata_and_the_certificate_chain() {
        let mut cache = Cache::default();
        let mut req = request();
        req.cookie = "user=tea".to_owned();
        let mut fresh = response("Cache-Control: max-age=300\r\nVary: Referer", "menu");
        fresh.certificates = vec![vec![2; 32], vec![3; 53]];
        let first = miss(&mut cache, &req, 1);
        cache.finish(first, &fresh, 2);
        let expected_policy = Cached::complete_get(&fresh.head, |name| {
            name.eq_ignore_ascii_case(b"Referer").then_some(req.referer.as_bytes())
        }, 1, 2).unwrap();
        let expected = 4 + 32 + 53 + expected_policy.metadata_length() + req.url.len() + req.cookie.len();
        assert_eq!(cache.bytes, expected);
        cache.clear();
        assert_eq!(cache.bytes, 0);
    }

    #[test]
    fn entry_and_byte_limits_evict_least_recently_used_first() {
        let mut cache = Cache::default();
        let req = request();
        let mut other = req.clone();
        let mut fresh = response("Cache-Control: max-age=300", "ok");
        let first = miss(&mut cache, &req, 1);
        cache.finish(first, &fresh, 2);
        for i in 0..MAX_ENTRIES {
            other.url = format!("https://example.test/{i}");
            let write = miss(&mut cache, &other, 1);
            cache.finish(write, &fresh, 2);
            assert_eq!(hit(&mut cache, &req, 3).body, b"ok");
        }
        assert_eq!(cache.entries.len(), MAX_ENTRIES);
        other.url = "https://example.test/0".into();
        drop(miss(&mut cache, &other, 4));
        fresh.body.resize(8 << 20, 0);
        for i in 0..4 {
            other.url = format!("https://example.test/large-{i}");
            let write = miss(&mut cache, &other, 5);
            cache.finish(write, &fresh, 6);
            assert!(cache.bytes <= MAX_BYTES);
        }
        assert_eq!(cache.entries.len(), 3);
        assert_eq!(cache.bytes, cache.entries.iter().map(|e| e.charge).sum::<usize>());
        drop(miss(&mut cache, &req, 7));
    }
}
