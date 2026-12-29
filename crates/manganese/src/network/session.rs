use std::cell::RefCell;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

use cookies::{CookieChange, CookieJar, PendingCookieOperation, StagedCookieError, StagedCookieJar};
use debugger_cookies::{Operation, Reply};
use devtools_endpoint::endpoint::{CacheEvictions, CachePolicy};
use devtools_endpoint::cookie_access::{CookieCommand, CookieError, CookieQueries, CookieReply};
use http1::response_headers::HttpResponseHeaders;
use profile_cookies::{BootstrapLimits, CanonicalCookie, ChromeTime, CookieMutation, CookieStore, SessionCookies, StoreConfig};
use url_parser::Url;

const SET_COOKIE_FIELDS: usize = 128;
const COOKIES_PER_DOMAIN: usize = 180;
const COOKIES_PER_SESSION: usize = 3000;
const COMMIT_BATCH: usize = 512;
const BOOTSTRAP_ROWS: usize = 4096;
const BOOTSTRAP_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone)]
pub struct Session {
    jar: Rc<RefCell<Owner>>,
    pub(super) cache: Rc<RefCell<super::cache::Cache>>,
}

enum Owner {
    Ephemeral(CookieJar),
    Durable(Durable),
}

struct Durable {
    staged: Option<StagedCookieJar>,
    store: Option<CookieStore>,
    path: PathBuf,
}

#[derive(Clone)]
pub struct Document {
    pub url: Url,
    pub agent: super::AgentHeaders,
    pub(super) session: Session,
    pub(super) policy: CachePolicy,
    pub(super) connection: super::connection::Slot,
}

impl Document {
    pub(crate) fn document_cookie(&self) -> String {
        match &mut *self.session.jar.borrow_mut() {
            Owner::Ephemeral(jar) => jar.first_party_document_cookie(&self.url),
            Owner::Durable(durable) => durable
                .transact(|staged| staged.document_cookie(&self.url))
                .unwrap_or_else(|error| {
                    eprintln!("manganese: document cookie read failed: {error}");
                    String::new()
                }),
        }
    }

    pub(crate) fn set_document_cookie(&self, line: &str) {
        let result = match &mut *self.session.jar.borrow_mut() {
            Owner::Ephemeral(jar) => {
                jar.set_from_document(&self.url, line);
                jar.enforce_limits(COOKIES_PER_DOMAIN, COOKIES_PER_SESSION);
                Ok(())
            }
            Owner::Durable(durable) => durable
                .transact(|staged| staged.set_document_cookie(&self.url, line))
                .and_then(|_| durable.transact(|staged| staged.enforce_limits(COOKIES_PER_DOMAIN, COOKIES_PER_SESSION))),
        };
        if let Err(error) = result {
            eprintln!("manganese: document cookie write failed: {error}");
        }
    }

    pub fn expire_idle_connection(&self) { self.connection.expire(std::time::Instant::now()); }
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session").finish_non_exhaustive()
    }
}

impl fmt::Debug for Document {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Document").field("scheme", &self.url.scheme()).finish_non_exhaustive()
    }
}

fn unavailable() -> io::Error {
    io::Error::new(io::ErrorKind::Other, "cookie store unavailable")
}

fn mutation(change: &CookieChange) -> CookieMutation<'_> {
    match change {
        CookieChange::Add(cookie) => CookieMutation::Add(cookie),
        CookieChange::Delete(cookie) => CookieMutation::Delete(cookie),
        CookieChange::UpdateAccess(cookie) => CookieMutation::UpdateAccess(cookie),
    }
}

fn expired(cookie: &CanonicalCookie, now: i64) -> bool {
    !cookie.expiry.is_null() && now >= cookie.expiry.windows_epoch_micros()
}

fn open_durable(path: &Path) -> io::Result<(CookieStore, StagedCookieJar)> {
    let config = StoreConfig::new(SessionCookies::Discard, None);
    let limits = BootstrapLimits { max_rows: BOOTSTRAP_ROWS, max_bytes: BOOTSTRAP_BYTES };
    let (mut store, loaded) = CookieStore::open_bounded(path, config, limits).map_err(io::Error::other)?;
    for problem in &loaded.problems {
        eprintln!("manganese: cookie load: {problem}");
    }
    let now = ChromeTime::from_system_time(SystemTime::now()).windows_epoch_micros();
    let mut live = Vec::new();
    let mut stale = Vec::new();
    for cookie in loaded.cookies {
        if expired(&cookie, now) { stale.push(cookie); } else { live.push(cookie); }
    }
    for chunk in stale.chunks(COMMIT_BATCH) {
        let mutations: Vec<_> = chunk.iter().map(CookieMutation::Delete).collect();
        store.apply_atomic(&mutations).map_err(io::Error::other)?;
    }
    Ok((store, StagedCookieJar::from_stored(live)))
}

