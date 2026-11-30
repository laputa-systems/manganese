use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use leveldb::engine::{Cmp, DB, LdbIterator, ReadOptions, WriteBatch};
use leveldb::{ChromiumOptions, Comparator};
use profile_cookies::{
    CanonicalCookie, ChromeTime, CookieCrypto, CookieStore, Loaded, PartitionKey, Priority, SameSite, SessionCookies, SourceScheme, SourceType,
    StoreConfig,
};
use profile_indexeddb::coding;
use profile_indexeddb::coding::ObjectStoreMetadataType;
use profile_indexeddb::{BackingStore, Key, KeyPath, Record, Value};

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
static IDB_FIXTURE: OnceLock<(PathBuf, Vec<String>)> = OnceLock::new();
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

pub const IDB_ORIGIN: &str = "https_profile.test_0@1";
pub const IDB_DATABASE: &str = "handoff-records";
pub const INTERRUPTED_RECORDS: usize = 400;
pub const INTERRUPTED_IDB_DELETE: &str = "n3";

impl BrowserOutcome {
    pub fn idb_lines(&self) -> Vec<String> {
        self.stdout.lines().filter_map(|line| line.strip_prefix("idb ")).map(str::to_string).collect()
    }

    pub fn generated_key(&self) -> Option<String> {
        self.stdout.lines().find_map(|line| line.strip_prefix("generated ")).map(str::to_string)
    }
}

pub fn quote(text: &str) -> String {
    let mut quoted = String::from("\"");
    for unit in text.encode_utf16() {
        match unit {
            0x22 => quoted.push_str("\\\""),
            0x5c => quoted.push_str("\\\\"),
            0x20..=0x7e => quoted.push(char::from(unit as u8)),
            _ => quoted.push_str(&format!("\\u{unit:04x}")),
        }
    }
    quoted.push('"');
    quoted
}

fn bits(number: f64) -> String {
    format!("{:016x}", number.to_bits())
}

pub fn describe_key(key: &Key) -> String {
    match key {
        Key::Number(number) => format!("n{}", bits(*number)),
        Key::Date(time) => format!("d{}", bits(*time)),
        Key::String(text) => format!("s{}", quote(text)),
        Key::Binary(bytes) => format!("b{}", bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>()),
        Key::Array(items) => format!("[{}]", items.iter().map(describe_key).collect::<Vec<_>>().join(",")),
    }
}

pub fn describe_value(value: &Value) -> String {
    match value {
        Value::Undefined => "undefined".to_string(),
        Value::Null => "null".to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => format!("n{}", bits(*number)),
        Value::String(text) => format!("s{}", quote(text)),
        Value::Date(time) => format!("d{}", bits(*time)),
        Value::Array(items) => format!("[{}]", items.iter().map(describe_value).collect::<Vec<_>>().join(",")),
        Value::Object(properties) => {
            let fields: Vec<String> = properties.iter().map(|(name, value)| format!("{}:{}", quote(name), describe_value(value))).collect();
            format!("{{{}}}", fields.join(","))
        }
    }
}

fn describe_key_path(key_path: &KeyPath) -> String {
    match key_path {
        KeyPath::None => "null".to_string(),
        KeyPath::String(path) => quote(path),
        KeyPath::Array(paths) => format!("[{}]", paths.iter().map(|path| quote(path)).collect::<Vec<_>>().join(",")),
    }
}

