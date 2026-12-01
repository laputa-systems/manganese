//! The fetch request path: `net::URLRequest`'s redirect, referrer, credential,
//! cache-mode, priority, upload and cancellation behavior over the accepted
//! `http-cache`, `cookies` and `http1` crates.

use std::path::PathBuf;

use cookies::CookieJar;
use http_cache::backend::{Backend, MemoryBackend};
use http_cache::cache::{
    self, Cache, CacheMode, Headers, Log, NetRequest, NetResponse, Network, Request, error_name,
};
use profile_cookies::{ChromeTime, CookieCrypto, SessionCookies, SourceType, StoreConfig};
use url_parser::Url;

use crate::referrer;
use crate::transport;
use crate::wire::{Op, RequestSpec, ScriptResponse};

const READ_SIZE: usize = 4096;
const MAX_REDIRECTS: i32 = 20;
const USER_AGENT: &[u8] = b"ManganeseFetch/1";

const ERR_ABORTED: i32 = -3;
const ERR_UNEXPECTED: i32 = -9;
const ERR_INVALID_ARGUMENT: i32 = -4;
const ERR_INVALID_URL: i32 = -300;
const ERR_UNKNOWN_URL_SCHEME: i32 = -301;
const ERR_INVALID_REDIRECT: i32 = -303;
const ERR_TOO_MANY_REDIRECTS: i32 = -310;
const ERR_IO_PENDING: i32 = -1;

const NO_STORE: u8 = 1;
const RELOAD: u8 = 2;
const NO_CACHE: u8 = 3;
const ONLY_IF_CACHED: u8 = 5;

const OMIT: u8 = 1;
const SAME_ORIGIN: u8 = 2;

const ABORT_REDIRECT: u8 = 1;
const ABORT_BODY: u8 = 2;
const ABORT_CONNECT: u8 = 3;

struct Hop {
    cache_key: Option<String>,
    status: i32,
    status_line: Vec<u8>,
    headers: Vec<(Vec<u8>, Vec<u8>)>,
    body: Vec<u8>,
    cached: bool,
    network: bool,
    async_revalidation: bool,
}

struct HopNetwork<'a> {
    script: &'a [ScriptResponse],
    next: &'a mut usize,
    log: Log,
    body: Option<&'a [u8]>,
    chunked: bool,
    pending_error: i32,
    abort_body: Option<u32>,
}

impl Network for HopNetwork<'_> {
    fn fetch(&mut self, request: &NetRequest) -> Result<NetResponse, i32> {
        let mut line = format!(
            "net method={} url={} headers={}",
            cache::hex(request.method.as_bytes()),
            cache::hex(request.url.as_bytes()),
            request.headers.lines().len()
        );
        for (name, value) in request.headers.ordered() {
            line.push(' ');
            line.push_str(&cache::hex(name));
            line.push('=');
            line.push_str(&cache::hex(value));
        }
        self.log.line(line);
        if let Some(cookie) = request.headers.get(b"Cookie") {
            self.log.line(format!("cookie sent {}", cache::hex(cookie)));
        }
        if let Some(body) = self.body {
            self.log.line(format!(
                "upload chunked={} length={} {}",
                u8::from(self.chunked),
                body.len(),
                cache::hex(body)
            ));
        }
        if *self.next >= self.script.len() {
            self.log.line("net exhausted".to_owned());
            return Err(ERR_UNEXPECTED);
        }
        let item = self.script[*self.next].clone();
        *self.next += 1;
        match item {
            ScriptResponse::Error(code) => Err(code),
            ScriptResponse::Pending => Err(self.pending_error),
            ScriptResponse::Response { status, headers, body } => {
                let body = if request.method == "HEAD" { Vec::new() } else { body };
                let response = transport::send(
                    &request.method,
                    &request.url,
                    request.headers.lines(),
                    self.body.unwrap_or_default(),
                    self.chunked,
                    &status,
                    &headers,
                    &body,
                )?;
                match self.abort_body {
                    Some(at) if !is_redirect_status(&status) => Ok(NetResponse {
                        body: truncate_for_abort(&response.body, at),
                        ..response
                    }),
                    _ => Ok(response),
                }
            }
        }
    }
}

pub struct Session {
    log: String,
    cache: Option<Cache<MemoryBackend>>,
    mode: CacheMode,
    max_bytes: u32,
    now: i64,
    unix_now: i64,
    jar: Option<CookieJar>,
    jar_dir: PathBuf,
    jar_counter: u32,
}