impl Durable {
    fn attempt<T>(
        &mut self,
        operation: &mut impl FnMut(&mut StagedCookieJar) -> Result<PendingCookieOperation<'_, T>, StagedCookieError>,
    ) -> io::Result<T> {
        let staged = self.staged.as_mut().ok_or_else(unavailable)?;
        let pending = operation(staged).map_err(|error| io::Error::new(io::ErrorKind::Other, error.to_string()))?;
        let committed = {
            let mutations: Vec<_> = pending.changes().iter().map(mutation).collect();
            let store = self.store.as_mut().ok_or_else(unavailable)?;
            store.apply_atomic(&mutations)
        };
        match committed {
            Ok(()) => Ok(pending.acknowledge_persisted()),
            Err(error) => {
                drop(pending);
                Err(io::Error::other(error))
            }
        }
    }

    fn transact<T>(
        &mut self,
        mut operation: impl FnMut(&mut StagedCookieJar) -> Result<PendingCookieOperation<'_, T>, StagedCookieError>,
    ) -> io::Result<T> {
        match self.attempt(&mut operation) {
            Ok(result) => Ok(result),
            Err(first) => {
                if let Err(second) = self.recover() {
                    eprintln!("manganese: cookie persistence failed: {first}; reload failed: {second}");
                }
                Err(first)
            }
        }
    }

    fn recover(&mut self) -> io::Result<()> {
        self.staged = None;
        self.store = None;
        let (store, staged) = open_durable(&self.path)?;
        self.store = Some(store);
        self.staged = Some(staged);
        Ok(())
    }

    fn inspect(&mut self) -> io::Result<Vec<CanonicalCookie>> {
        let staged = self.staged.as_mut().ok_or_else(unavailable)?;
        match staged.inspect() {
            Ok(rows) => Ok(rows),
            Err(_) => {
                self.recover()?;
                self.staged.as_mut().ok_or_else(unavailable)?.inspect()
                    .map_err(|error| io::Error::new(io::ErrorKind::Other, error.to_string()))
            }
        }
    }

    fn execute(&mut self, operation: Operation) -> io::Result<Reply> {
        Ok(match operation {
            Operation::All => Reply::All(self.inspect()?.iter().map(debugger_cookies::CookieRow::from).collect()),
            Operation::Set { cookies, single } => {
                let cookies: Vec<CanonicalCookie> =
                    cookies.into_iter().map(CanonicalCookie::try_from).collect::<io::Result<_>>()?;
                let mut included = true;
                for chunk in cookies.chunks(COMMIT_BATCH) {
                    let batch = chunk.to_vec();
                    included &= self.transact(|staged| staged.set_debugger_cookies(batch.clone()))?;
                }
                if single { Reply::Success(included) } else { Reply::Done }
            }
            Operation::Receive { url, values } => {
                for value in &values {
                    self.transact(|staged| staged.set_from_navigation(&url, value))?;
                }
                Reply::Done
            }
            Operation::Delete(filter) => {
                loop {
                    let removed = self.transact(|staged| {
                        staged.delete_matching(COMMIT_BATCH, |cookie| {
                            filter.as_ref().is_none_or(|filter| filter.matches(cookie))
                        })
                    })?;
                    if removed < COMMIT_BATCH { break; }
                }
                Reply::Done
            }
        })
    }
}

impl Session {
    pub fn new() -> Self {
        Self { jar: Rc::new(RefCell::new(Owner::Ephemeral(CookieJar::in_memory()))), cache: Rc::default() }
    }

    pub fn open(path: &Path) -> io::Result<Self> {
        let (store, staged) = open_durable(path)?;
        let durable = Durable { staged: Some(staged), store: Some(store), path: path.to_path_buf() };
        Ok(Self { jar: Rc::new(RefCell::new(Owner::Durable(durable))), cache: Rc::default() })
    }

