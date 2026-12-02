//! `net::HttpCache` and its transaction over a [`Backend`] and a scripted
//! network. The state machine follows Chromium's cache decisions: key
//! generation, the read/write mode a request selects, freshness and age, Vary
//! matching, conditional validation, 304 merges, service of a stored range,
//! invalidation by unsafe methods and the storage budget.
//!
//! Private disk layout is not modelled: the stored description is this crate's
//! own serialization, and the recorded evidence covers the cache's observable
//! decisions (which requests reach the network, which entry operations run, what
//! is served with which status and headers, and what remains stored).

use std::cell::RefCell;
use std::rc::Rc;

use crate::backend::{error, Backend, Event, Fault, BODY, META};
use crate::headers::{self, Validation};
use crate::key;
use graviola::hashing::{Hash, HashContext, HashOutput, Sha256};
use http1::response_headers::HttpResponseHeaders;

pub mod load_flags {
    pub const NORMAL: i32 = 0;
    pub const BYPASS_CACHE: i32 = 1;
    pub const VALIDATE_CACHE: i32 = 2;
    pub const DISABLE_CACHE: i32 = 4;
    pub const ONLY_FROM_CACHE: i32 = 8;
    pub const SUPPORT_ASYNC_REVALIDATION: i32 = 16;
    pub const DO_NOT_SAVE_COOKIES: i32 = 32;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheMode {
    Normal,
    Disable,
}

/// The record the harness and the candidate both produce. The cache and the
/// scripted network share it so their lines appear in execution order.
#[derive(Clone, Debug, Default)]
pub struct Log {
    text: Rc<RefCell<String>>,
}

impl Log {
    pub fn new() -> Log {
        Log::default()
    }

    pub fn line(&self, line: String) {
        let mut text = self.text.borrow_mut();
        text.push_str(&line);
        text.push('\n');
    }

