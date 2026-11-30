use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use leveldb::engine::{DB, LdbIterator, ReadOptions, WriteBatch};
use leveldb::ChromiumOptions;
use profile_cookies::{
    CanonicalCookie, ChromeTime, CookieCrypto, CookieStore, Loaded, PartitionKey, Priority, SameSite, SessionCookies, SourceScheme, SourceType,
    StoreConfig,
};

pub const ORIGIN: &str = "https://profile.test";
pub const ALPHA: &str = "hydrogen-alpha";
pub const BETA: &str = "hydrogen-beta";
pub const CHANGED_ALPHA: &str = "manganese-alpha-λ";
pub const GAMMA: &str = "manganese-gamma";
pub const INDEXED: &str = "hydrogen-record";

pub const CHANGED_HTTP: &str = "manganese-http-value";
pub const INTERRUPTED_COOKIES: usize = 400;
pub const INTERRUPTED_DELETE: &str = "hydrogen_domain";
pub const JOURNAL_MAGIC: [u8; 8] = [0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7];

static FIXTURE: OnceLock<PathBuf> = OnceLock::new();
static COOKIE_FIXTURE: OnceLock<(PathBuf, BTreeSet<String>)> = OnceLock::new();
static BROWSER: Mutex<()> = Mutex::new(());

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().expect("a repository root")
}

pub fn scratch(name: &str) -> PathBuf {
    let directory = repo_root().join(".work/tmp/asm-profile-handoff").join(format!("{name}-{}", std::process::id()));
    fs::create_dir_all(&directory).expect("a scratch directory");
    directory
}