    pub fn close(self) -> io::Result<()> {
        let owner = Rc::into_inner(self.jar)
            .ok_or_else(|| io::Error::other("cookie session outlived the browser"))?
            .into_inner();
        if let Owner::Durable(mut durable) = owner
            && let Some(store) = durable.store.take()
        {
            store.close().map_err(io::Error::other)?;
        }
        Ok(())
    }

    pub fn bind(&self, url: Url, policy: CachePolicy) -> Document {
        Document { url, agent: Default::default(), session: self.clone(), policy, connection: Default::default() }
    }

    pub async fn evict(&self, requests: CacheEvictions) -> io::Result<()> {
        requests.serve(|| {
            self.cache.borrow_mut().clear();
            Ok(())
        }).await;
        Ok(())
    }

    pub async fn serve(&self, requests: CookieQueries) -> io::Result<()> {
        while let Some(query) = requests.recv().await {
            let result = smol::future::or(async {
                query.wait_closed().await;
                Err(CookieError::StoreUnavailable)
            }, self.command(query.command())).await;
            query.complete(result);
            smol::future::yield_now().await;
        }
        Ok(())
    }

    async fn command(&self, command: &CookieCommand) -> Result<CookieReply, CookieError> {
        match command {
            CookieCommand::Get { page_url, urls } => {
                debugger_cookies::get(page_url, urls, async |url, partition| {
                    let mut owner = self.jar.borrow_mut();
                    match &mut *owner {
                        Owner::Ephemeral(jar) => Ok(debugger_cookies::lookup(jar, url, partition)),
                        Owner::Durable(durable) => {
                            let options = cookies::CookieOptions {
                                exclude_httponly: false,
                                return_excluded_cookies: false,
                                update_access_time: false,
                                context: cookies::ContextType::SameSiteStrict,
                            };
                            durable.transact(|staged| {
                                let collection = partition.clone()
                                    .map_or(cookies::PartitionCollection::Empty, |key| cookies::PartitionCollection::One(Some(key)));
                                staged.cookie_list(url, &options, collection)
                            }).map(|list| list.0.into_iter().map(|(cookie, _)| cookie).collect())
                        }
                    }
                }).await.map(CookieReply::Cookies).map_err(|_| CookieError::StoreUnavailable)
            }
            CookieCommand::Manage { method, target, message } => {
                let operation = Operation::decode(*method, *target, message)?;
                if matches!(&operation, Operation::Set { cookies, .. } if cookies.len() > COOKIES_PER_SESSION) {
                    return Err(CookieError::InvalidParameters("Too many cookies".into()));
                }
                let mut owner = self.jar.borrow_mut();
                let result = match &mut *owner {
                    Owner::Ephemeral(jar) => operation.execute_local(jar).map_err(|_| CookieError::StoreUnavailable)?,
                    Owner::Durable(durable) => durable.execute(operation).map_err(|_| CookieError::StoreUnavailable)?,
                };
                match &mut *owner {
                    Owner::Ephemeral(jar) => jar.enforce_limits(COOKIES_PER_DOMAIN, COOKIES_PER_SESSION),
                    Owner::Durable(durable) => durable
                        .transact(|staged| staged.enforce_limits(COOKIES_PER_DOMAIN, COOKIES_PER_SESSION))
                        .map_err(|_| CookieError::StoreUnavailable)?,
                }
                result.into_protocol()
            }
        }
    }

    pub(super) fn header(&self, url: &Url) -> io::Result<String> {
        let mut owner = self.jar.borrow_mut();
        let line = match &mut *owner {
            Owner::Ephemeral(jar) => jar.first_party_header(url),
            Owner::Durable(durable) => durable.transact(|staged| staged.first_party_header(url))?,
        };
        if line.len() > super::wire::COOKIE { return Err(io::ErrorKind::FileTooLarge.into()); }
        Ok(line)
    }