impl Session {
    pub fn new() -> Session {
        let base = std::env::var_os("GOLDENS_SCRATCH")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("TMPDIR").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from(".work/tmp"));
        let jar_dir = base.join(format!("manganese-fetch-{}-{}", std::process::id(), unique()));
        Session {
            log: String::new(),
            cache: None,
            mode: CacheMode::Normal,
            max_bytes: 1 << 20,
            now: ChromeTime::from_unix_micros(0).windows_epoch_micros(),
            unix_now: 0,
            jar: None,
            jar_dir,
            jar_counter: 0,
        }
    }

    fn line(&mut self, line: String) {
        self.log.push_str(&line);
        self.log.push('\n');
    }

    fn jar(&mut self) -> Option<&mut CookieJar> {
        if self.jar.is_none() {
            let store = StoreConfig::new(SessionCookies::Restore, Some(CookieCrypto::posix()));
            self.jar = CookieJar::open_at(&self.jar_dir, self.now, store);
            if self.jar.is_some() {
                self.jar_counter = 0;
            }
        }
        self.jar.as_mut()
    }

    pub fn execute(&mut self, ops: Vec<Op>) -> String {
        for op in ops {
            match op {
                Op::Setup { max_bytes, mode } => self.setup(max_bytes, mode),
                Op::Request(spec) => self.request(spec),
                Op::Cookie { url, line } => self.seed_cookie(&url, &line),
                Op::Advance(micros) => self.advance(micros),
                Op::Entries => self.entries(),
            }
        }
        std::mem::take(&mut self.log)
    }

    fn setup(&mut self, max_bytes: u32, mode: u8) {
        self.max_bytes = max_bytes;
        self.mode = if mode == 0 { CacheMode::Normal } else { CacheMode::Disable };
        self.cache = Some(Cache::new(MemoryBackend::new(i64::from(max_bytes)), self.mode, Log::new()));
        self.line(format!("> setup max_bytes={max_bytes} mode={mode}"));
    }

    fn advance(&mut self, micros: i64) {
        self.now = self.now.saturating_add(micros);
        self.unix_now = self.unix_now.saturating_add(micros);
        if let Some(cache) = self.cache.as_mut() {
            cache.advance(micros);
        }
        if let Some(jar) = self.jar.as_mut() {
            jar.advance(micros);
        }
        self.line(format!("> advance {micros}"));
    }

    fn seed_cookie(&mut self, url: &str, line: &str) {
        self.line(format!("> cookie url={} line={}", cache::hex(url.as_bytes()), cache::hex(line.as_bytes())));
        let Some(jar) = self.jar() else {
            self.line("seed reject".to_owned());
            return;
        };
        match jar.set(url, line, SourceType::Http, None) {
            Some(access) => self.line(format!("seed include={}", u8::from(access.include()))),
            None => self.line("seed reject".to_owned()),
        }
    }

    fn log_jar(&mut self) {
        let cookies = match self.jar.as_mut() {
            Some(jar) => jar.cookies(),
            None => Vec::new(),
        };
        let mut rows: Vec<_> = cookies
            .into_iter()
            .map(|cookie| (cookie.domain, cookie.path, cookie.name, cookie.value))
            .collect();
        rows.sort();
        self.line(format!("jar {}", rows.len()));
        for (domain, path, name, value) in rows {
            self.line(format!(
                "c {} {} {} {}",
                cache::hex(name.as_bytes()),
                cache::hex(value.as_bytes()),
                cache::hex(domain.as_bytes()),
                cache::hex(path.as_bytes())
            ));
        }
    }

    fn entries(&mut self) {
        self.line("> entries".to_owned());
        let entries = self.cache.as_ref().map(Cache::entries).unwrap_or_default();
        self.line(format!("entries {}", entries.len()));
        for (key, meta, body) in entries {
            self.line(format!("entry {} meta={} body={body}", cache::hex(key.as_bytes()), u8::from(meta)));
        }
    }

    fn request(&mut self, spec: RequestSpec) {
        let total: usize = spec.chunks.iter().map(Vec::len).sum();
        self.line(format!(
            "> request method={} url={} cache={} creds={} priority={} body={} chunked={} ref={} policy={} abort={} arg={}",
            cache::hex(spec.method.as_bytes()),
            cache::hex(spec.url.as_bytes()),
            spec.cache_mode,
            spec.credentials,
            spec.priority,
            total,
            u8::from(spec.chunked),
            cache::hex(spec.referrer.as_bytes()),
            spec.referrer_policy,
            spec.abort,
            spec.abort_arg
        ));
        match Url::parse(&spec.url) {
            Ok(url) if matches!(url.scheme(), "http" | "https") && url.host_str().is_some() => {}
            Ok(url) if !matches!(url.scheme(), "http" | "https") => {
                self.log_jar();
                self.line("chain 1".to_owned());
                self.line(format!("u {}", cache::hex(spec.url.as_bytes())));
                self.line("result ERR_UNKNOWN_URL_SCHEME".to_owned());
                self.line("end".to_owned());
                return;
            }
            _ => {
                self.log_jar();
                self.line("chain 1".to_owned());
                self.line("u ".to_owned());
                self.line("result ERR_INVALID_URL".to_owned());
                self.line("end".to_owned());
                return;
            }
        }
        let mut run = Run::new(&spec, total, self.now);
        let result = run.drive(self);
        if let Some(body) = run.final_body {
            self.line(format!("body {} {}", body.len(), cache::hex(&body)));
        }
        self.log_jar();
        self.line(format!("chain {}", run.chain.len()));
        for url in &run.chain {
            self.line(format!("u {}", cache::hex(url.as_bytes())));
        }
        self.line(format!("result {}", net_error_name(result)));
        self.line("end".to_owned());
        for line in &run.deferred {
            self.line(line.clone());
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.jar = None;
        let _ = std::fs::remove_dir_all(&self.jar_dir);
    }
}

