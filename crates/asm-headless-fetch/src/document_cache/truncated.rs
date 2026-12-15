use std::rc::Rc;

use http1::client::PreparedRequest;
use http1::request::RequestInfo;
use http1::request_url::Scheme;
use http_cache::cache::Cached;
use http_cache::chromium_metadata;

use super::{DocumentCache, Lookup, MAX_ENTRY_BYTES, RangeRead, RangeReply, Repair, https_connection, now};
use super::sparse::{no_store, range_request, strong_tag, valid_range, valid_range_head};
use crate::cdp::ResponseIdentity;
use crate::{Cdp, FetchError, NetworkResponse};

pub(super) fn entity_length(policy: &Cached) -> Option<u64> {
    let headers = policy.headers();
    if headers.has_header(b"content-encoding") || !headers.has_header_value(b"accept-ranges", b"bytes") { return None; }
    strong_tag(headers)?;
    u64::try_from(headers.content_length()?).ok()
}

pub(crate) struct Resume {
    cache: Rc<DocumentCache>,
    key: String,
    generation: u64,
    scheme: Scheme,
    policy: Cached,
    prefix: Vec<u8>,
    total: u64,
    tag: Vec<u8>,
}

pub(super) fn lookup(cache: &Rc<DocumentCache>, key: &str, scheme: Scheme, request: &PreparedRequest) -> Option<Lookup<'static>> {
    let disk = cache.disk.as_ref()?;
    let streams = disk.read(key).ok()??;
    let policy = match scheme {
        Scheme::Http => chromium_metadata::decode_truncated(&streams.metadata)?,
        Scheme::Https => {
            let (policy, security) = chromium_metadata::decode_truncated_https(&streams.metadata)?;
            crate::cdp::tls_security_names(security.connection.tls_version, security.connection.cipher_suite)?;
            policy
        }
    };
    let total = entity_length(&policy)?;
    let tag = strong_tag(policy.headers())?;
    if streams.body.is_empty() || streams.body.len() as u64 >= total || total > MAX_ENTRY_BYTES as u64
        || !policy.matches_vary(|name| request.header(name)) { return None; }
    Some(Lookup::Repair(Repair::Truncated(Resume {
        cache: Rc::clone(cache), key: key.to_owned(), generation: cache.disk_generation.get(),
        scheme, policy, prefix: streams.body, total, tag,
    })))
}

impl Resume {
    pub(super) async fn deliver<F, Fut>(mut self, base: &RequestInfo, cdp: &Cdp, mut fetch: F) -> Result<Option<NetworkResponse>, FetchError>
    where F: FnMut(RequestInfo, RangeRead) -> Fut, Fut: Future<Output = Result<RangeReply, FetchError>> {
        let start = self.prefix.len() as u64;
        let probe_span = start..start + 1;
        let probe = fetch(range_request(base, &probe_span, b"If-Range", &self.tag), RangeRead::Complete).await?;
        if probe.response.status == 200 { return Ok(Some(self.replacement(base, probe, cdp).await)); }
        if !valid_range(&probe.response, &probe_span, self.total, &self.tag) {
            self.replace_entry(None, &[]);
            return Ok(None);
        }

        let remainder = start..self.total;
        let stored = self.policy.headers();
        let fields = stored.header_lines();
        let mime = cdp.stored_type(200, &fields, &self.prefix);
        let refused = cdp.refuses_download(&mime, &fields);
        let limit = usize::try_from(self.total - start).expect("repair fits within the cache entry limit");
        let read = RangeRead::Tail { limit, refused };
        let tail = match fetch(range_request(base, &remainder, b"If-Range", &self.tag), read).await {
            Err(error) if error.net_error() == Some(http1::net_error::NetError::ContentLengthMismatch.code() as i32) => {
                self.replace_entry(None, &[]);
                return Ok(None);
            }
            result => result?,
        };
        if tail.response.status == 200 { return Ok(Some(self.replacement(base, tail, cdp).await)); }
        let received = tail.response.body.len() as u64;
        if !valid_range_head(&tail.response, &remainder, self.total, &self.tag)
            || received > self.total - start
            || (!refused && received != self.total - start)
            || tail.response.body.first().is_some_and(|first| Some(first) != probe.response.body.first()) {
            self.replace_entry(None, &[]);
            return Ok(None);
        }

        self.prefix.extend_from_slice(&tail.response.body);
        let complete = self.prefix.len() as u64 == self.total;
        let mut head = tail.identity;
        if head.ct.is_none() && head.tls == probe.identity.tls && head.chain.is_some() && head.chain == probe.identity.chain {
            head.ct = probe.identity.ct;
        }
        let metadata = if no_store(&probe.response) || no_store(&tail.response) {
            None
        } else { metadata(self.scheme, &self.policy, &head, complete) };
        self.replace_entry(metadata, &self.prefix);
        let stored = self.policy.headers();
        let protocol = match self.scheme {
            Scheme::Https => head.protocol.as_str(),
            Scheme::Http if stored.version().minor == 0 => "http/1.0",
            Scheme::Http => "http/1.1",
        };
        let status = stored.status_line().splitn(3, |&byte| byte == b' ').nth(2).unwrap_or_default();
        let response = NetworkResponse { status: 200, headers: http_cache::headers::lines(stored), body: self.prefix };
        publish(cdp, &head, protocol, &String::from_utf8_lossy(status), probe.transferred.saturating_add(tail.transferred), &response).await;
        Ok(Some(response))
    }