    pub fn take(&self) -> String {
        std::mem::take(&mut *self.text.borrow_mut())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Headers {
    lines: Vec<(Vec<u8>, Vec<u8>)>,
}

impl Headers {
    pub fn from_lines(lines: Vec<(Vec<u8>, Vec<u8>)>) -> Headers {
        Headers { lines }
    }

    pub fn lines(&self) -> &[(Vec<u8>, Vec<u8>)] {
        &self.lines
    }

    fn position(&self, name: &[u8]) -> Option<usize> {
        self.lines.iter().position(|(existing, _)| existing.eq_ignore_ascii_case(name))
    }

    pub fn get(&self, name: &[u8]) -> Option<&[u8]> {
        self.position(name).map(|index| self.lines[index].1.as_slice())
    }

    pub fn has(&self, name: &[u8]) -> bool {
        self.position(name).is_some()
    }

    pub fn set(&mut self, name: &[u8], value: &[u8]) {
        match self.position(name) {
            Some(index) => self.lines[index].1 = value.to_vec(),
            None => self.lines.push((name.to_vec(), value.to_vec())),
        }
    }

    pub fn remove(&mut self, name: &[u8]) {
        self.lines.retain(|(existing, _)| !existing.eq_ignore_ascii_case(name));
    }

    fn has_value_token(&self, name: &[u8], expected: &[u8]) -> bool {
        self.get(name).is_some_and(|value| {
            value.split(|byte| *byte == b',').map(|token| token.trim_ascii()).any(|token| token.eq_ignore_ascii_case(expected))
        })
    }

    /// `HttpRequestHeaders::GetHeaderVector` keeps insertion order and replaces
    /// a value in place.
    pub fn ordered(&self) -> Vec<(&[u8], &[u8])> {
        self.lines.iter().map(|(name, value)| (name.as_slice(), value.as_slice())).collect()
    }
}

#[derive(Clone, Debug)]
pub struct Request {
    pub url: String,
    pub method: String,
    pub load_flags: i32,
    pub headers: Headers,
}

#[derive(Clone, Debug)]
pub struct NetRequest {
    pub method: String,
    pub url: String,
    pub headers: Headers,
}

#[derive(Clone, Debug)]
pub struct NetResponse {
    pub status: String,
    pub headers: Vec<(Vec<u8>, Vec<u8>)>,
    pub body: Vec<u8>,
}

pub trait Network {
    fn fetch(&mut self, request: &NetRequest) -> Result<NetResponse, i32>;
}

/// The lines a request appends for a request header map, shared by the cache and
/// the scripted network.
pub fn header_line(log: &Log, name: &[u8], value: &[u8]) {
    log.line(format!("header {}={}", hex(name), hex(value)));
}

#[derive(Debug)]
pub struct Cache<B: Backend> {
    backend: B,
    mode: CacheMode,
    now: i64,
    log: Log,
}

impl<B: Backend> Cache<B> {
    pub fn new(backend: B, mode: CacheMode, log: Log) -> Cache<B> {
        Cache { backend, mode, now: 0, log }
    }

    pub fn set_now(&mut self, now: i64) {
        self.now = now;
    }

    pub fn advance(&mut self, micros: i64) {
        self.now += micros;
    }

    pub fn add_fault(&mut self, fault: Fault) {
        self.backend.add_fault(fault);
    }

    pub fn into_backend(self) -> B {
        self.backend
    }

    /// Run one request. The scripted network shares the log, so its transaction
    /// record is interleaved exactly where the cache performs it.
    pub fn execute(&mut self, request: &Request, network: &mut dyn Network) {
        let mut flags = effective_flags(request);
        let external = external_validation(&request.headers);
        if external.invalid {
            flags.disable = true;
        }
        let mut partial = prepare_range(&request.headers, &request.method, &mut flags);
        if partial.is_some() && external.present() {
            flags.disable = true;
            partial = None;
        }

        match self.decide(request, &flags, &external, &mut partial, network) {
            Outcome::Error(error, deferred) => {
                self.log.line(format!("result {}", error_name(error)));
                self.log.line("end ok".to_owned());
                if let Some(key) = deferred {
                    let _ = self.op(|backend| backend.doom_entry(&key));
                }
            }
            Outcome::Response(decision) => self.emit(decision),
        }
    }

    fn decide(
        &mut self,
        request: &Request,
        flags: &Flags,
        external: &External,
        partial: &mut Option<Partial>,
        network: &mut dyn Network,
    ) -> Outcome {
        let mut attempt = 0;
        loop {
            attempt += 1;
            let mut sent = request.headers.clone();
            if let Some(state) = partial.as_ref() {
                sent = state.without_range();
            }
            match self.attempt(request, flags, external, partial, &sent, network) {
                Ok(decision) => return Outcome::Response(decision),
                Err(Retry::Fail(error)) => return Outcome::Error(error, None),
                Err(Retry::FailDeferred(error, key)) => return Outcome::Error(error, Some(key)),
                Err(Retry::Restart) if attempt < 6 => {
                    *partial = if flags.disable { None } else { prepare_range(&request.headers, &request.method, &mut Flags { disable: false, ..*flags }) };
                    continue;
                }
                Err(Retry::Restart) => return Outcome::Error(error::FAILED, None),
            }
        }
    }

    fn attempt(
        &mut self,
        request: &Request,
        flags: &Flags,
        external: &External,
        partial: &mut Option<Partial>,
        sent: &Headers,
        network: &mut dyn Network,
    ) -> Result<Decision, Retry> {
        let method = request.method.as_str();
        let cacheable_method = matches!(method, "GET" | "HEAD" | "PUT" | "DELETE" | "PATCH");
        if flags.only_from_cache && (self.mode == CacheMode::Disable || flags.disable || !cacheable_method) {
            return Err(Retry::Fail(error::CACHE_MISS));
        }
        if self.mode == CacheMode::Disable || flags.disable {
            return self.pass_through(request, flags, partial, sent, network);
        }
        let Some(key) = key::cache_key(&request.url, request.load_flags) else {
            return self.pass_through(request, flags, partial, sent, network);
        };
        if !cacheable_method {
            return self.pass_through(request, flags, partial, sent, network);
        }

        let mut mode = if flags.only_from_cache {
            if flags.bypass {
                return Err(Retry::Fail(error::CACHE_MISS));
            }
            Mode::Read
        } else if flags.bypass {
            Mode::Write
        } else {
            Mode::ReadWrite
        };
        if external.present() {
            mode = if mode.writes() { Mode::Update } else { Mode::None };
        }
        if matches!(method, "PUT" | "DELETE" | "PATCH") && !matches!(mode, Mode::ReadWrite | Mode::Write) {
            mode = Mode::None;
        }
        if method == "HEAD" && mode == Mode::Write {
            mode = Mode::None;
        }
        if !mode.reads() && flags.only_from_cache {
            return Err(Retry::Fail(error::CACHE_MISS));
        }
        if mode == Mode::None {
            return self.pass_through(request, flags, partial, sent, network);
        }

        if mode == Mode::Write {
            let now = self.now;
            let _ = self.op(|backend| backend.doom(&key));
            if self.op(|backend| backend.create(&key, now)).is_err() {
                return self.pass_through(request, flags, partial, sent, network);
            }
            let sent = partial.as_ref().map_or_else(|| request.headers.clone(), Partial::with_range);
            return self.fetch_and_store(request, &key, partial, &sent, network);
        }

        let now = self.now;
        let open_only = matches!(mode, Mode::Read | Mode::Update) || method == "HEAD" || matches!(method, "PUT" | "DELETE" | "PATCH");
        let opened = if open_only {
            self.op(|backend| backend.open(&key, now)).map(|()| false)
        } else {
            self.op(|backend| backend.open_or_create(&key, now))
        };
        let created = match opened {
            Err(_) => {
                return if mode == Mode::Read {
                    Err(Retry::Fail(error::CACHE_MISS))
                } else {
                    self.pass_through(request, flags, partial, sent, network)
                };
            }
            Ok(created) => created,
        };
        if created {
            let sent = partial.as_ref().map_or_else(|| request.headers.clone(), Partial::with_range);
            return self.fetch_and_store(request, &key, partial, &sent, network);
        }

        let now = self.now;
        let meta = match self.op(|backend| backend.read(&key, META as u8, 0, usize::MAX / 2, now)) {
            Ok(meta) => meta,
            Err(_) => {
                let _ = self.op(|backend| backend.doom_entry(&key));
                return Err(Retry::Restart);
            }
        };
        let Some(cached) = deserialize(&meta) else {
            let _ = self.op(|backend| backend.doom_entry(&key));
            return Err(Retry::Restart);
        };

        if mode == Mode::Update {
            if cached.headers.response_code() != 200 || !external.matches(&cached.headers) {
                return self.pass_through(request, flags, partial, sent, network);
            }
            let response = self.fetch_network(request, sent, network)?;
            let parsed = parse_status(&response).map_err(Retry::Fail)?;
            if parsed.response_code() == 304 {
                let merged = headers::update(&cached.headers, &parsed);
                let updated = Cached {
                    headers: merged,
                    request_time: self.now,
                    response_time: self.now,
                    vary: vary_of(&parsed, |name| sent.get(name)),
                };
                self.write_meta(&key, &updated);
                return Ok(Decision {
                    headers: parsed,
                    body: Body::Literal(response.body),
                    doom_at_body: None,
                    was_cached: false,
                    network_accessed: true,
                    async_revalidation: false,
                });
            }
            return self.store(request, &key, response, partial, sent);
        }

        if mode == Mode::Read {
            if cached.headers.response_code() == 206 || partial.is_some() {
                return Err(Retry::Fail(error::CACHE_MISS));
            }
            if requires_validation(&cached, flags, self.now) != Validation::None {
                return Err(Retry::Fail(error::CACHE_MISS));
            }
            return Ok(self.serve(request, &key, &cached, partial, false, false));
        }

        let vary_mismatch = !cached.matches_vary(|name| sent.get(name));
        let validation = if vary_mismatch || matches!(method, "PUT" | "DELETE" | "PATCH") {
            Validation::Synchronous
        } else {
            requires_validation(&cached, flags, self.now)
        };
        if validation == Validation::None {
            return Ok(self.serve(request, &key, &cached, partial, false, false));
        }
        if validation == Validation::Asynchronous
            && flags.support_async
            && method == "GET"
            && partial.is_none()
        {
            self.write_meta(&key, &cached);
            return Ok(self.serve(request, &key, &cached, partial, false, true));
        }
        if partial.is_some() && validation == Validation::Synchronous {
            // A range request cannot be validated: the stored bytes cannot be
            // glued to a conditional response, so the entry restarts as a plain
            // fetch with the caller's range.
            let now = self.now;
            let _ = self.op(|backend| backend.doom_entry(&key));
            self.op(|backend| backend.create(&key, now)).map_err(Retry::Fail)?;
            let sent = Partial::with_range(partial.as_ref().expect("a partial request"));
            return self.fetch_and_store(request, &key, partial, &sent, network);
        }

        let mut conditional = sent.clone();
        let conditionalized = conditionalize(&cached.headers, &mut conditional, vary_mismatch);
        let headers_to_send = if conditionalized { conditional } else { sent.clone() };
        let response = self.fetch_network(request, &headers_to_send, network)?;
        let parsed = parse_status(&response).map_err(Retry::Fail)?;
        if conditionalized && parsed.response_code() == 304 {
            let merged = headers::update(&cached.headers, &parsed);
            let updated = Cached {
                request_time: self.now,
                response_time: self.now,
                vary: vary_of(&merged, |name| headers_to_send.get(name)),
                headers: merged,
            };
            self.write_meta(&key, &updated);
            return Ok(self.serve(request, &key, &updated, partial, true, false));
        }
        self.store(request, &key, response, partial, &headers_to_send)
    }

    fn fetch_network(
        &mut self,
        request: &Request,
        headers: &Headers,
        network: &mut dyn Network,
    ) -> Result<NetResponse, Retry> {
        let net_request = NetRequest { method: request.method.clone(), url: request.url.clone(), headers: headers.clone() };
        network.fetch(&net_request).map_err(Retry::Fail)
    }

    fn pass_through(
        &mut self,
        request: &Request,
        flags: &Flags,
        partial: &mut Option<Partial>,
        sent: &Headers,
        network: &mut dyn Network,
    ) -> Result<Decision, Retry> {
        let headers = partial.take().map_or_else(|| sent.clone(), |state| state.with_range());
        let response = self.fetch_network(request, &headers, network)?;
        let parsed = parse_status(&response).map_err(Retry::Fail)?;
        let status = parsed.response_code();
        if !flags.disable && self.mode == CacheMode::Normal && request.method == "POST" && (200..400).contains(&status) {
            if let Some(key) = key::cache_key(&request.url, request.load_flags) {
                let _ = self.op(|backend| backend.doom(&key));
            }
        }
        Ok(Decision {
            headers: parsed,
            body: Body::Literal(response.body),
            doom_at_body: None,
        was_cached: false,
            network_accessed: true,
            async_revalidation: false,
        })
    }

    fn fetch_and_store(
        &mut self,
        request: &Request,
        key: &str,
        partial: &mut Option<Partial>,
        sent: &Headers,
        network: &mut dyn Network,
    ) -> Result<Decision, Retry> {
        let net_request = NetRequest { method: request.method.clone(), url: request.url.clone(), headers: sent.clone() };
        match network.fetch(&net_request) {
            Ok(response) => self.store(request, key, response, partial, sent),
            Err(error) => Err(Retry::FailDeferred(error, key.to_owned())),
        }
    }

    fn store(
        &mut self,
        request: &Request,
        key: &str,
        response: NetResponse,
        partial: &mut Option<Partial>,
        sent: &Headers,
    ) -> Result<Decision, Retry> {
        let headers = parse_status(&response).map_err(Retry::Fail)?;
        let status = headers.response_code();
        let partial_state = partial.take();
        if partial_state.is_some() && matches!(status, 206 | 304) {
            let _ = self.op(|backend| backend.doom_entry(key));
            return Ok(Decision {
                headers,
                body: Body::Literal(response.body),
                doom_at_body: None,
                was_cached: false,
                network_accessed: true,
                async_revalidation: false,
            });
        }
        let network_body = response.body;
        let body = if request.method == "HEAD" { Vec::new() } else { network_body.clone() };
        let invalidating = matches!(request.method.as_str(), "PUT" | "DELETE" | "PATCH");
        if invalidating {
            if (100..400).contains(&status) {
                let _ = self.op(|backend| backend.doom_entry(key));
            }
            return Ok(Decision {
                headers,
                body: Body::Literal(network_body),
                doom_at_body: None,
                was_cached: false,
                network_accessed: true,
                async_revalidation: false,
            });
        }
        let storable = request.method != "HEAD" && status != 206 && !has_no_store(&headers);
        if !storable {
            let _ = self.op(|backend| backend.doom_entry(key));
            return Ok(Decision {
                headers,
                body: Body::Literal(network_body),
                doom_at_body: None,
                was_cached: false,
                network_accessed: true,
                async_revalidation: false,
            });
        }
        let stored = Cached::from_response(&headers, |name| sent.get(name), self.now, self.now);
        if !self.write_meta(key, &stored) {
            let _ = self.op(|backend| backend.doom_entry(key));
            return Ok(Decision {
                headers,
                body: Body::Literal(network_body),
                doom_at_body: None,
                was_cached: false,
                network_accessed: true,
                async_revalidation: false,
            });
        }
        if body_is_too_large(&self.backend, body.len()) {
            return Ok(Decision {
                headers,
                body: Body::Literal(network_body),
                doom_at_body: Some(key.to_owned()),
                was_cached: false,
                network_accessed: true,
                async_revalidation: false,
            });
        }
        if self.op(|backend| backend.write(key, BODY as u8, 0, &body, true)).is_err() {
            // The first body write on a stored response is the truncation the
            // cache performs before copying bytes; a failure there does not
            // stop the response, and the cache retries the copy.
            let _ = self.op(|backend| backend.write(key, BODY as u8, 0, &body, true));
        }
        Ok(Decision {
            headers,
            body: Body::Literal(network_body),
            doom_at_body: None,
            was_cached: false,
            network_accessed: true,
            async_revalidation: false,
        })
    }

    fn write_meta(&mut self, key: &str, cached: &Cached) -> bool {
        let meta = serialize(cached);
        self.op(|backend| backend.write(key, META as u8, 0, &meta, true)).is_ok()
    }

    fn serve(
        &mut self,
        request: &Request,
        key: &str,
        cached: &Cached,
        partial: &mut Option<Partial>,
        network_accessed: bool,
        async_revalidation: bool,
    ) -> Decision {
        let mut headers = cached.headers.clone();
        if request.method == "HEAD" {
            return Decision {
                headers,
                body: Body::None,
                doom_at_body: None,
                was_cached: true,
                network_accessed,
                async_revalidation,
            };
        }
        let mut offset = 0u64;
        let mut length = usize::MAX / 2;
        if let Some(state) = partial.take() {
            let content_length = headers.content_length().unwrap_or(0);
            let (first, last) = state.span.resolve(content_length);
            if first >= 0 && first <= last && first < content_length {
                headers = headers::update_with_new_range(&headers, first, last, content_length);
                offset = first as u64;
                length = (last - first + 1) as usize;
            }
        }
        Decision {
            headers,
            body: Body::Stored { key: key.to_owned(), offset, length },
            doom_at_body: None,
            was_cached: true,
            network_accessed,
            async_revalidation,
        }
    }

    fn emit(&mut self, decision: Decision) {
        self.log.line(format!(
            "result ok status={} line={} cached={} network={} async={}",
            decision.headers.response_code(),
            hex(decision.headers.status_line()),
            u8::from(decision.was_cached),
            u8::from(decision.network_accessed),
            u8::from(decision.async_revalidation)
        ));
        for (name, value) in headers::lines(&decision.headers) {
            header_line(&self.log, &name, &value);
        }
        if let Some(key) = &decision.doom_at_body {
            let _ = self.op(|backend| backend.doom_entry(key));
        }
        match decision.body {
            Body::None => self.log.line("body 0 ".to_owned()),
            Body::Literal(body) => self.log.line(format!("body {} {}", body.len(), hex(&body))),
            Body::Stored { key, offset, length } => {
                let now = self.now;
                match self.op(|backend| backend.read(&key, BODY as u8, offset, length, now)) {
                    Ok(body) => self.log.line(format!("body {} {}", body.len(), hex(&body))),
                    Err(error) => {
                        let _ = self.op(|backend| backend.doom_entry(&key));
                        self.log.line("body 0 ".to_owned());
                        self.log.line(format!("end {}", error_name(error)));
                        return;
                    }
                }
            }
        }
        self.log.line("end ok".to_owned());
    }

    /// The stored keys, with whether a response description is present and how
    /// many body bytes are stored.
    pub fn entries(&self) -> Vec<(String, bool, i64)> {
        self.backend
            .keys()
            .into_iter()
            .filter_map(|key| {
                let entry = self.backend.entry(&key)?;
                Some((key, !entry.meta.is_empty(), entry.body.len() as i64))
            })
            .collect()
    }

    fn drain_events(&mut self) {
        let events = self.backend.events().to_vec();
        self.backend.clear_events();
        for event in events {
            match event {
                Event::Opened { operation, key, created } => self.log.line(format!(
                    "cache {} key={} {}",
                    operation.name(),
                    hex(key.as_bytes()),
                    if created { "created" } else { "opened" }
                )),
                Event::Failed { operation, key, error } => {
                    self.log.line(format!("cache {} key={} error={}", operation.name(), hex(key.as_bytes()), error_name(error)))
                }
                Event::Doomed { key } => self.log.line(format!("cache doom key={}", hex(key.as_bytes()))),
                Event::EntryDoomed { key } => self.log.line(format!("cache entry_doom key={}", hex(key.as_bytes()))),
                Event::Fault { operation, key, error } => {
                    self.log.line(format!("fault {} key={} err={}", operation.name(), hex(key.as_bytes()), error_name(error)))
                }
            }
        }
    }

    fn op<T, F: FnOnce(&mut B) -> Result<T, i32>>(&mut self, action: F) -> Result<T, i32> {
        let result = action(&mut self.backend);
        self.drain_events();
        result
    }
}

#[derive(Clone, Debug)]
struct Partial {
    span: ByteRange,
    /// The caller's headers as sent, including `Range`.
    saved: Headers,
}

impl Partial {
    fn without_range(&self) -> Headers {
        let mut headers = self.saved.clone();
        headers.remove(b"Range");
        headers
    }

    fn with_range(&self) -> Headers {
        let mut headers = self.without_range();
        if let Some(value) = self.saved.get(b"Range") {
            headers.set(b"Range", value);
        }
        headers
    }
}

/// A single HTTP byte range in bounded, open-ended, or suffix form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ByteRange {
    first: Option<i64>,
    last: Option<i64>,
    suffix: Option<i64>,
}

impl ByteRange {
    /// Parses a single byte-range request.
    pub fn parse(value: &[u8]) -> Option<Self> {
        let rest = value.strip_prefix(b"bytes=")?;
        if rest.contains(&b',') { return None; }
        let text = std::str::from_utf8(rest).ok()?.trim();
        let (first, last) = text.split_once('-')?;
        if first.is_empty() {
            let suffix: i64 = last.trim().parse().ok()?;
            return (suffix > 0).then_some(Self { first: None, last: None, suffix: Some(suffix) });
        }
        let first: i64 = first.trim().parse().ok()?;
        if first < 0 { return None; }
        if last.trim().is_empty() { return Some(Self { first: Some(first), last: None, suffix: None }); }
        let last: i64 = last.trim().parse().ok()?;
        (last >= first).then_some(Self { first: Some(first), last: Some(last), suffix: None })
    }