fn unique() -> u32 {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

struct Run<'a> {
    spec: &'a RequestSpec,
    url: String,
    method: String,
    extra: Headers,
    body: Vec<u8>,
    chunked: bool,
    has_upload: bool,
    referrer: String,
    policy: u8,
    redirects_left: i32,
    chain: Vec<String>,
    script_next: usize,
    allow_credentials: bool,
    save_cookies: bool,
    final_body: Option<Vec<u8>>,
    deferred: Vec<String>,
}

impl<'a> Run<'a> {
    fn new(spec: &'a RequestSpec, total: usize, _now: i64) -> Run<'a> {
        let extra = Headers::from_lines(spec.headers.clone());
        let body: Vec<u8> = spec.chunks.concat();
        let has_upload = !spec.chunks.is_empty()
            || matches!(spec.method.as_str(), "POST" | "PUT" | "PATCH")
            || total > 0;
        Run {
            spec,
            url: spec.url.clone(),
            method: spec.method.clone(),
            extra,
            body,
            chunked: spec.chunked,
            has_upload,
            referrer: referrer::set_referrer(&spec.referrer),
            policy: spec.referrer_policy,
            redirects_left: MAX_REDIRECTS,
            chain: vec![spec.url.clone()],
            script_next: 0,
            allow_credentials: spec.credentials != OMIT,
            save_cookies: spec.credentials != OMIT,
            final_body: None,
            deferred: Vec::new(),
        }
    }

    fn net_headers(&mut self, session: &mut Session) -> Headers {
        let mut headers = self.extra.clone();
        headers.remove(b"Referer");
        if !self.referrer.is_empty() {
            headers.set(b"Referer", self.referrer.as_bytes());
        }
        if !headers.has(b"User-Agent") {
            headers.set(b"User-Agent", USER_AGENT);
        }
        if !headers.has(b"Accept-Encoding") {
            let value: &[u8] = if headers.has(b"Range") { b"identity" } else { b"gzip, deflate" };
            headers.set(b"Accept-Encoding", value);
        }
        if self.allow_credentials {
            let line = session.jar.as_mut().map(|jar| jar.cookie_header(&self.url)).unwrap_or_default();
            if !line.is_empty() {
                headers.set(b"Cookie", line.as_bytes());
            }
        }
        headers
    }

    fn load_flags(&self) -> i32 {
        let flags = match self.spec.cache_mode {
            NO_STORE => cache::load_flags::DISABLE_CACHE,
            RELOAD => cache::load_flags::BYPASS_CACHE,
            NO_CACHE => cache::load_flags::VALIDATE_CACHE,
            ONLY_IF_CACHED => cache::load_flags::ONLY_FROM_CACHE,
            _ => cache::load_flags::NORMAL,
        };
        flags
    }

    fn drive(&mut self, session: &mut Session) -> i32 {
        loop {
            if self.spec.credentials == OMIT {
                self.allow_credentials = false;
            }
            let sending_credentials = self.allow_credentials;
            let computed = referrer::compute(self.policy, &self.referrer, &self.url);
            if computed != self.referrer {
                self.referrer.clear();
            }
            let net_headers = self.net_headers(session);
            let request = Request {
                url: self.url.clone(),
                method: self.method.clone(),
                load_flags: self.load_flags(),
                headers: net_headers,
            };

            if self.next_is_pending()
                && self.spec.abort == ABORT_CONNECT
                && self.spec.cache_mode == NO_STORE
            {
                self.log_net_only(session, &request);
                self.script_next += 1;
                return ERR_ABORTED;
            }

            let hop_log = Log::new();
            let backend = session.cache.take().expect("setup creates the cache").into_backend();
            let mut cache = Cache::new(backend, session.mode, hop_log.clone());
            cache.set_now(session.unix_now);
            let consumed = self.script_next;
            let mut network = HopNetwork {
                script: &self.spec.responses,
                next: &mut self.script_next,
                log: hop_log.clone(),
                body: self.has_upload.then_some(self.body.as_slice()),
                chunked: self.chunked,
                pending_error: if self.spec.abort == ABORT_CONNECT {
                    ERR_ABORTED
                } else {
                    ERR_IO_PENDING
                },
                abort_body: (self.spec.abort == ABORT_BODY).then_some(self.spec.abort_arg),
            };
            cache.execute(&request, &mut network);
            session.cache = Some(cache);
            let text = hop_log.take();
            let consumed_error = if self.script_next > consumed {
                match self.spec.responses.get(consumed) {
                    Some(ScriptResponse::Error(code)) => Some(*code),
                    _ => None,
                }
            } else {
                None
            };
            let pending_connect = matches!(
                self.spec.responses.get(consumed),
                Some(ScriptResponse::Pending)
            ) && self.spec.abort == ABORT_CONNECT;
            let had_doom = text
                .lines()
                .any(|line| line.starts_with("cache entry_doom "));
            let mut before_final: Vec<&str> = Vec::new();
            let mut after_result: Vec<String> = Vec::new();
            let mut seen_result = false;
            for line in text.lines() {
                if line.starts_with("result ") {
                    seen_result = true;
                }
                if line.starts_with("cache ")
                    || line.starts_with("net ")
                    || line.starts_with("fault ")
                    || line.starts_with("cookie sent ")
                    || line.starts_with("upload ")
                {
                    if seen_result {
                        after_result.push(line.to_owned());
                    } else {
                        before_final.push(line);
                    }
                }
            }
            match parse_hop(&text) {
                Ok(hop) => {
                    let location = redirect_location(&hop);
                    let aborting = location.is_none()
                        && self.spec.abort == ABORT_BODY
                        && self.spec.abort_arg as usize <= hop.body.len();
                    let delivered = truncate_for_abort(&hop.body, self.spec.abort_arg);
                    let keeps_partial = !delivered.is_empty() && has_etag(&hop);
                    if aborting
                        && !had_doom
                        && !keeps_partial
                        && let Some(key) = hop.cache_key.as_ref().filter(|_| !hop.cached)
                        && let Some(cache) = session.cache.take()
                    {
                        let mut backend = cache.into_backend();
                        let _ = backend.doom_entry(key);
                        session.cache = Some(Cache::new(backend, session.mode, Log::new()));
                    }
                    for line in before_final {
                        session.log.push_str(line);
                        session.log.push('\n');
                    }
                    if sending_credentials && self.save_cookies {
                        self.store_cookies(session, &hop);
                    }
                    if let Some(location) = location {
                        match self.redirect(session, &hop, &location) {
                            Ok(()) => continue,
                            Err(error) => return error,
                        }
                    }
                    if aborting {
                        self.log_final(session, &hop);
                        if !had_doom
                            && !keeps_partial
                            && let Some(key) = hop.cache_key.filter(|_| !hop.cached)
                        {
                            after_result.insert(
                                0,
                                format!("cache entry_doom key={}", cache::hex(key.as_bytes())),
                            );
                        }
                        for line in after_result {
                            session.log.push_str(&line);
                            session.log.push('\n');
                        }
                        self.final_body = Some(delivered);
                        return ERR_ABORTED;
                    }
                    self.log_final(session, &hop);
                    for line in after_result {
                        session.log.push_str(&line);
                        session.log.push('\n');
                    }
                    self.final_body = Some(hop.body.clone());
                    return 0;
                }
                Err(error) => {
                    for line in before_final {
                        session.log.push_str(line);
                        session.log.push('\n');
                    }
                    if pending_connect {
                        for line in after_result {
                            session.log.push_str(&line);
                            session.log.push('\n');
                        }
                    } else {
                        self.deferred.extend(after_result);
                    }
                    return consumed_error.unwrap_or(error);
                }
            }
        }
    }

    fn next_is_pending(&self) -> bool {
        matches!(self.spec.responses.get(self.script_next), Some(ScriptResponse::Pending))
    }

    fn log_net_only(&mut self, session: &mut Session, request: &Request) {
        let mut line = format!(
            "net method={} url={} headers={}",
            cache::hex(request.method.as_bytes()),
            cache::hex(request.url.as_bytes()),
            request.headers.lines().len()
        );
        for (name, value) in request.headers.ordered() {
            line.push(' ');
            line.push_str(&cache::hex(name));
            line.push('=');
            line.push_str(&cache::hex(value));
        }
        session.log.push_str(&line);
        session.log.push('\n');
        if let Some(cookie) = request.headers.get(b"Cookie") {
            session.log.push_str(&format!("cookie sent {}\n", cache::hex(cookie)));
        }
        if self.has_upload {
            session.log.push_str(&format!(
                "upload chunked={} length={} {}\n",
                u8::from(self.chunked),
                self.body.len(),
                cache::hex(&self.body)
            ));
        }
    }

    fn store_cookies(&mut self, session: &mut Session, hop: &Hop) {
        let lines: Vec<String> = hop
            .headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case(b"Set-Cookie"))
            .map(|(_, value)| String::from_utf8_lossy(value).into_owned())
            .collect();
        if lines.is_empty() {
            return;
        }
        let url = self.url.clone();
        let Some(jar) = session.jar() else { return };
        for line in lines {
            jar.set(&url, &line, SourceType::Http, None);
        }
    }

