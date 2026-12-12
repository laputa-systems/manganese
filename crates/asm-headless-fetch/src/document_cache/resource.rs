use http1::client::PreparedRequest;
use http1::request::{CacheLoad, RequestInfo};
use http1::request_url::Scheme;
use http_cache::cache::Cached;
use http_cache::headers;

use super::{Document, DocumentCache, MAX_ENTRY_BYTES, https_connection, now, partitioned_key};
use crate::cdp::ResponseIdentity;
use crate::NetworkResponse;

pub(crate) struct CachedResource<'cache> {
    cache: &'cache DocumentCache,
    key: String,
    request: PreparedRequest,
    scheme: Scheme,
    time: i64,
    clear_generation: u64,
    disk_generation: u64,
    previous: Option<Document>,
    validating: bool,
}

impl<'cache> CachedResource<'cache> {
    pub(crate) async fn prepare(
        cache: &'cache DocumentCache, site: &str, url: &str, info: &mut RequestInfo,
    ) -> Option<Self> {
        let disk = cache.disk.as_ref()?;
        let key = partitioned_key(site, url)?;
        let request = PreparedRequest::new(info).ok()?;
        if info.cache_load != CacheLoad::Normal || key.len() > MAX_ENTRY_BYTES
            || [b"authorization".as_slice(), b"range", b"if-range", b"if-match", b"if-unmodified-since", b"if-none-match", b"if-modified-since",
                b"cache-control", b"pragma"].iter().any(|name| request.header(name).is_some()) {
            return None;
        }
        let scheme = info.url.scheme();
        let time = now();
        let clear_generation = cache.clear_generation.get();
        let disk_generation = cache.disk_generation.get();
        let mut previous = Document::from_disk(disk, &key, scheme).await;
        if disk_generation != cache.disk_generation.get() {
            previous = None;
        }
        let mut entry = Self { cache, key, request, scheme, time, clear_generation, disk_generation, previous, validating: false };
        if let Some(previous) = &entry.previous && !entry.is_fresh(previous) {
            let validators = previous.head.policy.validation_headers(|name| entry.request.header(name));
            entry.validating = !validators.lines().is_empty();
            info.caller_headers.extend_from_slice(validators.lines());
        }
        Some(entry)
    }

    fn is_fresh(&self, document: &Document) -> bool {
        document.head.policy.fresh_for(|name| self.request.header(name), self.time)
    }

    pub(crate) fn hit(&mut self) -> Option<NetworkResponse> {
        let previous = self.previous.take_if(|document| {
            document.head.policy.fresh_for(|name| self.request.header(name), self.time)
        })?;
        Some(NetworkResponse { status: 200, headers: headers::lines(previous.head.policy.headers()), body: previous.body })
    }

    pub(crate) fn revalidated_headers(&self, status: i32, fields: &[(&[u8], &[u8])]) -> Option<Vec<(Vec<u8>, Vec<u8>)>> {
        let previous = self.previous.as_ref().filter(|_| self.validating && status == 304)?;
        let updates = NetworkResponse::head_only(status, fields);
        let head = headers::build(b"HTTP/1.1 304 Not Modified", &updates.headers);
        Some(headers::lines(&headers::update(previous.head.policy.headers(), &head)))
    }

    pub(crate) fn finish(mut self, response: NetworkResponse, encoded: Option<Vec<u8>>, identity: Option<ResponseIdentity>) -> NetworkResponse {
        let fields = response.headers.iter().map(|(name, value)| (name.as_slice(), value.as_slice())).collect::<Vec<_>>();
        if let Some(merged) = self.revalidated_headers(response.status, &fields) {
            let previous = self.previous.take().expect("304 handling has a previous response");
            let response = NetworkResponse { status: 200, headers: merged, body: previous.body };
            if self.cache.disk_generation.get() == self.disk_generation {
                let head = &previous.head;
                self.store(&response, previous.encoded.as_deref().map(Vec::as_slice), &head.info.protocol, &head.info.status_text,
                    head.info.tls, head.info.chain.as_deref());
            }
            return response;
        }
        if let Some(identity) = identity {
            self.store(&response, encoded.as_deref(), &identity.protocol, &identity.status_text, identity.tls, identity.chain.as_deref());
        }
        response
    }

    fn store(&self, response: &NetworkResponse, encoded: Option<&[u8]>, protocol: &str, reason: &str,
        tls: Option<(u16, u16)>, chain: Option<&[Vec<u8>]>) {
        if response.status != 200 || self.cache.clear_generation.get() != self.clear_generation { return; }
        let version = match protocol {
            "http/1.0" => "HTTP/1.0", "http/1.1" => "HTTP/1.1", "h2" => "HTTP/2.0", _ => return,
        };
        let head = headers::build(format!("{version} 200 {reason}").as_bytes(), &response.headers);
        let disk = self.cache.disk.as_ref().expect("a resource cache entry requires disk storage");
        let policy = Cached::complete_get(&head, |name| self.request.header(name), self.time, now());
        let Some(policy) = policy else {
            self.cache.disk_changed();
            let _ = disk.doom(&self.key);
            return;
        };
        let metadata = match self.scheme {
            Scheme::Http => http_cache::chromium_metadata::encode(&policy),
            Scheme::Https => tls.and_then(|tls| https_connection(protocol, tls)).zip(chain)
                .and_then(|(connection, chain)| http_cache::chromium_metadata::encode_https(&policy, connection, chain)),
        };
        let body = if head.has_header(b"content-encoding") {
            let Some(encoded) = encoded else { return; };
            encoded
        } else {
            &response.body
        };
        if let Some(metadata) = metadata
            && self.key.len() + metadata.len() + response.body.len() + encoded.map_or(0, <[u8]>::len) <= MAX_ENTRY_BYTES
            && head.content_length().is_none_or(|length| length == body.len() as i64) {
            self.cache.disk_changed();
            let _ = disk.write(&self.key, &metadata, body);
        }
    }
}