    /// Resolves the request to a nonempty half-open range within the full entity.
    pub fn inside(self, content_length: u64) -> Option<std::ops::Range<u64>> {
        let (first, last) = self.resolve(i64::try_from(content_length).ok()?);
        (first <= last).then(|| first as u64..(last as u64) + 1)
    }

    fn resolve(self, content_length: i64) -> (i64, i64) {
        let last_index = content_length - 1;
        match (self.first, self.last, self.suffix) {
            (Some(first), Some(last), _) => (first, last.min(last_index)),
            (Some(first), None, _) => (first, last_index),
            (None, _, Some(suffix)) => ((content_length - suffix).max(0), last_index),
            _ => (0, last_index),
        }
    }
}

/// A satisfied `Content-Range` with a known entity length.
#[derive(Debug, PartialEq, Eq)]
pub struct ContentRange {
    /// The half-open interval carried by the response.
    pub bytes: std::ops::Range<u64>,
    /// Length of the complete response body.
    pub total: u64,
}

impl ContentRange {
    /// Parses a single satisfied byte range. Invalid offsets and unknown lengths fail.
    pub fn parse(value: &[u8]) -> Option<Self> {
        let value = std::str::from_utf8(value).ok()?.trim();
        let (span, total) = value.strip_prefix("bytes ")?.split_once('/')?;
        let (first, last) = span.split_once('-')?;
        let first = first.parse::<u64>().ok()?;
        let last = last.parse::<u64>().ok()?;
        let total = total.parse::<u64>().ok()?;
        (first <= last && last < total).then(|| Self { bytes: first..last + 1, total })
    }
}

#[derive(Clone, Debug)]
pub struct Cached {
    headers: HttpResponseHeaders,
    request_time: i64,
    response_time: i64,
    vary: Option<Vary>,
}

impl Cached {
    fn from_response<'a>(headers: &HttpResponseHeaders, field: impl Fn(&[u8]) -> Option<&'a [u8]>, request_time: i64, response_time: i64) -> Self {
        Self { headers: filter_transient(headers), request_time, response_time, vary: vary_of(headers, field) }
    }