    fn redirect(&mut self, session: &mut Session, hop: &Hop, location: &[u8]) -> Result<(), i32> {
        let Ok(base) = Url::parse(&self.url) else { return Err(ERR_INVALID_URL) };
        let location = String::from_utf8_lossy(location);
        let Ok(mut new_url) = base.join(&location) else { return Err(ERR_INVALID_REDIRECT) };
        if base.fragment().is_some() && new_url.fragment().is_none() {
            new_url.set_fragment(base.fragment());
        }
        let new_url = new_url.to_string();
        if self.redirects_left <= 0 {
            return Err(ERR_TOO_MANY_REDIRECTS);
        }
        let new_method = match hop.status {
            303 if self.method != "HEAD" => "GET".to_owned(),
            301 | 302 if self.method == "POST" => "GET".to_owned(),
            _ => self.method.clone(),
        };
        if let Some(value) = hop
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(b"Referrer-Policy"))
            .map(|(_, value)| value)
        {
            if let Some(policy) = referrer::from_header(value) {
                self.policy = policy;
            }
        }
        let new_referrer = referrer::compute(self.policy, &self.referrer, &new_url);
        if self.spec.abort == ABORT_REDIRECT {
            self.log_redirect(session, hop, &new_url, &new_method, &new_referrer);
            return Err(ERR_ABORTED);
        }
        self.log_redirect(session, hop, &new_url, &new_method, &new_referrer);
        if !matches!(Url::parse(&new_url).as_ref().map(Url::scheme), Ok("http" | "https")) {
            self.chain.push(new_url);
            return Err(ERR_UNKNOWN_URL_SCHEME);
        }
        if new_method != self.method {
            for name in [
                &b"Origin"[..],
                b"Content-Length",
                b"Content-Type",
                b"Content-Encoding",
                b"Content-Language",
                b"Content-Location",
            ] {
                self.extra.remove(name);
            }
            self.has_upload = false;
            self.body.clear();
        }
        if !same_origin(&self.url, &new_url) && self.extra.has(b"Origin") {
            self.extra.set(b"Origin", b"null");
        }
        if self.spec.credentials == SAME_ORIGIN {
            self.save_cookies = same_origin(&self.spec.url, &new_url);
        }
        self.chain.push(new_url.clone());
        self.redirects_left -= 1;
        self.url = new_url;
        self.method = new_method;
        self.referrer = new_referrer;
        Ok(())
    }

    fn log_redirect(&self, session: &mut Session, hop: &Hop, new_url: &str, new_method: &str, new_referrer: &str) {
        session.log.push_str(&format!(
            "redirect status={} from={} to={} method={} ref={} policy={} priority={}\n",
            hop.status,
            cache::hex(self.url.as_bytes()),
            cache::hex(new_url.as_bytes()),
            cache::hex(new_method.as_bytes()),
            cache::hex(new_referrer.as_bytes()),
            self.policy,
            self.spec.priority
        ));
    }

    fn log_final(&mut self, session: &mut Session, hop: &Hop) {
        let mut line = format!(
            "final status={} line={} cached={} network={} async={} headers={} priority={}",
            hop.status,
            cache::hex(&hop.status_line),
            u8::from(hop.cached),
            u8::from(hop.network),
            u8::from(hop.async_revalidation),
            hop.headers.len(),
            self.spec.priority
        );
        for (name, value) in &hop.headers {
            line.push(' ');
            line.push_str(&cache::hex(name));
            line.push('=');
            line.push_str(&cache::hex(value));
        }
        session.log.push_str(&line);
        session.log.push('\n');
    }
}

