use std::ops::Range;
use std::rc::Rc;

use http1::client::PreparedRequest;
use http1::request::{CacheLoad, RequestInfo};
use http1::request_url::Scheme;
use http_cache::cache::{ByteRange, Cached, ContentRange};
use http_cache::chromium_metadata::{self, HttpsMetadata, HttpsProtocol};
use http_cache::simple::SparseRange;
use super::Disk;

use super::{DocumentCache, Lookup, Pending, PendingWrite, MAX_ENTRY_BYTES, https_connection, now};
use crate::{Cdp, FetchError, NetworkResponse};

struct Entity {
    policy: Cached,
    security: Option<HttpsMetadata>,
    size: u64,
    tag: Vec<u8>,
    ranges: Vec<SparseRange>,
}

impl Entity {
    fn load(disk: &Disk, key: &str, scheme: Scheme) -> Option<Self> {
        let streams = disk.read_sparse(key).ok()??;
        let (policy, security) = match scheme {
            Scheme::Http => (chromium_metadata::decode_sparse(&streams.metadata)?, None),
            Scheme::Https => {
                let (policy, security) = chromium_metadata::decode_sparse_https(&streams.metadata)?;
                crate::cdp::tls_security_names(security.connection.tls_version, security.connection.cipher_suite)?;
                (policy, Some(security))
            }
        };
        let headers = policy.headers();
        let size = ContentRange::parse(&headers.normalized_header(b"content-range")?)?.total;
        let content_length = i64::try_from(size).ok()?;
        let tag = strong_tag(headers)?;
        if headers.has_header(b"content-encoding") || headers.content_length() != Some(content_length)
            || streams.ranges.iter().any(|range| range.offset + range.bytes.len() as u64 > size) { return None; }
        Some(Self { policy, security, size, tag, ranges: streams.ranges })
    }

    fn read(&self, interval: &Range<u64>) -> Option<Vec<u8>> {
        let mut body = Vec::new();
        let mut offset = interval.start;
        for range in &self.ranges {
            let end = range.offset + range.bytes.len() as u64;
            if end <= offset { continue; }
            if range.offset > offset { break; }
            let next = end.min(interval.end);
            body.extend_from_slice(&range.bytes[(offset - range.offset) as usize..(next - range.offset) as usize]);
            if next == interval.end { return Some(body); }
            offset = next;
        }
        None
    }

    fn missing(&self, interval: &Range<u64>) -> Vec<Range<u64>> {
        let mut gaps = Vec::new();
        let mut at = interval.start;
        for range in &self.ranges {
            let end = range.offset + range.bytes.len() as u64;
            if end <= at { continue; }
            if range.offset > at {
                gaps.push(at..range.offset.min(interval.end));
            }
            at = end.min(interval.end);
            if at == interval.end { return gaps; }
        }
        if at < interval.end { gaps.push(at..interval.end); }
        gaps
    }

    fn serve(&self, delivery: Delivery, body: Vec<u8>, cdp: &Cdp) -> NetworkResponse {
        let stored = self.policy.headers();
        let mut headers = document_fields(stored);
        headers.push((b"Content-Length".to_vec(), body.len().to_string().into_bytes()));
        let (status_code, status_text) = if let Some(interval) = delivery.partial {
            headers.push((b"Content-Range".to_vec(), format!("bytes {}-{}/{}", interval.start, interval.end - 1, self.size).into_bytes()));
            (206, stored.status_line().splitn(3, |&byte| byte == b' ').nth(2).unwrap_or_default())
        } else { (200, b"OK".as_slice()) };
        let fields: Vec<_> = headers.iter().map(|(name, value)| (name.as_slice(), value.as_slice())).collect();
        let mime = cdp.stored_type(status_code, &fields, &body);
        let protocol = if let Some(security) = &self.security {
            cdp.set_verified_chain(Some(&security.chain));
            cdp.set_certificate_transparency(Some(tls_client::CtCompliance::DetailsNotAvailable));
            cdp.set_tls_parameters(Some(security.connection.tls_version), Some(security.connection.cipher_suite));
            match security.connection.protocol { HttpsProtocol::Http10 => "http/1.0", HttpsProtocol::Http11 => "http/1.1", HttpsProtocol::H2 => "h2" }
        } else if stored.version().minor == 0 { "http/1.0" } else { "http/1.1" };
        cdp.response_received_head(status_code, &mime, protocol, delivery.from_disk, &String::from_utf8_lossy(status_text), &fields);
        cdp.body_finished(delivery.transferred, &fields, &body);
        NetworkResponse { status: status_code, headers, body }
    }