    /// Captures a complete 200 GET for reuse. Times are Unix microseconds.
    pub fn complete_get<'a>(headers: &HttpResponseHeaders, field: impl Fn(&[u8]) -> Option<&'a [u8]>, request_time: i64, response_time: i64) -> Option<Self> {
        if headers.response_code() != 200 || has_no_store(headers) { return None; }
        Some(Self::from_response(headers, field, request_time, response_time))
    }

    /// Captures the cache policy for a validated 206 response. Times are Unix microseconds.
    pub fn partial_get<'a>(headers: &HttpResponseHeaders, field: impl Fn(&[u8]) -> Option<&'a [u8]>, request_time: i64, response_time: i64) -> Option<Self> {
        if headers.response_code() != 206 || has_no_store(headers) { return None; }
        Some(Self::from_response(headers, field, request_time, response_time))
    }

    /// Whether a matching GET can use the stored response without contacting its origin.
    pub fn fresh_for<'a>(&self, field: impl Fn(&[u8]) -> Option<&'a [u8]>, now: i64) -> bool {
        self.matches_vary(field)
            && headers::requires_validation(&self.headers, self.request_time, self.response_time, now) == Validation::None
    }

    /// The validators to send for a stale or nonmatching GET.
    pub fn validation_headers<'a>(&self, field: impl Fn(&[u8]) -> Option<&'a [u8]>) -> Headers {
        let mut headers = Headers::default();
        conditionalize(&self.headers, &mut headers, !self.matches_vary(field));
        headers
    }

    pub fn headers(&self) -> &HttpResponseHeaders { &self.headers }

    pub(crate) fn chromium_parts(&self) -> Option<(&HttpResponseHeaders, i64, i64, Option<VaryDigest>)> {
        if !matches!(self.headers.response_code(), 200 | 206) || self.has_vary() != self.vary.is_some() { return None; }
        let digest = self.vary.as_ref().map(|vary| match vary {
            Vary::Star => VaryDigest::Sha256([0; 32]),
            Vary::Fields(fields) => VaryDigest::Sha256(vary_sha256(fields.iter().map(|(_, value)| value.as_slice()))),
            Vary::Persisted(digest) => *digest,
        });
        Some((&self.headers, self.request_time, self.response_time, digest))
    }

    pub(crate) fn from_chromium(headers: &HttpResponseHeaders, request_time: i64, response_time: i64, digest: Option<VaryDigest>) -> Option<Self> {
        let has_vary = headers.enumerate_header(b"vary").next().is_some();
        if !matches!(headers.response_code(), 200 | 206) || has_no_store(headers) || has_vary != digest.is_some() { return None; }
        let vary = digest.map(|digest| {
            if headers.has_header_value(b"vary", b"*") { Vary::Star } else { Vary::Persisted(digest) }
        });
        let cached = Self { headers: filter_transient(headers), request_time, response_time, vary };
        (cached.has_vary() == digest.is_some()).then_some(cached)
    }

    fn has_vary(&self) -> bool { self.headers.enumerate_header(b"vary").next().is_some() }

    /// Whether the request selects the representation stored with this response.
    pub fn matches_vary<'a>(&self, field: impl Fn(&[u8]) -> Option<&'a [u8]>) -> bool {
        match &self.vary {
            None => true,
            Some(Vary::Star) => false,
            Some(Vary::Fields(fields)) => fields.iter().all(|(name, value)| field(name).unwrap_or_default() == value.as_slice()),
            Some(Vary::Persisted(digest)) => {
                let values = self.headers.enumerate_header(b"vary").map(|name| field(name).unwrap_or_default());
                match digest {
                    VaryDigest::Sha256(expected) => vary_sha256(values) == *expected,
                    VaryDigest::Md5(expected) => vary_md5(values) == *expected,
                }
            }
        }
    }

    pub fn metadata_length(&self) -> usize { serialize(self).len() }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Vary {
    Star,
    Fields(Vec<(Vec<u8>, Vec<u8>)>),
    Persisted(VaryDigest),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VaryDigest {
    Sha256([u8; 32]),
    Md5([u8; 16]),
}

enum Body {
    None,
    Literal(Vec<u8>),
    Stored { key: String, offset: u64, length: usize },
}

struct Decision {
    headers: HttpResponseHeaders,
    body: Body,
    doom_at_body: Option<String>,
    was_cached: bool,
    network_accessed: bool,
    async_revalidation: bool,
}

enum Outcome {
    Response(Decision),
    Error(i32, Option<String>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    None,
    Read,
    Update,
    ReadWrite,
    Write,
}

impl Mode {
    fn reads(self) -> bool {
        matches!(self, Mode::Read | Mode::Update | Mode::ReadWrite)
    }
    fn writes(self) -> bool {
        matches!(self, Mode::Update | Mode::ReadWrite | Mode::Write)
    }
}

enum Retry {
    Restart,
    Fail(i32),
    FailDeferred(i32, String),
}

#[derive(Clone, Copy, Debug, Default)]
struct Flags {
    bypass: bool,
    validate: bool,
    disable: bool,
    only_from_cache: bool,
    support_async: bool,
}

#[derive(Clone, Debug, Default)]
struct External {
    etag: Option<Vec<u8>>,
    last_modified: Option<Vec<u8>>,
    invalid: bool,
}

impl External {
    fn present(&self) -> bool {
        self.etag.is_some() || self.last_modified.is_some() || self.invalid
    }

    fn matches(&self, cached: &HttpResponseHeaders) -> bool {
        for (value, related) in [(&self.etag, &b"etag"[..]), (&self.last_modified, b"last-modified")] {
            let Some(value) = value else { continue };
            if let Some(candidate) = cached.enumerate_header(related).next() {
                if candidate != value.as_slice() {
                    return false;
                }
            }
        }
        true
    }
}

fn effective_flags(request: &Request) -> Flags {
    let mut flags = Flags {
        bypass: request.load_flags & load_flags::BYPASS_CACHE != 0,
        validate: request.load_flags & load_flags::VALIDATE_CACHE != 0,
        disable: request.load_flags & load_flags::DISABLE_CACHE != 0,
        only_from_cache: request.load_flags & load_flags::ONLY_FROM_CACHE != 0,
        support_async: request.load_flags & load_flags::SUPPORT_ASYNC_REVALIDATION != 0,
    };
    if request.headers.has(b"if-unmodified-since") || request.headers.has(b"if-match") || request.headers.has(b"if-range") {
        flags.disable = true;
    } else if request.headers.has_value_token(b"cache-control", b"no-cache") || request.headers.has_value_token(b"pragma", b"no-cache") {
        flags.bypass = true;
    } else if request.headers.has_value_token(b"cache-control", b"max-age=0") {
        flags.validate = true;
    }
    flags
}

fn external_validation(headers: &Headers) -> External {
    let mut external = External::default();
    for (name, target) in [(&b"if-none-match"[..], &mut external.etag), (b"if-modified-since", &mut external.last_modified)] {
        let Some(value) = headers.get(name) else { continue };
        if value.is_empty() {
            external.invalid = true;
        } else {
            *target = Some(value.to_vec());
        }
    }
    external
}

fn prepare_range(headers: &Headers, method: &str, flags: &mut Flags) -> Option<Partial> {
    let value = headers.get(b"Range")?;
    if flags.disable {
        return None;
    }
    if method != "GET" {
        flags.disable = true;
        return None;
    }
    match ByteRange::parse(value) {
        Some(span) => Some(Partial { span, saved: headers.clone() }),
        None => {
            flags.disable = true;
            None
        }
    }
}

fn requires_validation(cached: &Cached, flags: &Flags, now: i64) -> Validation {
    if flags.validate {
        return Validation::Synchronous;
    }
    headers::requires_validation(&cached.headers, cached.request_time, cached.response_time, now)
}

fn conditionalize(cached: &HttpResponseHeaders, conditional: &mut Headers, vary_mismatch: bool) -> bool {
    if !matches!(cached.response_code(), 200 | 206) {
        return false;
    }
    let (etag, mut last_modified) = headers::validators(cached);
    if vary_mismatch {
        last_modified = None;
        if etag.is_none() {
            return false;
        }
    }
    if etag.is_none() && last_modified.is_none() {
        return false;
    }
    if let Some(etag) = etag {
        conditional.set(b"If-None-Match", &etag);
    }
    if let Some(last_modified) = last_modified {
        conditional.set(b"If-Modified-Since", &last_modified);
    }
    true
}

fn vary_of<'a>(headers: &HttpResponseHeaders, field: impl Fn(&[u8]) -> Option<&'a [u8]>) -> Option<Vary> {
    let names: Vec<Vec<u8>> = headers.enumerate_header(b"vary").map(<[u8]>::to_vec).collect();
    if names.is_empty() {
        return None;
    }
    if names.iter().any(|name| name == b"*") {
        return Some(Vary::Star);
    }
    Some(Vary::Fields(
        names
            .into_iter()
            .map(|name| {
                let value = field(&name).unwrap_or_default().to_vec();
                (name, value)
            })
            .collect(),
    ))
}

fn vary_sha256<'a>(values: impl Iterator<Item = &'a [u8]>) -> [u8; 32] {
    let mut hash = Sha256::new();
    update_vary_hash(values, |bytes| hash.update(bytes));
    let HashOutput::Sha256(digest) = hash.finish() else { unreachable!("SHA-256 yields a SHA-256 digest"); };
    digest
}