fn utf16_order(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

pub fn record_line(store: &str, key: &Key, value: &Value) -> String {
    format!("record {} {} {}", quote(store), describe_key(key), describe_value(value))
}

pub fn entry_line(store: &str, index: &str, key: &Key, primary_key: &Key) -> String {
    format!("entry {} {} {} {}", quote(store), quote(index), describe_key(key), describe_key(primary_key))
}

pub fn idb_dump_store(store: &mut BackingStore) -> Vec<String> {
    let mut names = store.database_names().expect("the Rust store lists the databases");
    names.sort_by(|a, b| utf16_order(a, b));
    let mut lines = Vec::new();
    for name in names {
        let database = store.database(&name).expect("the Rust store reads the metadata").expect("a listed database exists");
        lines.push(format!("database {} version {}", quote(&name), database.version));
        let mut object_stores: Vec<_> = database.object_stores.iter().collect();
        object_stores.sort_by(|a, b| utf16_order(&a.name, &b.name));
        for object_store in object_stores {
            lines.push(format!(
                "store {} keypath {} autoincrement {}",
                quote(&object_store.name),
                describe_key_path(&object_store.key_path),
                u8::from(object_store.auto_increment)
            ));
            let mut indexes: Vec<_> = object_store.indexes.iter().collect();
            indexes.sort_by(|a, b| utf16_order(&a.name, &b.name));
            for index in &indexes {
                lines.push(format!(
                    "index {} {} keypath {} unique {} multientry {}",
                    quote(&object_store.name),
                    quote(&index.name),
                    describe_key_path(&index.key_path),
                    u8::from(index.unique),
                    u8::from(index.multi_entry)
                ));
            }
            for record in store.records(&database, &object_store.name).expect("the Rust store reads the records") {
                lines.push(record_line(&object_store.name, &record.key, &record.value));
            }
            for index in &indexes {
                for entry in store.index_entries(&database, &object_store.name, &index.name).expect("the Rust store reads the index") {
                    lines.push(entry_line(&object_store.name, &index.name, &entry.key, &entry.primary_key));
                }
            }
        }
    }
    lines
}

pub fn open_idb(profile: &Path) -> BackingStore {
    BackingStore::open(&indexeddb_db(profile), IDB_ORIGIN).expect("the Rust store opens the profile's IndexedDB backing store")
}

pub fn idb_dump(profile: &Path) -> Vec<String> {
    let mut store = open_idb(profile);
    let lines = idb_dump_store(&mut store);
    store.close().expect("the Rust store closes");
    lines
}

pub fn idb_records(profile: &Path) -> BTreeMap<String, Vec<Record>> {
    let mut store = open_idb(profile);
    let database = store.database(IDB_DATABASE).expect("the metadata").expect("the witness database");
    let mut records = BTreeMap::new();
    for object_store in &database.object_stores {
        records.insert(object_store.name.clone(), store.records(&database, &object_store.name).expect("the records"));
    }
    store.close().expect("the Rust store closes");
    records
}

pub fn hydrogen_idb_profile(root: &Path) -> (PathBuf, Vec<String>) {
    let (prepared, written) = IDB_FIXTURE.get_or_init(|| {
        let profile = scratch("hydrogen-indexeddb");
        let outcome = browser(root, "idb-write", &profile, None);
        assert!(outcome.ok, "the frozen browser wrote IndexedDB records: {}", outcome.detail());
        let written = outcome.idb_lines();
        assert!(written.iter().any(|line| line.starts_with("record \"notes\" s\"n1\" ")), "the browser holds its notes: {written:#?}");
        (profile, written)
    });
    let copy = scratch("case").join(format!("indexeddb-{}", FIXTURE_COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
    copy_profile(prepared, &copy);
    (copy, written.clone())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeySource {
    Inline,
    Generated,
    Explicit,
}

#[derive(Clone, Debug)]
pub enum IdbChange {
    Put { store: &'static str, key: Key, source: KeySource, value: Value },
    Add { store: &'static str, key: Key, source: KeySource, value: Value },
    Delete { store: &'static str, key: Key },
}

fn text(value: &str) -> Value {
    Value::String(value.to_string())
}

fn string_key(value: &str) -> Key {
    Key::String(value.to_string())
}

fn note(id: &str, title: &str, slug: &str, tags: &[&str], body: Value) -> Value {
    Value::Object(vec![
        ("id".to_string(), text(id)),
        ("title".to_string(), text(title)),
        ("slug".to_string(), text(slug)),
        ("tags".to_string(), Value::Array(tags.iter().map(|tag| text(tag)).collect())),
        ("body".to_string(), body),
    ])
}

pub fn idb_changes() -> Vec<IdbChange> {
    vec![
        IdbChange::Put {
            store: "notes",
            key: string_key("n1"),
            source: KeySource::Inline,
            value: note("n1", "gamma", "first", &["green"], text("manganese rewrote n1")),
        },
        IdbChange::Delete { store: "notes", key: string_key("n2") },
        IdbChange::Add {
            store: "notes",
            key: string_key("n4"),
            source: KeySource::Inline,
            value: note("n4", "delta λ", "fourth", &["blue", "blue", "violet"], Value::Object(vec![("rich".to_string(), Value::Array(vec![Value::Number(1.0), Value::Number(2.5)]))])),
        },
        IdbChange::Put {
            store: "mixed",
            key: Key::Number(3.0),
            source: KeySource::Explicit,
            value: Value::Object(vec![("replaced".to_string(), text("manganese")), ("at".to_string(), Value::Date(1_800_000_000_000.0))]),
        },
        IdbChange::Delete { store: "mixed", key: Key::Date(86_400_000.0) },
        IdbChange::Add { store: "mixed", key: string_key("manganese-λ"), source: KeySource::Explicit, value: text("Rust wrote λ here") },
        IdbChange::Add {
            store: "mixed",
            key: Key::Array(vec![Key::Number(2.0), string_key("b")]),
            source: KeySource::Explicit,
            value: Value::Array(vec![Value::Bool(true), Value::Bool(false), Value::Undefined]),
        },
        IdbChange::Add { store: "mixed", key: Key::Number(-100.0), source: KeySource::Explicit, value: Value::Number(-0.0) },
        IdbChange::Add { store: "mixed", key: Key::Binary(vec![0xff, 0x00]), source: KeySource::Explicit, value: Value::Date(0.0) },
        IdbChange::Add { store: "counter", key: Key::Number(3.0), source: KeySource::Generated, value: text("rust generated") },
        IdbChange::Add {
            store: "counter",
            key: Key::Number(10.0),
            source: KeySource::Explicit,
            value: Value::Object(vec![("rust".to_string(), Value::Number(10.0))]),
        },
    ]
}

pub fn apply_idb_change(records: &mut BTreeMap<String, Vec<Record>>, change: &IdbChange) {
    let (store, key, value) = match change {
        IdbChange::Put { store, key, value, .. } | IdbChange::Add { store, key, value, .. } => (store, key, Some(value)),
        IdbChange::Delete { store, key } => (store, key, None),
    };
    let rows = records.get_mut(*store).unwrap_or_else(|| panic!("the model has {store}"));
    let position = rows.iter().position(|record| record.key.compare(key) != std::cmp::Ordering::Less);
    let matches = position.is_some_and(|position| rows[position].key.compare(key) == std::cmp::Ordering::Equal);
    match (value, matches) {
        (Some(value), true) => rows[position.expect("a matching position")].value = value.clone(),
        (Some(value), false) => rows.insert(position.unwrap_or(rows.len()), Record { key: key.clone(), value: value.clone() }),
        (None, true) => {
            rows.remove(position.expect("a matching position"));
        }
        (None, false) => panic!("the model deletes a record that exists: {key:?}"),
    }
}

pub fn change_idb(profile: &Path) -> Vec<String> {
    let mut store = open_idb(profile);
    let database = store.database(IDB_DATABASE).expect("the metadata").expect("the witness database");
    let mut transaction = store.transaction(&database);
    for change in idb_changes() {
        match change {
            IdbChange::Put { store, key, source, value } => {
                let given = (source == KeySource::Explicit).then(|| key.clone());
                assert_eq!(transaction.put(store, given, &value).expect("the put is queued"), key);
            }
            IdbChange::Add { store, key, source, value } => {
                let given = (source == KeySource::Explicit).then(|| key.clone());
                assert_eq!(transaction.add(store, given, &value).expect("the add is queued"), key);
            }
            IdbChange::Delete { store, key } => {
                assert!(transaction.delete(store, &key).expect("the delete is queued"), "the record to delete exists");
            }
        }
    }
    transaction.commit().expect("the transaction commits");
    let committed = idb_dump_store(&mut store);
    store.compact().expect("the Rust store compacts its tables");
    store.close().expect("the Rust store closes");
    committed
}

pub fn active_log_bytes(profile: &Path) -> u64 {
    fs::read_dir(indexeddb_db(profile))
        .expect("the database directory")
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|extension| extension == "log"))
        .map(|entry| entry.metadata().expect("a log size").len())
        .sum()
}

pub fn largest_file_bytes(directory: &Path) -> u64 {
    fs::read_dir(directory).expect("the database directory").flatten().map(|entry| entry.metadata().expect("a file size").len()).max().unwrap_or(0)
}

pub struct BytewiseImpostor;

impl Cmp for BytewiseImpostor {
    fn cmp(&self, a: &[u8], b: &[u8]) -> std::cmp::Ordering {
        a.cmp(b)
    }

    fn find_shortest_sep(&self, from: &[u8], _to: &[u8]) -> Vec<u8> {
        from.to_vec()
    }

    fn find_short_succ(&self, key: &[u8]) -> Vec<u8> {
        key.to_vec()
    }

    fn id(&self) -> &'static str {
        profile_indexeddb::COMPARATOR_NAME
    }
}

pub fn rebuild_idb_tables(profile: &Path, comparator: Comparator) {
    let path = indexeddb_db(profile);
    let options = profile_indexeddb::leveldb_options();
    let mut entries = Vec::new();
    {
        let mut db = leveldb::open_db(&path, &options).expect("the IndexedDB LevelDB opens");
        let mut iter = db.new_iter_with_options(ReadOptions { verify_checksums: true, fill_cache: true }).expect("an iterator");
        iter.seek_to_first();
        while iter.valid() {
            let (key, value) = iter.current().expect("a valid iterator entry");
            entries.push((key.to_vec(), value.to_vec()));
            iter.advance();
        }
        assert!(iter.status().is_ok(), "the iterator reads cleanly");
        db.close().expect("the database closes");
    }
    leveldb::destroy_db(&path, &options).expect("the old database is destroyed");
    let rebuilt = ChromiumOptions { create_if_missing: true, comparator, ..options };
    let mut db = leveldb::open_db(&path, &rebuilt).expect("the rebuilt database is created");
    let mut batch = WriteBatch::default();
    for (key, value) in &entries {
        batch.put(key, value);
    }
    db.write(batch, true).expect("every entry is written");
    db.compact_key_range(None, None).expect("the entries are compacted into a table");
    db.close().expect("the rebuilt database closes");
}

pub fn raw_idb_put(profile: &Path, store_name: &str, encoded_key: &[u8], bits: &[u8]) {
    let (database_id, store_id) = {
        let mut store = open_idb(profile);
        let database = store.database(IDB_DATABASE).expect("the metadata").expect("the witness database");
        let store_id = database.object_store(store_name).expect("the object store").id;
        store.close().expect("the Rust store closes");
        (database.id, store_id)
    };
    let mut db = leveldb::open_db(&indexeddb_db(profile), &profile_indexeddb::leveldb_options()).expect("the IndexedDB LevelDB opens");
    let last_version_key = coding::object_store_metadata_key(database_id, store_id, ObjectStoreMetadataType::LastVersion as u8);
    let stored = db.get(&last_version_key).expect("a read").expect("the store's last version").to_vec();
    let version = coding::decode_int(&mut stored.as_slice()).expect("an Int") + 1;
    let mut int = Vec::new();
    coding::encode_int(version, &mut int);
    let mut row = Vec::new();
    coding::encode_var_int(version, &mut row);
    row.extend_from_slice(bits);
    let mut batch = WriteBatch::default();
    batch.put(&last_version_key, &int);
    batch.put(&coding::object_store_data_key(database_id, store_id, encoded_key), &row);
    batch.put(&coding::exists_entry_key(database_id, store_id, encoded_key), &int);
    db.write(batch, true).expect("a synchronous raw write");
    db.flush_background_work();
    db.close().expect("the database closes");
}

pub fn little_endian_string_key(text: &str) -> Vec<u8> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut encoded = vec![1];
    coding::encode_var_int(units.len() as i64, &mut encoded);
    for unit in units {
        encoded.extend_from_slice(&unit.to_le_bytes());
    }
    encoded
}

pub fn big_endian_two_byte_value(text: &str) -> Vec<u8> {
    let units = text.encode_utf16().count();
    assert!(text.chars().any(|character| (character as u32) > 0xff), "the control value is a two-byte string");
    let mut bits = Value::String(text.to_string()).encode().expect("the control value encodes");
    let start = bits.len() - 2 * units;
    for pair in bits[start..].as_chunks_mut::<2>().0 {
        pair.swap(0, 1);
    }
    bits
}