    pub(super) fn receive(&self, url: &Url, head: &HttpResponseHeaders) -> io::Result<()> {
        if !head.has_header(b"Set-Cookie") { return Ok(()); }
        if head.enumerate_header(b"Set-Cookie").nth(SET_COOKIE_FIELDS).is_some() {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let mut owner = self.jar.borrow_mut();
        match &mut *owner {
            Owner::Ephemeral(jar) => {
                for field in head.enumerate_header(b"Set-Cookie") {
                    if let Ok(line) = str::from_utf8(field) {
                        jar.set_from_navigation(url.as_str(), line);
                    }
                }
                jar.enforce_limits(COOKIES_PER_DOMAIN, COOKIES_PER_SESSION);
                Ok(())
            }
            Owner::Durable(durable) => {
                for field in head.enumerate_header(b"Set-Cookie") {
                    if let Ok(line) = str::from_utf8(field) {
                        durable.transact(|staged| staged.set_from_navigation(url.as_str(), line))?;
                    }
                }
                durable.transact(|staged| staged.enforce_limits(COOKIES_PER_DOMAIN, COOKIES_PER_SESSION))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    fn ephemeral_count(session: &Session) -> usize {
        match &mut *session.jar.borrow_mut() {
            Owner::Ephemeral(jar) => jar.inspect().len(),
            Owner::Durable(_) => panic!("expected an ephemeral session"),
        }
    }

    fn head(fields: &str) -> HttpResponseHeaders {
        HttpResponseHeaders::try_to_create(format!("HTTP/1.1 200 OK\r\n{fields}\r\n").as_bytes()).unwrap()
    }

    #[test]
    fn response_fields_obey_both_session_limits_across_requests() {
        let session = Session::new();
        let mut fields = String::from("HTTP/1.1 200 OK\r\n");
        for i in 0..100 {
            fields.push_str(&format!("Set-Cookie: c{i}=private\r\n"));
        }
        fields.push_str("\r\n");
        let head = HttpResponseHeaders::try_to_create(fields.as_bytes()).unwrap();
        let other = HttpResponseHeaders::try_to_create(fields.replace(": c", ": d").as_bytes()).unwrap();
        for host in 0..17 {
            let url = Url::parse(&format!("https://domain{host}.test/private")).unwrap();
            session.receive(&url, &head).unwrap();
            session.receive(&url, &other).unwrap();
            assert_eq!(session.header(&url).unwrap().split("; ").count(), 180);
            assert!(!format!("{:?}", session.bind(url, CachePolicy::Default)).contains("private"));
        }
        assert_eq!(ephemeral_count(&session), 3000);
        assert!(!format!("{session:?}").contains("private"));
    }

    #[test]
    fn too_many_fields_cannot_partially_change_the_jar() {
        let session = Session::new();
        let url = Url::parse("https://example.test/").unwrap();
        let fields = "Set-Cookie: leaked=yes\r\n".repeat(SET_COOKIE_FIELDS + 1);
        let head = HttpResponseHeaders::try_to_create(format!("HTTP/1.1 200 OK\r\n{fields}\r\n").as_bytes()).unwrap();
        assert_eq!(session.receive(&url, &head).unwrap_err().kind(), io::ErrorKind::FileTooLarge);
        assert_eq!(session.header(&url).unwrap(), "");
    }

    #[test]
    fn large_header_fails_without_dropping_or_splitting_a_cookie() {
        let session = Session::new();
        let url = Url::parse("https://example.test/").unwrap();
        let mut fields = String::from("HTTP/1.1 200 OK\r\n");
        for i in 0..17 {
            fields.push_str(&format!("Set-Cookie: c{i}={}\r\n", "x".repeat(4000)));
        }
        fields.push_str("\r\n");
        let head = HttpResponseHeaders::try_to_create(fields.as_bytes()).unwrap();
        session.receive(&url, &head).unwrap();
        assert_eq!(session.header(&url).unwrap_err().kind(), io::ErrorKind::FileTooLarge);
        let delete = HttpResponseHeaders::try_to_create(b"HTTP/1.1 200 OK\r\nSet-Cookie: c0=; Max-Age=0\r\n\r\n").unwrap();
        session.receive(&url, &delete).unwrap();
        let line = session.header(&url).unwrap();
        assert_eq!(line.split("; ").count(), 16);
        assert!(line.starts_with("c1="));
    }

    fn store_path(label: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::var_os("TMPDIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        root.join(format!("manganese-cookie-session-{label}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)))
            .join("Cookies")
    }

    fn canonical(name: &str, value: &str, domain: &str, expiry_micros: i64) -> CanonicalCookie {
        let now = ChromeTime::from_system_time(SystemTime::now());
        CanonicalCookie {
            name: name.to_string(),
            value: value.to_string(),
            domain: domain.to_string(),
            path: "/".to_string(),
            creation: now,
            expiry: ChromeTime::from_windows_epoch_micros(expiry_micros),
            last_access: now,
            last_update: now,
            secure: false,
            http_only: false,
            same_site: profile_cookies::SameSite::Unspecified,
            priority: profile_cookies::Priority::Medium,
            partition_key: None,
            source_scheme: profile_cookies::SourceScheme::Secure,
            source_port: 443,
            source_type: profile_cookies::SourceType::Http,
        }
    }

    #[test]
    fn persistent_cookies_survive_reopen_session_cookies_and_deletions_do_not() {
        let path = store_path("reopen");
        let url = Url::parse("https://forms.test/start").unwrap();
        let session = Session::open(&path).unwrap();
        session.receive(&url, &head(concat!(
            "Set-Cookie: keep=qualified; Max-Age=3600; HttpOnly; Path=/\r\n",
            "Set-Cookie: temp=one; Path=/\r\n",
            "Set-Cookie: script=visible; Max-Age=3600; Path=/\r\n",
            "Set-Cookie: gone=one; Max-Age=3600; Path=/",
        ))).unwrap();
        session.receive(&url, &head("Set-Cookie: gone=; Max-Age=0; Path=/")).unwrap();
        let document = session.bind(url.clone(), CachePolicy::Default);
        document.set_document_cookie("js=one; Max-Age=3600; Path=/");
        let sent_now = session.header(&url).unwrap();
        for expected in ["keep=qualified", "temp=one", "script=visible", "js=one"] {
            assert!(sent_now.split("; ").any(|cookie| cookie == expected), "{sent_now}");
        }
        assert!(!sent_now.split("; ").any(|cookie| cookie.starts_with("gone=")), "{sent_now}");
        drop(document);
        drop(session);

        let session = Session::open(&path).unwrap();
        let line = session.header(&url).unwrap();
        let sent: Vec<&str> = line.split("; ").collect();
        assert!(sent.contains(&"keep=qualified"), "{line}");
        assert!(sent.contains(&"script=visible"), "{line}");
        assert!(sent.contains(&"js=one"), "{line}");
        assert!(!sent.iter().any(|cookie| cookie.starts_with("temp=") || cookie.starts_with("gone=")), "{line}");
        let document = session.bind(url.clone(), CachePolicy::Default);
        let visible = document.document_cookie();
        assert!(visible.contains("js=one") && visible.contains("script=visible"), "{visible}");
        assert!(!visible.contains("keep=qualified"), "{visible}");
        drop(document);
        session.close().unwrap();
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn expired_rows_are_deleted_at_open_and_never_sent() {
        let path = store_path("expired");
        let now = ChromeTime::from_system_time(SystemTime::now()).windows_epoch_micros();
        let expired_cookie = canonical("old", "one", "forms.test", 1);
        let live_cookie = canonical("fresh", "two", "forms.test", now + 3_600_000_000);
        let config = StoreConfig::new(SessionCookies::Discard, None);
        let mut store = CookieStore::open(&path, config).unwrap();
        store.apply_atomic(&[CookieMutation::Add(&expired_cookie), CookieMutation::Add(&live_cookie)]).unwrap();
        store.close().unwrap();

        let session = Session::open(&path).unwrap();
        let url = Url::parse("https://forms.test/").unwrap();
        assert_eq!(session.header(&url).unwrap(), "fresh=two");
        session.close().unwrap();
        let config = StoreConfig::new(SessionCookies::Discard, None);
        let mut store = CookieStore::open(&path, config).unwrap();
        let rows = store.load().unwrap().cookies;
        assert_eq!(rows.iter().map(|cookie| cookie.name.as_str()).collect::<Vec<_>>(), ["fresh"]);
        store.close().unwrap();
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_failed_commit_recovers_from_the_store_without_exposing_the_cookie() {
        let path = store_path("conflict");
        let session = Session::open(&path).unwrap();
        let config = StoreConfig::new(SessionCookies::Discard, None);
        let mut other = CookieStore::open(&path, config).unwrap();
        let mut seed_owner = StagedCookieJar::from_stored(Vec::new());
        let pending = seed_owner.set_from_navigation("https://forms.test/", "saved=original; Max-Age=3600; Path=/").unwrap();
        let mutations: Vec<_> = pending.changes().iter().map(mutation).collect();
        other.apply_atomic(&mutations).unwrap();
        pending.acknowledge_persisted();

        let url = Url::parse("https://forms.test/").unwrap();
        let outcome = session.receive(&url, &head("Set-Cookie: saved=uncommitted; Max-Age=3600; Path=/"));
        assert!(outcome.is_err(), "conflicting commit must fail: {outcome:?}");
        assert_eq!(session.header(&url).unwrap(), "saved=original");
        other.close().unwrap();
        session.close().unwrap();
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