fn vary_md5<'a>(values: impl Iterator<Item = &'a [u8]>) -> [u8; 16] {
    use md5::Digest;
    let mut hash = md5::Md5::new();
    update_vary_hash(values, |bytes| hash.update(bytes));
    hash.finalize().into()
}

fn update_vary_hash<'a>(values: impl Iterator<Item = &'a [u8]>, mut update: impl FnMut(&[u8])) {
    for value in values {
        update(value);
        update(b"\n");
    }
}

fn body_is_too_large(backend: &dyn Backend, body_length: usize) -> bool {
    let max_file_size = backend.max_file_size();
    max_file_size >= 0 && body_length as i64 > max_file_size
}

fn has_no_store(headers: &HttpResponseHeaders) -> bool {
    headers.has_header_value(b"cache-control", b"no-store")
}

/// Headers Chromium does not store with a cached response.
fn filter_transient(headers: &HttpResponseHeaders) -> HttpResponseHeaders {
    // `content-range` survives because Chromium's filter set stores the name
    // with capitals while the lookup lowercases it.
    const DROPPED: [&[u8]; 12] = [
        b"set-cookie",
        b"set-cookie2",
        b"clear-site-data",
        b"www-authenticate",
        b"proxy-authenticate",
        b"connection",
        b"proxy-connection",
        b"keep-alive",
        b"trailer",
        b"transfer-encoding",
        b"upgrade",
        b"strict-transport-security",
    ];
    let mut dropped: Vec<Vec<u8>> = DROPPED.iter().map(|name| name.to_vec()).collect();
    for value in headers.enumerate_header(b"cache-control") {
        let Some(rest) = strip_prefix_ignore_case(value, b"no-cache=\"") else { continue };
        if !rest.ends_with(b"\"") {
            continue;
        }
        for name in rest[..rest.len() - 1].split(|byte| *byte == b',') {
            let name = name.trim_ascii();
            if !name.is_empty() {
                dropped.push(name.to_ascii_lowercase());
            }
        }
    }
    let kept: Vec<(Vec<u8>, Vec<u8>)> = headers
        .header_lines()
        .into_iter()
        .filter(|(name, _)| !dropped.iter().any(|drop| drop.eq_ignore_ascii_case(name)))
        .map(|(name, value)| (name.to_vec(), value.to_vec()))
        .collect();
    headers::build(headers.status_line(), &kept)
}