    fn metadata(&self) -> Option<Vec<u8>> {
        match &self.security {
            Some(security) => chromium_metadata::encode_sparse_https(&self.policy, security.connection, &security.chain),
            None => chromium_metadata::encode_sparse(&self.policy),
        }
    }
}

fn document_fields(headers: &http1::response_headers::HttpResponseHeaders) -> Vec<(Vec<u8>, Vec<u8>)> {
    http_cache::headers::lines(headers).into_iter().filter(|(name, _)| {
        !name.eq_ignore_ascii_case(b"content-range") && !name.eq_ignore_ascii_case(b"content-length")
    }).collect()
}

pub(super) fn strong_tag(headers: &http1::response_headers::HttpResponseHeaders) -> Option<Vec<u8>> {
    let tag = headers.normalized_header(b"etag")?;
    if tag.len() < 2 || tag[0] != b'"' || *tag.last()? != b'"' || tag[1..tag.len() - 1].contains(&b'"') { return None; }
    Some(tag)
}

pub(super) fn lookup<'a>(cache: &Rc<DocumentCache>, key: String, scheme: Scheme, range: ByteRange, info: &mut RequestInfo,
    request: &mut PreparedRequest, cdp: &'a Cdp) -> Lookup<'a> {
    let Some(disk) = &cache.disk else { return Lookup::Fetch(None); };
    let time = now();
    if info.cache_load == CacheLoad::Normal
        && let Some(entity) = Entity::load(disk, &key, scheme)
        && entity.policy.fresh_for(|name| request.header(name), time)
        && let Some(interval) = range.inside(entity.size) {
        if let Some(body) = entity.read(&interval) {
            return Lookup::Hit(entity.serve(Delivery { partial: Some(interval), from_disk: true, transferred: 0 }, body, cdp));
        }
        let missing = entity.missing(&interval);
        let can_refill = interval.end - interval.start <= MAX_ENTRY_BYTES as u64
            && missing.len() <= crate::navigation::MAX_DOCUMENT_REQUESTS && missing.as_slice() != [interval.clone()];
        if can_refill {
            let view = View::Partial(interval);
            return Lookup::Repair(super::Repair::Sparse(Repair::new(cache, key, entity, view, missing)));
        }
        info.caller_headers.push((b"If-Range".to_vec(), entity.tag));
        let Ok(prepared) = PreparedRequest::new(info) else {
            info.caller_headers.pop();
            return Lookup::Fetch(None);
        };
        *request = prepared;
    }
    Lookup::Fetch(Some(Pending(PendingWrite::Sparse(Write {
        cache: Rc::clone(cache), key, scheme, range, time, generation: cache.disk_generation.get(), request: request.clone(),
    }), Some(cdp.defer_cache_publication()))))
}

struct Delivery {
    partial: Option<Range<u64>>,
    from_disk: bool,
    transferred: usize,
}

enum View {
    Partial(Range<u64>),
    Complete { validate_prefix: u64 },
}

pub(crate) struct Repair {
    cache: Rc<DocumentCache>,
    generation: u64,
    key: String,
    entity: Entity,
    missing: Vec<Range<u64>>,
    view: View,
}

pub(super) fn lookup_complete(cache: &Rc<DocumentCache>, key: &str, scheme: Scheme, request: &PreparedRequest, cdp: &Cdp) -> Option<Lookup<'static>> {
    let disk = cache.disk.as_ref()?;
    let entity = Entity::load(disk, key, scheme)?;
    if entity.size > MAX_ENTRY_BYTES as u64 || !entity.policy.fresh_for(|name| request.header(name), now()) { return None; }
    let whole = 0..entity.size;
    let missing = entity.missing(&whole);
    if missing.is_empty() {
        let body = entity.read(&whole)?;
        return Some(Lookup::Hit(entity.serve(Delivery { partial: None, from_disk: true, transferred: 0 }, body, cdp)));
    }
    let validate_prefix = missing.first()?.start;
    if validate_prefix == 0 || missing.len() >= crate::navigation::MAX_DOCUMENT_REQUESTS { return None; }
    Some(Lookup::Repair(super::Repair::Sparse(Repair::new(cache, key.to_owned(), entity, View::Complete { validate_prefix }, missing))))
}