#[derive(Debug)]
pub struct BrowserOutcome {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

impl BrowserOutcome {
    pub fn detail(&self) -> String {
        format!("exit ok={} stdout={} stderr={}", self.ok, self.stdout.trim(), self.stderr.trim())
    }
}

pub fn browser(root: &Path, mode: &str, profile: &Path, expect: Option<(&str, &str)>) -> BrowserOutcome {
    let script = root.join("oracle/harness/profile-handoff/session.py");
    let mut command = Command::new("timeout");
    command.arg("300").arg("python3").arg("-B").arg(script).arg(mode).arg(profile);
    if let Some((key, value)) = expect {
        command.arg(key).arg(value);
    }
    let output = {
        let _one_browser = BROWSER.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        command.output().expect("the browser driver starts")
    };
    BrowserOutcome {
        ok: output.status.success(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

pub fn copy_profile(source: &Path, destination: &Path) {
    if destination.exists() {
        fs::remove_dir_all(destination).expect("the destination profile is removable");
    }
    fs::create_dir_all(destination.parent().expect("a parent directory")).expect("a parent directory");
    let mut copy = Command::new("cp");
    copy.arg("-a").arg(source).arg(destination);
    assert!(copy.status().expect("cp starts").success(), "the profile copy succeeds");
}

pub fn hydrogen_profile(root: &Path) -> PathBuf {
    let prepared = FIXTURE.get_or_init(|| {
        let profile = scratch("hydrogen");
        let outcome = browser(root, "write", &profile, None);
        assert!(outcome.ok, "the frozen browser wrote a profile: {}", outcome.detail());
        assert!(outcome.stdout.contains(ALPHA), "the browser observes its own alpha: {}", outcome.stdout);
        assert!(outcome.stdout.contains(INDEXED), "the browser observes its own IndexedDB record: {}", outcome.stdout);
        profile
    });
    let copy = scratch("case").join(format!("hydrogen-{}", FIXTURE_COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
    copy_profile(prepared, &copy);
    copy
}

static FIXTURE_COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub fn local_storage_db(profile: &Path) -> PathBuf {
    profile.join("Default/Local Storage/leveldb")
}

pub fn indexeddb_db(profile: &Path) -> PathBuf {
    profile.join("Default/IndexedDB/https_profile.test_0.indexeddb.leveldb")
}

pub fn storage_key(name: &str) -> Vec<u8> {
    let mut key = format!("_{ORIGIN}\0\x01").into_bytes();
    key.extend_from_slice(name.as_bytes());
    key
}

pub fn encode_text(value: &str) -> Vec<u8> {
    if value.chars().all(|character| (character as u32) <= 0xff) {
        let mut encoded = vec![1u8];
        encoded.extend(value.chars().map(|character| character as u8));
        encoded
    } else {
        let mut encoded = vec![0u8];
        for unit in value.encode_utf16() {
            encoded.extend_from_slice(&unit.to_le_bytes());
        }
        encoded
    }
}

pub fn decode_text(encoded: &[u8]) -> Option<String> {
    match encoded.split_first()? {
        (1, bytes) => Some(bytes.iter().map(|byte| char::from(*byte)).collect()),
        (0, bytes) if bytes.len() % 2 == 0 => {
            let units: Vec<u16> = bytes.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect();
            String::from_utf16(&units).ok()
        }
        _ => None,
    }
}

pub fn open(profile: &Path) -> DB {
    leveldb::open_db(&local_storage_db(profile), &ChromiumOptions::default())
        .expect("the Rust implementation opens the Hydrogen database")
}

pub fn raw_get(profile: &Path, key: &[u8]) -> Option<Vec<u8>> {
    let mut db = open(profile);
    let value = db.get_with_options(key, ReadOptions { verify_checksums: true, fill_cache: true }).expect("a clean get");
    db.close().expect("the database closes");
    value.map(|bytes| bytes.to_vec())
}

pub fn entries(profile: &Path) -> BTreeMap<String, String> {
    let mut db = open(profile);
    let mut iter = db
        .new_iter_with_options(ReadOptions { verify_checksums: true, fill_cache: true })
        .expect("an iterator over the recovered database");
    let prefix = format!("_{ORIGIN}\0\x01");
    let mut found = BTreeMap::new();
    iter.seek_to_first();
    while iter.valid() {
        let (key, value) = iter.current().expect("a valid iterator entry");
        if let Some(name) = std::str::from_utf8(&key).ok().and_then(|key| key.strip_prefix(&prefix)) {
            if let Some(text) = decode_text(&value) {
                found.insert(name.to_string(), text);
            }
        }
        iter.advance();
    }
    assert!(iter.status().is_ok(), "the iterator reads cleanly");
    db.close().expect("the database closes");
    found
}

pub fn write(profile: &Path, changes: &[(&str, Option<&str>)]) {
    let mut db = open(profile);
    let mut batch = WriteBatch::default();
    for (name, value) in changes {
        let key = storage_key(name);
        match value {
            Some(text) => batch.put(&key, &encode_text(text)),
            None => batch.delete(&key),
        }
    }
    db.write(batch, true).expect("a synchronous batch write");
    db.flush_background_work();
    db.close().expect("the database closes after flushing");
}

pub fn write_raw(profile: &Path, name: &str, value: &[u8]) {
    let mut db = open(profile);
    let mut batch = WriteBatch::default();
    batch.put(&storage_key(name), value);
    db.write(batch, true).expect("a synchronous raw batch write");
    db.flush_background_work();
    db.close().expect("the database closes after flushing");
}

pub fn truncate_active_log(profile: &Path) -> PathBuf {
    let directory = local_storage_db(profile);
    let mut logs: Vec<PathBuf> = fs::read_dir(&directory)
        .expect("the database directory is readable")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|extension| extension == "log"))
        .collect();
    logs.sort();
    let log = logs.pop().expect("an active write-ahead log");
    let file = OpenOptions::new().read(true).write(true).open(&log).expect("the log opens");
    let size = file.metadata().expect("the log size").len();
    assert!(size > 32, "the log holds committed records before the interruption");
    file.set_len(size - 16).expect("the last write is cut short");
    log
}

impl BrowserOutcome {
    pub fn cookie_lines(&self) -> BTreeSet<String> {
        self.stdout.lines().filter_map(|line| line.strip_prefix("cookie ")).map(str::to_string).collect()
    }

    pub fn document_cookies(&self) -> BTreeSet<String> {
        let line = self.stdout.lines().find_map(|line| line.strip_prefix("document ")).unwrap_or_else(|| panic!("no document.cookie line in {}", self.stdout));
        line.split("; ").filter(|pair| !pair.is_empty()).map(str::to_string).collect()
    }
}

pub fn cookie_db(profile: &Path) -> PathBuf {
    profile.join("Default/Cookies")
}

pub fn registrable_domain(host: &str) -> String {
    let host = host.trim_start_matches('.');
    if host.parse::<std::net::IpAddr>().is_ok() {
        return String::new();
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 { String::new() } else { labels[labels.len() - 2..].join(".") }
}

pub fn hydrogen_cookie_config(session_cookies: SessionCookies) -> StoreConfig {
    StoreConfig { session_cookies, crypto: Some(CookieCrypto::posix()), registrable_domain }
}

pub fn open_cookies(profile: &Path, session_cookies: SessionCookies) -> CookieStore {
    CookieStore::open(&cookie_db(profile), hydrogen_cookie_config(session_cookies)).expect("the Rust store opens the profile's Cookies database")
}

pub fn load_cookies(profile: &Path) -> Loaded {
    let mut store = open_cookies(profile, SessionCookies::Discard);
    let loaded = store.load().expect("the Rust store loads");
    store.close().expect("the Rust store closes");
    loaded
}

pub fn cookie_line(cookie: &CanonicalCookie) -> String {
    let expires = if cookie.is_persistent() { cookie.expiry.unix_micros().to_string() } else { "session".to_string() };
    let same_site = match cookie.same_site {
        SameSite::Unspecified => "Unspecified",
        SameSite::NoRestriction => "None",
        SameSite::Lax => "Lax",
        SameSite::Strict => "Strict",
    };
    let priority = match cookie.priority {
        Priority::Low => "Low",
        Priority::Medium => "Medium",
        Priority::High => "High",
    };
    let scheme = match cookie.source_scheme {
        SourceScheme::Unset => "Unset",
        SourceScheme::NonSecure => "NonSecure",
        SourceScheme::Secure => "Secure",
    };
    let partition = match &cookie.partition_key {
        Some(key) => format!("{},{}", key.top_level_site, u8::from(key.has_cross_site_ancestor)),
        None => "none".to_string(),
    };
    format!(
        "name={} value={} domain={} path={} expires={expires} secure={} httponly={} samesite={same_site} priority={priority} scheme={scheme} port={} partition={partition}",
        cookie.name,
        cookie.value,
        cookie.domain,
        cookie.path,
        u8::from(cookie.secure),
        u8::from(cookie.http_only),
        cookie.source_port,
    )
}

pub fn cookie_lines(cookies: &[CanonicalCookie]) -> BTreeSet<String> {
    cookies.iter().map(cookie_line).collect()
}

pub fn document_cookies(cookies: &[CanonicalCookie]) -> BTreeSet<String> {
    cookies
        .iter()
        .filter(|cookie| {
            !cookie.http_only && cookie.path == "/" && cookie.partition_key.is_none() && cookie.domain.trim_start_matches('.') == "profile.test"
        })
        .map(|cookie| format!("{}={}", cookie.name, cookie.value))
        .collect()
}

pub fn hydrogen_cookie_profile(root: &Path) -> (PathBuf, BTreeSet<String>) {
    let (prepared, written) = COOKIE_FIXTURE.get_or_init(|| {
        let profile = scratch("hydrogen-cookies");
        let outcome = browser(root, "cookie-write", &profile, None);
        assert!(outcome.ok, "the frozen browser wrote cookies: {}", outcome.detail());
        let written = outcome.cookie_lines();
        assert!(written.iter().any(|line| line.starts_with("name=hydrogen_http ") && line.contains(" httponly=1 ")), "the browser holds its HttpOnly cookie: {written:?}");
        (profile, written)
    });
    let copy = scratch("case").join(format!("cookies-{}", FIXTURE_COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
    copy_profile(prepared, &copy);
    (copy, written.clone())
}

fn take(cookies: &mut Vec<CanonicalCookie>, name: &str) -> CanonicalCookie {
    let index = cookies.iter().position(|cookie| cookie.name == name).unwrap_or_else(|| panic!("the Hydrogen profile holds {name}"));
    cookies.remove(index)
}

pub fn manganese_cookie(name: &str, now: ChromeTime) -> CanonicalCookie {
    CanonicalCookie {
        name: name.to_string(),
        value: format!("{name}-value"),
        domain: "profile.test".to_string(),
        path: "/".to_string(),
        creation: now,
        expiry: now.saturating_add(Duration::from_secs(10 * 86_400)),
        last_access: now,
        last_update: now,
        secure: true,
        http_only: false,
        same_site: SameSite::Unspecified,
        priority: Priority::Medium,
        partition_key: None,
        source_scheme: SourceScheme::Secure,
        source_port: 443,
        source_type: SourceType::Http,
    }
}

pub fn change_cookies(profile: &Path) -> Vec<CanonicalCookie> {
    let mut store = open_cookies(profile, SessionCookies::Discard);
    let loaded = store.load().expect("the Rust store loads the Hydrogen cookies");
    assert!(loaded.problems.is_empty(), "the Hydrogen cookies load cleanly: {:?}", loaded.problems);
    let now = ChromeTime::from_system_time(SystemTime::now());
    let mut cookies = loaded.cookies;
    let lax = take(&mut cookies, "hydrogen_lax");
    store.delete(&lax).expect("the delete is queued");
    let old = take(&mut cookies, "hydrogen_http");
    store.delete(&old).expect("the replacement's delete is queued");
    let replacement = CanonicalCookie { value: CHANGED_HTTP.to_string(), last_access: now, last_update: now, ..old };
    store.add(&replacement).expect("the replacement is queued");
    cookies.push(replacement);
    let low = cookies.iter_mut().find(|cookie| cookie.name == "hydrogen_low").expect("the Hydrogen profile holds hydrogen_low");
    low.last_access = now;
    store.update_access_time(low).expect("the access update is queued");
    let mut partitioned = manganese_cookie("manganese_partitioned", now);
    partitioned.http_only = true;
    partitioned.same_site = SameSite::NoRestriction;
    partitioned.priority = Priority::High;
    partitioned.source_port = 8443;
    partitioned.partition_key = Some(PartitionKey { top_level_site: "https://top.test".to_string(), has_cross_site_ancestor: false });
    let mut plain = manganese_cookie("manganese_plain", now);
    plain.domain = ".profile.test".to_string();
    plain.secure = false;
    plain.same_site = SameSite::Lax;
    plain.priority = Priority::Low;
    plain.source_scheme = SourceScheme::NonSecure;
    plain.source_port = 80;
    plain.source_type = SourceType::Script;
    for cookie in [partitioned, plain] {
        store.add(&cookie).expect("the addition is queued");
        cookies.push(cookie);
    }
    let report = store.close().expect("the Rust store commits and closes");
    assert!(report.problems.is_empty() && report.applied == 6, "every queued change committed: {report:?}");
    cookies
}