fn strip_prefix_ignore_case<'a>(value: &'a [u8], prefix: &[u8]) -> Option<&'a [u8]> {
    if value.len() >= prefix.len() && value[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&value[prefix.len()..])
    } else {
        None
    }
}

fn parse_status(response: &NetResponse) -> Result<HttpResponseHeaders, i32> {
    let mut raw = Vec::new();
    raw.extend_from_slice(response.status.as_bytes());
    for (name, value) in &response.headers {
        raw.extend_from_slice(b"\r\n");
        raw.extend_from_slice(name);
        raw.extend_from_slice(b": ");
        raw.extend_from_slice(value);
    }
    raw.extend_from_slice(b"\r\n\r\n");
    HttpResponseHeaders::try_to_create(&raw).ok_or(error::FAILED)
}

fn serialize(cached: &Cached) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(1);
    let status = cached.headers.status_line();
    out.extend_from_slice(&(status.len() as u16).to_be_bytes());
    out.extend_from_slice(status);
    let lines = headers::lines(&cached.headers);
    out.extend_from_slice(&(lines.len() as u16).to_be_bytes());
    for (name, value) in lines {
        out.extend_from_slice(&(name.len() as u16).to_be_bytes());
        out.extend_from_slice(&name);
        out.extend_from_slice(&(value.len() as u16).to_be_bytes());
        out.extend_from_slice(&value);
    }
    out.extend_from_slice(&cached.request_time.to_be_bytes());
    out.extend_from_slice(&cached.response_time.to_be_bytes());
    match &cached.vary {
        None => out.push(0),
        Some(Vary::Star) => out.push(1),
        Some(Vary::Fields(fields)) => {
            out.push(2);
            out.extend_from_slice(&(fields.len() as u16).to_be_bytes());
            for (name, value) in fields {
                out.extend_from_slice(&(name.len() as u16).to_be_bytes());
                out.extend_from_slice(name);
                out.extend_from_slice(&(value.len() as u16).to_be_bytes());
                out.extend_from_slice(value);
            }
        }
        Some(Vary::Persisted(VaryDigest::Sha256(digest))) => {
            out.push(3);
            out.extend_from_slice(digest);
        }
        Some(Vary::Persisted(VaryDigest::Md5(digest))) => {
            out.push(4);
            out.extend_from_slice(digest);
        }
    }
    out
}