impl Repair {
    fn new(cache: &Rc<DocumentCache>, key: String, entity: Entity, view: View, missing: Vec<Range<u64>>) -> Self {
        Self { cache: Rc::clone(cache), generation: cache.disk_generation.get(), key, entity, view, missing }
    }

    pub(crate) async fn deliver<F, Fut>(mut self, base: &RequestInfo, cdp: &Cdp, mut fetch: F) -> Result<Option<NetworkResponse>, FetchError>
    where F: FnMut(RequestInfo) -> Fut, Fut: Future<Output = Result<super::RangeReply, FetchError>> {
        let mut transferred = 0usize;
        let mut cacheable = true;
        if let View::Complete { validate_prefix } = self.view {
            let request = range_request(base, &(0..validate_prefix), b"If-None-Match", &self.entity.tag);
            let reply = fetch(request).await?;
            if reply.response.status != 304 || field(&reply.response, b"etag").is_some_and(|tag| tag != self.entity.tag) {
                self.discard();
                return Ok(None);
            }
            cacheable = !no_store(&reply.response);
            transferred = reply.transferred;
        }
        for interval in &self.missing {
            let request = range_request(base, interval, b"If-Range", &self.entity.tag);
            let reply = fetch(request).await?;
            if !valid_range(&reply.response, interval, self.entity.size, &self.entity.tag) {
                self.discard();
                return Ok(None);
            }
            cacheable &= !no_store(&reply.response);
            insert(&mut self.entity.ranges, interval.clone(), &reply.response.body);
            transferred = transferred.saturating_add(reply.transferred);
        }
        let partial = match &self.view { View::Partial(interval) => Some(interval.clone()), View::Complete { .. } => None };
        let whole = 0..self.entity.size;
        let Some(body) = self.entity.read(partial.as_ref().unwrap_or(&whole)) else { return Ok(None); };
        if !cacheable { self.discard(); }
        else if self.generation == self.cache.disk_generation.get() {
            let disk = self.cache.disk.as_ref().expect("a repair belongs to the disk cache");
            if let Some(metadata) = self.entity.metadata() {
                self.cache.disk_changed();
                let _ = disk.write_sparse(&self.key, &metadata, &self.entity.ranges);
            }
        }
        let from_disk = partial.is_some();
        Ok(Some(self.entity.serve(Delivery { partial, from_disk, transferred }, body, cdp)))
    }

    fn discard(&self) { discard_if_current(&self.cache, &self.key, self.generation); }

}

pub(super) fn range_request(base: &RequestInfo, interval: &Range<u64>, validator: &[u8], tag: &[u8]) -> RequestInfo {
    let mut info = base.clone();
    info.caller_headers.extend([
        (b"Range".to_vec(), format!("bytes={}-{}", interval.start, interval.end - 1).into_bytes()),
        (validator.to_vec(), tag.to_vec()),
    ]);
    info
}

pub(super) fn valid_range(response: &NetworkResponse, interval: &Range<u64>, total: u64, expected_tag: &[u8]) -> bool {
    response.body.len() as u64 == interval.end - interval.start && valid_range_head(response, interval, total, expected_tag)
}

pub(super) fn valid_range_head(response: &NetworkResponse, interval: &Range<u64>, total: u64, expected_tag: &[u8]) -> bool {
    if response.status != 206 { return false; }
    let headers = http_cache::headers::build(b"HTTP/1.1 206 Partial Content", &response.headers);
    let Some(content) = headers.normalized_header(b"content-range").and_then(|value| ContentRange::parse(&value)) else { return false; };
    !headers.has_header(b"content-encoding") && strong_tag(&headers).is_some_and(|tag| tag == expected_tag)
        && content.total == total && content.bytes == *interval
}

fn field<'a>(response: &'a NetworkResponse, name: &[u8]) -> Option<&'a [u8]> {
    response.headers.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.trim_ascii())
}

pub(super) fn no_store(response: &NetworkResponse) -> bool {
    response.headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case(b"cache-control"))
        .any(|(_, value)| value.split(|byte| *byte == b',').any(|directive| directive.trim_ascii().eq_ignore_ascii_case(b"no-store")))
}

fn discard_if_current(cache: &DocumentCache, key: &str, generation: u64) {
    if cache.disk_generation.get() != generation { return; }
    let disk = cache.disk.as_ref().expect("a sparse request belongs to a disk cache");
    cache.entries.borrow_mut().retain(|entry| {
        let entry = entry.borrow();
        if entry.key != key { return true; }
        entry.headers_ready.close();
        false
    });
    cache.disk_changed();
    let _ = disk.doom(key);
}

