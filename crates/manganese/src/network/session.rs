use std::cell::RefCell;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

use cookies::{CookieChange, CookieJar, PendingCookieOperation, StagedCookieError, StagedCookieJar};
use debugger_cookies::Operation;
use devtools_endpoint::endpoint::{CacheEvictions, CachePolicy};
use devtools_endpoint::cookie_access::{CookieCommand, CookieError, CookieQueries, CookieReply};
use http1::response_headers::HttpResponseHeaders;
use profile_cookies::{BootstrapLimits, CanonicalCookie, ChromeTime, CookieMutation, CookieStore, SessionCookies, StoreConfig};
use url_parser::Url;

const SET_COOKIE_FIELDS: usize = 128;
const COOKIES_PER_DOMAIN: usize = 180;
const COOKIES_PER_SESSION: usize = 3000;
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
    pub(crate) fn document_cookie(&self) -> io::Result<String> {
        match &mut *self.session.jar.borrow_mut() {
            Owner::Ephemeral(jar) => Ok(jar.first_party_document_cookie(&self.url)),
            Owner::Durable(durable) => durable.transact(|staged| staged.document_cookie(&self.url)),
        }
    }

    pub(crate) fn set_document_cookie(&self, line: &str) -> io::Result<()> {
        self.session.jar.borrow_mut().edit(|jar| {
            jar.set_from_document(&self.url, line);
            Ok(())
        })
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
    io::Error::other("cookie store unavailable")
}

fn expired(cookie: &CanonicalCookie, now: i64) -> bool {
    !cookie.expiry.is_null() && now >= cookie.expiry.windows_epoch_micros()
}

fn open_durable(path: &Path, volatile: Vec<CanonicalCookie>) -> io::Result<(CookieStore, StagedCookieJar)> {
    let config = StoreConfig::new(SessionCookies::Discard, None);
    let limits = BootstrapLimits { max_rows: BOOTSTRAP_ROWS, max_bytes: BOOTSTRAP_BYTES };
    let (mut store, loaded) = CookieStore::open_bounded(path, config, limits).map_err(io::Error::other)?;
    if let Some(problem) = loaded.problems.first() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, problem.to_string()));
    }
    let now = ChromeTime::from_system_time(SystemTime::now()).windows_epoch_micros();
    let mut live = volatile;
    let mut stale = Vec::new();
    for cookie in loaded.cookies {
        if expired(&cookie, now) { stale.push(cookie); } else { live.push(cookie); }
    }
    let mutations: Vec<_> = stale.iter().map(CookieMutation::Delete).collect();
    store.apply_atomic(&mutations).map_err(io::Error::other)?;
    Ok((store, StagedCookieJar::from_stored(live)))
}

fn persist(store: &mut CookieStore, before: &[CanonicalCookie], after: &[CanonicalCookie]) -> io::Result<()> {
    let mut bytes = 0usize;
    for cookie in after.iter().filter(|cookie| cookie.is_persistent()) {
        bytes += 256 + cookie.name.len() + cookie.value.len() + cookie.domain.len() + cookie.path.len()
            + cookie.partition_key.as_ref().map_or(0, |key| key.top_level_site.len());
        if bytes > BOOTSTRAP_BYTES { return Err(io::ErrorKind::FileTooLarge.into()); }
    }
    let old: std::collections::HashSet<_> = before.iter().filter(|cookie| cookie.is_persistent()).collect();
    let new: std::collections::HashSet<_> = after.iter().filter(|cookie| cookie.is_persistent()).collect();
    let removed = before.iter().filter(|cookie| cookie.is_persistent() && !new.contains(cookie)).map(CookieMutation::Delete);
    let added = after.iter().filter(|cookie| cookie.is_persistent() && !old.contains(cookie)).map(CookieMutation::Add);
    let changes: Vec<_> = removed.chain(added).collect();
    store.apply_atomic(&changes).map_err(io::Error::other)
}

impl Owner {
    fn edit<T>(&mut self, apply: impl FnOnce(&mut CookieJar) -> io::Result<T>) -> io::Result<T> {
        let edit = |jar: &mut CookieJar| {
            let result = apply(jar)?;
            jar.enforce_limits(COOKIES_PER_DOMAIN, COOKIES_PER_SESSION);
            Ok(result)
        };
        match self {
            Owner::Ephemeral(jar) => edit(jar),
            Owner::Durable(durable) => {
                let staged = durable.staged.as_mut().ok_or_else(unavailable)?;
                let store = durable.store.as_mut().ok_or_else(unavailable)?;
                let result = staged.edit(edit, |before, after| persist(store, before, after));
                if let Err(error) = result {
                    let volatile = staged.session_cookies().map_err(io::Error::other)?;
                    return Err(durable.recover(error, volatile));
                }
                result
            }
        }
    }
}

impl Durable {
    fn recover(&mut self, error: io::Error, volatile: Vec<CanonicalCookie>) -> io::Error {
        self.staged = None;
        self.store = None;
        match open_durable(&self.path, volatile) {
            Ok((store, staged)) => {
                self.store = Some(store);
                self.staged = Some(staged);
                error
            }
            Err(reload) => io::Error::other(format!("cookie transaction failed: {error}; reload failed: {reload}")),
        }
    }