fn deserialize(data: &[u8]) -> Option<Cached> {
    let mut reader = Slice::new(data);
    if reader.u8()? != 1 {
        return None;
    }
    let status_len = reader.u16()? as usize;
    let status = reader.bytes(status_len)?.to_vec();
    let count = reader.u16()?;
    let mut lines = Vec::new();
    for _ in 0..count {
        let name_len = reader.u16()? as usize;
        let name = reader.bytes(name_len)?.to_vec();
        let value_len = reader.u16()? as usize;
        let value = reader.bytes(value_len)?.to_vec();
        lines.push((name, value));
    }
    let request_time = reader.i64()?;
    let response_time = reader.i64()?;
    let vary = match reader.u8()? {
        0 => None,
        1 => Some(Vary::Star),
        2 => {
            let count = reader.u16()?;
            let mut fields = Vec::new();
            for _ in 0..count {
                let name_len = reader.u16()? as usize;
                let name = reader.bytes(name_len)?.to_vec();
                let value_len = reader.u16()? as usize;
                let value = reader.bytes(value_len)?.to_vec();
                fields.push((name, value));
            }
            Some(Vary::Fields(fields))
        }
        3 => Some(Vary::Persisted(VaryDigest::Sha256(reader.bytes(32)?.try_into().ok()?))),
        4 => Some(Vary::Persisted(VaryDigest::Md5(reader.bytes(16)?.try_into().ok()?))),
        _ => return None,
    };
    Some(Cached { headers: headers::build(&status, &lines), request_time, response_time, vary })
}