    async fn replacement(self, base: &RequestInfo, reply: RangeReply, cdp: &Cdp) -> NetworkResponse {
        let response = reply.response;
        let head = reply.identity;
        let version = match head.protocol.as_str() { "http/1.0" => "HTTP/1.0", "h2" => "HTTP/2.0", _ => "HTTP/1.1" };
        let status = format!("{version} 200 {}", head.status_text);
        let headers = http_cache::headers::build(status.as_bytes(), &response.headers);
        let metadata = if !headers.has_header(b"content-encoding") && response.body.len() <= MAX_ENTRY_BYTES {
            PreparedRequest::new(base).ok().and_then(|request| Cached::complete_get(&headers, |name| request.header(name), now(), now()))
                .and_then(|cached| metadata(self.scheme, &cached, &head, true))
        } else { None };
        self.replace_entry(metadata, &response.body);
        publish(cdp, &head, &head.protocol, &head.status_text, reply.transferred, &response).await;
        response
    }

    fn replace_entry(&self, metadata: Option<Vec<u8>>, body: &[u8]) {
        if self.generation != self.cache.disk_generation.get() { return; }
        let disk = self.cache.disk.as_ref().expect("a resumed entry belongs to a disk cache");
        self.cache.disk_changed();
        if !metadata.is_some_and(|metadata| disk.write(&self.key, &metadata, body).is_ok()) { let _ = disk.doom(&self.key); }
    }
}

fn metadata(scheme: Scheme, policy: &Cached, head: &ResponseIdentity, complete: bool) -> Option<Vec<u8>> {
    match (scheme, complete) {
        (Scheme::Http, true) => chromium_metadata::encode(policy),
        (Scheme::Http, false) => chromium_metadata::encode_truncated(policy),
        (Scheme::Https, true) => chromium_metadata::encode_https(policy, https_connection(&head.protocol, head.tls?)?, head.chain.as_deref()?),
        (Scheme::Https, false) => chromium_metadata::encode_truncated_https(policy, https_connection(&head.protocol, head.tls?)?, head.chain.as_deref()?),
    }
}

async fn publish(cdp: &Cdp, head: &ResponseIdentity, protocol: &str, status_text: &str, transferred: usize, response: &NetworkResponse) {
    if let Some((version, suite)) = head.tls {
        cdp.set_verified_chain(head.chain.as_deref());
        cdp.set_certificate_transparency(head.ct);
        cdp.set_tls_parameters(Some(version), Some(suite));
    }
    let fields: Vec<_> = response.headers.iter().map(|(name, value)| (name.as_slice(), value.as_slice())).collect();
    let mime = cdp.stored_type(200, &fields, &response.body);
    cdp.response_received_head(200, &mime, protocol, false, status_text, &fields);
    if cdp.consumes_download() {
        cdp.replay_download(response.body.clone());
        cdp.finish_download().await;
    }
    cdp.body_finished(transferred, &fields, &response.body);
}