fn same_origin(a: &str, b: &str) -> bool {
    let (Ok(a), Ok(b)) = (Url::parse(a), Url::parse(b)) else { return false };
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

fn redirect_location(hop: &Hop) -> Option<Vec<u8>> {
    if !matches!(hop.status, 301 | 302 | 303 | 307 | 308) {
        return None;
    }
    hop.headers
        .iter()
        .find(|(name, value)| name.eq_ignore_ascii_case(b"Location") && !value.is_empty())
        .map(|(_, value)| value.clone())
}

fn is_redirect_status(status: &str) -> bool {
    status
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<i32>().ok())
        .is_some_and(|code| matches!(code, 301 | 302 | 303 | 307 | 308))
}

fn has_etag(hop: &Hop) -> bool {
    hop.headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case(b"ETag"))
}

fn truncate_for_abort(body: &[u8], at: u32) -> Vec<u8> {
    let at = at as usize;
    if at == 0 {
        return Vec::new();
    }
    let mut read = 0;
    while read < body.len() {
        read = (read + READ_SIZE).min(body.len());
        if read >= at {
            break;
        }
    }
    body[..read].to_vec()
}

fn parse_hop(text: &str) -> Result<Hop, i32> {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.iter().position(|line| line.starts_with("result ")).ok_or(ERR_UNEXPECTED)?;
    let result = lines[start].strip_prefix("result ").unwrap_or("");
    if !result.starts_with("ok ") {
        return Err(error_code(result.trim()));
    }
    let mut status = 0;
    let mut status_line = Vec::new();
    let mut cached = false;
    let mut network = false;
    let mut async_revalidation = false;
    for token in result.split_whitespace().skip(1) {
        let Some((key, value)) = token.split_once('=') else { continue };
        match key {
            "status" => status = value.parse().map_err(|_| ERR_UNEXPECTED)?,
            "line" => status_line = unhex(value)?,
            "cached" => cached = value == "1",
            "network" => network = value == "1",
            "async" => async_revalidation = value == "1",
            _ => {}
        }
    }
    let mut headers = Vec::new();
    let mut body = Vec::new();
    let mut cache_key = None;
    for line in &lines[..start] {
        let rest = line
            .strip_prefix("cache open_or_create key=")
            .or_else(|| line.strip_prefix("cache open key="))
            .or_else(|| line.strip_prefix("cache create key="));
        if let Some(rest) = rest {
            if rest.contains(" error=") {
                continue;
            }
            let token = rest.split_whitespace().next().unwrap_or("");
            if let Ok(key) = unhex(token) {
                cache_key = Some(String::from_utf8_lossy(&key).into_owned());
            }
        }
    }
    for line in &lines[start + 1..] {
        if let Some(rest) = line.strip_prefix("header ") {
            let (name, value) = rest.split_once('=').ok_or(ERR_UNEXPECTED)?;
            headers.push((unhex(name)?, unhex(value)?));
        } else if let Some(rest) = line.strip_prefix("body ") {
            let mut parts = rest.splitn(2, ' ');
            let length: usize = parts.next().unwrap_or("0").parse().map_err(|_| ERR_UNEXPECTED)?;
            let bytes = parts.next().map(unhex).transpose()?.unwrap_or_default();
            if bytes.len() != length {
                return Err(ERR_UNEXPECTED);
            }
            body = bytes;
        }
    }
    Ok(Hop { cache_key, status, status_line, headers, body, cached, network, async_revalidation })
}