    fn transact<T>(
        &mut self,
        operation: impl FnOnce(&mut StagedCookieJar) -> Result<PendingCookieOperation<'_, T>, StagedCookieError>,
    ) -> io::Result<T> {
        let staged = self.staged.as_mut().ok_or_else(unavailable)?;
        let store = self.store.as_mut().ok_or_else(unavailable)?;
        let volatile = staged.session_cookies().map_err(io::Error::other)?;
        let result = operation(staged).map_err(io::Error::other).and_then(|pending| {
            let mutations: Vec<_> = pending.changes().iter().map(CookieChange::as_mutation).collect();
            store.apply_atomic(&mutations).map_err(io::Error::other)?;
            Ok(pending.acknowledge_persisted())
        });
        result.map_err(|error| self.recover(error, volatile))
    }
}

impl Session {
    pub fn new() -> Self {
        Self { jar: Rc::new(RefCell::new(Owner::Ephemeral(CookieJar::in_memory()))), cache: Rc::default() }
    }

    pub fn open(path: &Path) -> io::Result<Self> {
        let (store, staged) = open_durable(path, Vec::new())?;
        let durable = Durable { staged: Some(staged), store: Some(store), path: path.to_path_buf() };
        Ok(Self { jar: Rc::new(RefCell::new(Owner::Durable(durable))), cache: Rc::default() })
    }

    pub fn close(self) -> io::Result<()> {
        let owner = Rc::into_inner(self.jar)
            .ok_or_else(|| io::Error::other("cookie session outlived the browser"))?
            .into_inner();
        if let Owner::Durable(durable) = owner {
            durable.store.ok_or_else(unavailable)?.close().map_err(io::Error::other)?;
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
                self.jar.borrow_mut().edit(|jar| operation.execute_local(jar))
                    .map_err(|_| CookieError::StoreUnavailable)?.into_protocol()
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
        self.jar.borrow_mut().edit(|jar| {
            for field in head.enumerate_header(b"Set-Cookie") {
                if let Ok(line) = str::from_utf8(field) {
                    jar.set_from_navigation(url.as_str(), line);
                }
            }
            Ok(())
        })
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
        document.set_document_cookie("js=one; Max-Age=3600; Path=/").unwrap();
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
        let visible = document.document_cookie().unwrap();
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
        let url = Url::parse("https://forms.test/").unwrap();
        session.receive(&url, &head("Set-Cookie: transient=present; Path=/")).unwrap();
        let mut other = CookieStore::open(&path, config).unwrap();
        let mut seed_owner = StagedCookieJar::from_stored(Vec::new());
        let pending = seed_owner.set_from_navigation("https://forms.test/", "saved=original; Max-Age=3600; Path=/").unwrap();
        let mutations: Vec<_> = pending.changes().iter().map(CookieChange::as_mutation).collect();
        other.apply_atomic(&mutations).unwrap();
        pending.acknowledge_persisted();

        let outcome = session.receive(&url, &head("Set-Cookie: first=rollback; Max-Age=3600; Path=/\r\nSet-Cookie: saved=uncommitted; Max-Age=3600; Path=/"));
        assert!(outcome.is_err(), "conflicting commit must fail: {outcome:?}");
        let header = session.header(&url).unwrap();
        let mut cookies: Vec<_> = header.split("; ").collect();
        cookies.sort_unstable();
        assert_eq!(cookies, ["saved=original", "transient=present"]);
        other.close().unwrap();
        session.close().unwrap();
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn failed_script_commit_and_reload_leave_the_session_unavailable() {
        let path = store_path("failed-reload");
        let session = Session::open(&path).unwrap();
        let url = Url::parse("https://forms.test/").unwrap();
        let document = session.bind(url.clone(), CachePolicy::Default);
        let other = Session::open(&path).unwrap();
        other.receive(&url, &head("Set-Cookie: saved=original; Max-Age=3600; Path=/")).unwrap();
        other.close().unwrap();
        let directory = path.parent().unwrap();
        let moved = directory.with_extension("moved");
        std::fs::rename(directory, &moved).unwrap();
        std::fs::write(directory, b"unavailable").unwrap();
        assert!(document.set_document_cookie("saved=uncommitted; Max-Age=3600; Path=/").is_err());
        assert!(document.document_cookie().is_err());
        assert!(document.set_document_cookie("temp=unavailable").is_err());
        drop(document);
        assert!(session.close().is_err());
        std::fs::remove_file(directory).unwrap();
        std::fs::rename(&moved, directory).unwrap();
        let reopened = Session::open(&path).unwrap();
        assert_eq!(reopened.header(&url).unwrap(), "saved=original");
        reopened.close().unwrap();
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn an_oversize_persistent_jar_is_rejected_before_any_row_is_written() {
        let path = store_path("byte-limit");
        let config = StoreConfig::new(SessionCookies::Discard, None);
        let mut store = CookieStore::open(&path, config).unwrap();
        let expiry = ChromeTime::from_system_time(SystemTime::now()).windows_epoch_micros() + 3_600_000_000;
        let mut rows = Vec::new();
        for i in 0..COOKIES_PER_SESSION {
            let mut row = canonical(&format!("n{i}"), &"x".repeat(2200), &format!("d{}.test", i / 100), expiry);
            row.path = format!("/{}", "a".repeat(3500));
            rows.push(row);
        }
        assert_eq!(persist(&mut store, &[], &rows).unwrap_err().kind(), io::ErrorKind::FileTooLarge);
        store.close().unwrap();
        let (store, mut jar) = open_durable(&path, Vec::new()).unwrap();
        assert!(jar.inspect().unwrap().is_empty());
        store.close().unwrap();
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