struct Slice<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Slice<'a> {
    fn new(data: &'a [u8]) -> Slice<'a> {
        Slice { data, at: 0 }
    }
    fn bytes(&mut self, count: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(count)?;
        let slice = self.data.get(self.at..end)?;
        self.at = end;
        Some(slice)
    }
    fn u8(&mut self) -> Option<u8> {
        self.bytes(1).map(|bytes| bytes[0])
    }
    fn u16(&mut self) -> Option<u16> {
        let bytes = self.bytes(2)?;
        Some(u16::from_be_bytes([bytes[0], bytes[1]]))
    }
    fn i64(&mut self) -> Option<i64> {
        let bytes = self.bytes(8)?;
        Some(i64::from_be_bytes(bytes.try_into().ok()?))
    }
}

pub fn error_name(error: i32) -> &'static str {
    match error {
        0 => "OK",
        -2 => "ERR_FAILED",
        -3 => "ERR_ABORTED",
        -4 => "ERR_INVALID_ARGUMENT",
        -7 => "ERR_TIMED_OUT",
        -9 => "ERR_UNEXPECTED",
        -12 => "ERR_INSUFFICIENT_RESOURCES",
        -100 => "ERR_CONNECTION_CLOSED",
        -101 => "ERR_CONNECTION_RESET",
        -354 => "ERR_CONTENT_LENGTH_MISMATCH",
        -400 => "ERR_CACHE_MISS",
        -401 => "ERR_CACHE_READ_FAILURE",
        -402 => "ERR_CACHE_WRITE_FAILURE",
        -403 => "ERR_CACHE_OPERATION_NOT_SUPPORTED",
        -404 => "ERR_CACHE_OPEN_FAILURE",
        -405 => "ERR_CACHE_CREATE_FAILURE",
        -406 => "ERR_CACHE_RACE",
        -409 => "ERR_CACHE_LOCK_TIMEOUT",
        -410 => "ERR_CACHE_AUTH_FAILURE_AFTER_READ",
        -411 => "ERR_CACHE_ENTRY_NOT_SUITABLE",
        -412 => "ERR_CACHE_DOOM_FAILURE",
        -413 => "ERR_CACHE_OPEN_OR_CREATE_FAILURE",
        _ => "ERR_UNKNOWN",
    }
}

pub fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}