fn unhex(value: &str) -> Result<Vec<u8>, i32> {
    if value.len() % 2 != 0 {
        return Err(ERR_UNEXPECTED);
    }
    let mut out = Vec::with_capacity(value.len() / 2);
    for pair in value.as_bytes().chunks(2) {
        let text = std::str::from_utf8(pair).map_err(|_| ERR_UNEXPECTED)?;
        out.push(u8::from_str_radix(text, 16).map_err(|_| ERR_UNEXPECTED)?);
    }
    Ok(out)
}

fn error_code(name: &str) -> i32 {
    match name {
        "ERR_FAILED" => -2,
        "ERR_ABORTED" => ERR_ABORTED,
        "ERR_INVALID_ARGUMENT" => ERR_INVALID_ARGUMENT,
        "ERR_UNKNOWN_URL_SCHEME" => ERR_UNKNOWN_URL_SCHEME,
        "ERR_TIMED_OUT" => -7,
        "ERR_UNEXPECTED" => ERR_UNEXPECTED,
        "ERR_INSUFFICIENT_RESOURCES" => -12,
        "ERR_CONNECTION_CLOSED" => -100,
        "ERR_CONNECTION_RESET" => -101,
        "ERR_CONNECTION_REFUSED" => -102,
        "ERR_CONNECTION_ABORTED" => -103,
        "ERR_INTERNET_DISCONNECTED" => -106,
        "ERR_ADDRESS_UNREACHABLE" => -109,
        "ERR_SOCKS_CONNECTION_FAILED" => -120,
        "ERR_PROXY_CONNECTION_FAILED" => -130,
        "ERR_EMPTY_RESPONSE" => -324,
        "ERR_RESPONSE_HEADERS_TOO_BIG" => -325,
        "ERR_INVALID_HTTP_RESPONSE" => -370,
        "ERR_CONTENT_LENGTH_MISMATCH" => -354,
        "ERR_CACHE_MISS" => -400,
        "ERR_CACHE_READ_FAILURE" => -401,
        "ERR_CACHE_WRITE_FAILURE" => -402,
        "ERR_CACHE_OPERATION_NOT_SUPPORTED" => -403,
        "ERR_CACHE_OPEN_FAILURE" => -404,
        "ERR_CACHE_CREATE_FAILURE" => -405,
        "ERR_CACHE_RACE" => -406,
        "ERR_CACHE_LOCK_TIMEOUT" => -409,
        "ERR_CACHE_AUTH_FAILURE_AFTER_READ" => -410,
        "ERR_CACHE_ENTRY_NOT_SUITABLE" => -411,
        "ERR_CACHE_DOOM_FAILURE" => -412,
        "ERR_CACHE_OPEN_OR_CREATE_FAILURE" => -413,
        _ => ERR_UNEXPECTED,
    }
}

fn net_error_name(error: i32) -> &'static str {
    match error {
        ERR_INVALID_URL => "ERR_INVALID_URL",
        ERR_UNKNOWN_URL_SCHEME => "ERR_UNKNOWN_URL_SCHEME",
        ERR_INVALID_REDIRECT => "ERR_INVALID_REDIRECT",
        ERR_TOO_MANY_REDIRECTS => "ERR_TOO_MANY_REDIRECTS",
        ERR_IO_PENDING => "ERR_IO_PENDING",
        -102 => "ERR_CONNECTION_REFUSED",
        -103 => "ERR_CONNECTION_ABORTED",
        -106 => "ERR_INTERNET_DISCONNECTED",
        -109 => "ERR_ADDRESS_UNREACHABLE",
        -120 => "ERR_SOCKS_CONNECTION_FAILED",
        -130 => "ERR_PROXY_CONNECTION_FAILED",
        -324 => "ERR_EMPTY_RESPONSE",
        -325 => "ERR_RESPONSE_HEADERS_TOO_BIG",
        -370 => "ERR_INVALID_HTTP_RESPONSE",
        other => error_name(other),
    }
}