pub(super) struct Write {
    cache: Rc<DocumentCache>,
    key: String,
    scheme: Scheme,
    range: ByteRange,
    time: i64,
    generation: u64,
    request: PreparedRequest,
}

impl Write {
    pub(super) fn finish(self, response: NetworkResponse, head: Option<crate::cdp::ResponseIdentity>) -> NetworkResponse {
        if self.generation != self.cache.disk_generation.get() { return response; }
        if response.status == 200 || no_store(&response) { discard_if_current(&self.cache, &self.key, self.generation); }
        else if let Some(head) = head && let Some(metadata) = self.metadata(&response, &head) { self.store(metadata, &head, &response.body); }
        response
    }

    fn metadata(&self, response: &NetworkResponse, head: &crate::cdp::ResponseIdentity) -> Option<(Cached, ContentRange, Vec<u8>)> {
        if response.status != 206 || response.body.len() > MAX_ENTRY_BYTES { return None; }
        let version = match head.protocol.as_str() { "http/1.0" => "HTTP/1.0", "http/1.1" => "HTTP/1.1", "h2" => "HTTP/2.0", _ => return None };
        let status = format!("{version} 206 {}", head.status_text);
        let raw = http_cache::headers::build(status.as_bytes(), &response.headers);
        if raw.has_header(b"content-encoding") { return None; }
        let content = ContentRange::parse(&raw.normalized_header(b"content-range")?)?;
        if Some(&content.bytes) != self.range.inside(content.total).as_ref()
            || content.bytes.end - content.bytes.start != response.body.len() as u64 { return None; }
        let tag = strong_tag(&raw)?;
        let mut fields = document_fields(&raw);
        fields.push((b"Content-Length".to_vec(), content.total.to_string().into_bytes()));
        fields.push((b"Content-Range".to_vec(), raw.normalized_header(b"content-range")?));
        let headers = http_cache::headers::build(status.as_bytes(), &fields);
        let cached = Cached::partial_get(&headers, |name| self.request.header(name), self.time, now())?;
        Some((cached, content, tag))
    }

    fn store(&self, (cached, content, tag): (Cached, ContentRange, Vec<u8>), head: &crate::cdp::ResponseIdentity, body: &[u8]) {
        let disk = self.cache.disk.as_ref().expect("a range write belongs to a disk cache");
        if disk.read(&self.key).ok().flatten().is_some_and(|streams| match self.scheme {
            Scheme::Http => chromium_metadata::decode(&streams.metadata).is_some(),
            Scheme::Https => chromium_metadata::decode_https(&streams.metadata).is_some(),
        }) { return; }
        let mut ranges = Entity::load(disk, &self.key, self.scheme).filter(|entry| entry.tag == tag && entry.size == content.total
                && entry.policy.matches_vary(|name| self.request.header(name)))
            .map_or_else(Vec::new, |entry| entry.ranges);
        insert(&mut ranges, content.bytes, body);
        let metadata = match self.scheme {
            Scheme::Http => chromium_metadata::encode_sparse(&cached),
            Scheme::Https => head.tls.and_then(|tls| https_connection(&head.protocol, tls)).zip(head.chain.as_deref())
                .and_then(|(connection, chain)| chromium_metadata::encode_sparse_https(&cached, connection, chain)),
        };
        if let Some(metadata) = metadata {
            self.cache.disk_changed();
            let _ = disk.write_sparse(&self.key, &metadata, &ranges);
        }
    }
}

fn insert(ranges: &mut Vec<SparseRange>, interval: Range<u64>, bytes: &[u8]) {
    let mut updated = Vec::with_capacity(ranges.len() + 1);
    for mut range in ranges.drain(..) {
        let end = range.offset + range.bytes.len() as u64;
        if end <= interval.start || range.offset >= interval.end {
            updated.push(range);
            continue;
        }
        if range.offset < interval.start {
            let length = (interval.start - range.offset) as usize;
            updated.push(SparseRange { offset: range.offset, bytes: range.bytes[..length].to_vec() });
        }
        if end > interval.end {
            range.bytes.drain(..(interval.end - range.offset) as usize);
            updated.push(SparseRange { offset: interval.end, bytes: range.bytes });
        }
    }
    updated.push(SparseRange { offset: interval.start, bytes: bytes.to_vec() });
    updated.sort_unstable_by_key(|range| range.offset);
    *ranges = updated;
}
