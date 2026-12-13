use std::fs;
use std::path::{Path, PathBuf};

use crate::chrome_time::ChromeTime;
use crate::cookie::{CanonicalCookie, PartitionKey, Priority, SameSite, SourceScheme, SourceType};
use crate::cookie_crypto::CookieCrypto;
use crate::cookie_crypto;
use crate::cookie_store::{Batch, BootstrapLimits, CommitProblem, CookieMutation, CookieStore, LoadProblem, SessionCookies, StoreConfig, StoreError};
use crate::cookie_store;
use sqlite::database::{Database, DatabaseOptions};
use sqlite::sql_value::SqlValue;
use crate::stored_row::{RowProblem, StoredRow};

const HYDROGEN_ELSEWHERE: &str = "763130B9792825587968DD2793B706254CB0F78C4A55BAC61270F9D4943B53BD98351D2D4F8EF1736FD675142F1C171C040365";
const HYDROGEN_SCHEMA: [&str; 3] = [
    "CREATE TABLE meta(key LONGVARCHAR NOT NULL UNIQUE PRIMARY KEY, value LONGVARCHAR)",
    "CREATE TABLE cookies(creation_utc INTEGER NOT NULL,host_key TEXT NOT NULL,top_frame_site_key TEXT NOT NULL,name TEXT NOT NULL,value TEXT NOT NULL,encrypted_value BLOB NOT NULL,path TEXT NOT NULL,expires_utc INTEGER NOT NULL,is_secure INTEGER NOT NULL,is_httponly INTEGER NOT NULL,last_access_utc INTEGER NOT NULL,has_expires INTEGER NOT NULL,is_persistent INTEGER NOT NULL,priority INTEGER NOT NULL,samesite INTEGER NOT NULL,source_scheme INTEGER NOT NULL,source_port INTEGER NOT NULL,last_update_utc INTEGER NOT NULL,source_type INTEGER NOT NULL,has_cross_site_ancestor INTEGER NOT NULL)",
    "CREATE UNIQUE INDEX cookies_unique_index ON cookies(host_key, top_frame_site_key, has_cross_site_ancestor, name, path, source_scheme, source_port)",
];
const CREATION: i64 = 13_440_000_000_000_000;
const DAY: i64 = 86_400_000_000;

fn config(session_cookies: SessionCookies) -> StoreConfig {
    StoreConfig::new(session_cookies, Some(CookieCrypto::posix()))
}

fn scratch(name: &str) -> PathBuf {
    let directory = std::env::temp_dir().join(format!("profile-cookies-{name}-{}", std::process::id()));
    if directory.exists() {
        fs::remove_dir_all(&directory).expect("a stale scratch directory is removable");
    }
    fs::create_dir_all(&directory).expect("a scratch directory");
    directory.join("Default/Cookies")
}

fn raw(path: &Path) -> Database {
    let mut db = Database::new(DatabaseOptions {
        wal_mode: false,
        exclusive_locking: false,
        read_only: false,
        mmap_enabled: true,
        enable_triggers: false,
        enable_views: false,
        no_sync: false,
        page_size: 4096,
        cache_size: 0,
    });
    assert!(db.open(path), "the raw adapter opens {}", path.display());
    db
}

fn query(path: &Path, sql: &str) -> Vec<Vec<SqlValue>> {
    let mut db = raw(path);
    let rows = db.query_rows(sql.as_bytes()).unwrap_or_else(|| panic!("{sql} runs"));
    db.close();
    rows
}

fn execute(path: &Path, sql: &str) {
    let mut db = raw(path);
    assert!(db.execute(sql), "{sql} runs");
    db.close();
}

#[test]
fn failed_cookie_index_creation_leaves_no_partial_schema() {
    let path = scratch("schema-rollback");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    execute(&path, "CREATE TABLE fixture(id INTEGER); CREATE INDEX cookies_unique_index ON fixture(id)");

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    assert!(matches!(CookieStore::open_and_load_until(&path, config(SessionCookies::Discard), deadline),
        Err(StoreError::Schema)));
    assert!(query(&path, "SELECT name FROM sqlite_schema WHERE name IN ('meta','cookies')").is_empty());

    execute(&path, "DROP TABLE fixture");
    let (store, _) = CookieStore::open_and_load_until(&path, config(SessionCookies::Discard),
        std::time::Instant::now() + std::time::Duration::from_secs(15)).unwrap();
    store.close().unwrap();
    assert_eq!(query(&path, "SELECT name FROM sqlite_schema WHERE name='cookies_unique_index'").len(), 1);
}

fn cookie(name: &str, domain: &str) -> CanonicalCookie {
    CanonicalCookie {
        name: name.to_string(),
        value: format!("{name}-value"),
        domain: domain.to_string(),
        path: "/".to_string(),
        creation: ChromeTime::from_windows_epoch_micros(CREATION),
        expiry: ChromeTime::from_windows_epoch_micros(CREATION + 30 * DAY),
        last_access: ChromeTime::from_windows_epoch_micros(CREATION + 1),
        last_update: ChromeTime::from_windows_epoch_micros(CREATION + 2),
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

fn variety() -> Vec<CanonicalCookie> {
    let mut cookies = Vec::new();
    let mut strict = cookie("strict", "profile.test");
    strict.http_only = true;
    strict.same_site = SameSite::Strict;
    strict.priority = Priority::High;
    cookies.push(strict);
    let mut lax = cookie("lax", ".profile.test");
    lax.same_site = SameSite::Lax;
    lax.priority = Priority::Low;
    lax.secure = false;
    lax.source_scheme = SourceScheme::NonSecure;
    lax.source_port = 80;
    lax.source_type = SourceType::Script;
    cookies.push(lax);
    let mut partitioned = cookie("partitioned", "profile.test");
    partitioned.same_site = SameSite::NoRestriction;
    partitioned.partition_key = Some(PartitionKey { top_level_site: "https://top.test".to_string(), has_cross_site_ancestor: false });
    partitioned.source_port = 8443;
    partitioned.source_type = SourceType::Other;
    cookies.push(partitioned);
    let mut crossed = cookies[2].clone();
    crossed.partition_key = Some(PartitionKey { top_level_site: "https://top.test".to_string(), has_cross_site_ancestor: true });
    cookies.push(crossed);
    let mut unset = cookie("unset", "other.test");
    unset.source_scheme = SourceScheme::Unset;
    unset.source_port = -1;
    unset.path = "/app".to_string();
    unset.value = String::new();
    cookies.push(unset);
    let mut session = cookie("session", "profile.test");
    session.expiry = ChromeTime::NULL;
    cookies.push(session);
    cookies
}

fn sorted(mut cookies: Vec<CanonicalCookie>) -> Vec<CanonicalCookie> {
    cookies.sort_by_key(CanonicalCookie::strictly_unique_key);
    cookies
}

fn write(path: &Path, cookies: &[CanonicalCookie]) {
    let mut store = CookieStore::open(path, config(SessionCookies::Restore)).expect("the store opens");
    for cookie in cookies {
        store.add(cookie).expect("the add is queued");
    }
    let report = store.close().expect("the close commits");
    assert!(report.problems.is_empty(), "every add commits: {report:?}");
}

fn reload(path: &Path, session_cookies: SessionCookies) -> (Vec<CanonicalCookie>, Vec<LoadProblem>) {
    let mut store = CookieStore::open(path, config(session_cookies)).expect("the store reopens");
    let loaded = store.load().expect("the store loads");
    store.close().expect("the store closes");
    (sorted(loaded.cookies), loaded.problems)
}

fn hex(text: &str) -> Vec<u8> {
    (0..text.len()).step_by(2).map(|index| u8::from_str_radix(&text[index..index + 2], 16).expect("hex")).collect()
}

#[test]
fn posix_crypto_reproduces_a_hydrogen_ciphertext() {
    let crypto = CookieCrypto::posix();
    let stored = hex(HYDROGEN_ELSEWHERE);
    let mut expected = cookie_crypto::domain_hash(b"other.test").to_vec();
    expected.extend_from_slice(b"other-value");
    assert_eq!(crypto.decrypt(&stored), Some(expected.clone()), "the v10 key and fixed IV decrypt Hydrogen's value");
    assert_eq!(crypto.encrypt(&expected), stored, "encryption with the fixed IV is deterministic and matches Hydrogen");
    assert_eq!(crypto.decrypt(b"v11whatever"), None, "an unknown provider prefix does not decrypt");
    assert_eq!(crypto.decrypt(b""), Some(Vec::new()));
    assert!(crypto.encrypt(b"").is_empty(), "the empty string encrypts to nothing, as os_crypt does");
}

#[test]
fn a_fresh_store_has_the_version_24_schema_and_meta_table() {
    let path = scratch("schema");
    CookieStore::open(&path, config(SessionCookies::Discard)).expect("a fresh store").close().expect("closes");
    let schema: Vec<Vec<u8>> = query(&path, "SELECT sql FROM sqlite_schema WHERE sql IS NOT NULL ORDER BY rowid")
        .into_iter()
        .map(|row| row[0].text())
        .collect();
    let expected: Vec<Vec<u8>> = HYDROGEN_SCHEMA.iter().map(|sql| sql.as_bytes().to_vec()).collect();
    assert_eq!(schema, expected, "the schema text is Chromium's");
    let meta = query(&path, "SELECT key, value FROM meta ORDER BY key");
    let meta: Vec<(Vec<u8>, i64)> = meta.iter().map(|row| (row[0].text(), row[1].int64())).collect();
    assert_eq!(meta, vec![(b"last_compatible_version".to_vec(), 24), (b"mmap_status".to_vec(), -1), (b"version".to_vec(), 24)]);
    assert!(path.with_file_name("Cookies-journal").exists(), "TRUNCATE journal mode leaves the journal file");
}

#[test]
fn every_column_survives_a_close_and_reopen() {
    let path = scratch("round-trip");
    let cookies = variety();
    write(&path, &cookies);
    let (loaded, problems) = reload(&path, SessionCookies::Restore);
    assert!(problems.is_empty(), "{problems:?}");
    assert_eq!(loaded, sorted(cookies));
}

#[test]
fn rows_use_chromiums_encoding() {
    let path = scratch("encoding");
    write(&path, &variety());
    let mut store = CookieStore::open(&path, config(SessionCookies::Restore)).expect("reopens");
    let rows = store.stored_rows().expect("rows");
    store.close().expect("closes");
    let crypto = CookieCrypto::posix();
    for row in &rows {
        assert!(row.value.is_empty(), "the plaintext column is empty when encrypting");
        assert!(row.encrypted_value.starts_with(b"v10"), "the value carries the posix provider tag");
        let plaintext = crypto.decrypt(&row.encrypted_value).expect("decrypts");
        assert!(plaintext.starts_with(&cookie_crypto::domain_hash(&row.host_key)), "version 24 prefixes the host key hash");
        assert_eq!(row.has_expires, row.is_persistent);
        if row.top_frame_site_key.is_empty() {
            assert_eq!(row.has_cross_site_ancestor, 1, "unpartitioned cookies serialize the ancestor bit as true");
        }
    }
    let strict = rows.iter().find(|row| row.name == b"strict").expect("strict row");
    assert_eq!((strict.priority, strict.samesite, strict.source_scheme, strict.source_port, strict.source_type), (2, 2, 2, 443, 1));
    assert_eq!((strict.creation_utc, strict.expires_utc, strict.last_access_utc, strict.last_update_utc), (CREATION, CREATION + 30 * DAY, CREATION + 1, CREATION + 2));
    let lax = rows.iter().find(|row| row.name == b"lax").expect("lax row");
    assert_eq!((lax.priority, lax.samesite, lax.source_scheme, lax.source_port, lax.source_type, lax.is_secure), (0, 1, 1, 80, 2, 0));
    let partitioned: Vec<(i64, i64)> = rows.iter().filter(|row| row.top_frame_site_key == b"https://top.test").map(|row| (row.samesite, row.has_cross_site_ancestor)).collect();
    assert_eq!(partitioned, vec![(0, 0), (0, 1)], "the ancestor bit is part of the unique key");
    let session = rows.iter().find(|row| row.name == b"session").expect("session row");
    assert_eq!((session.expires_utc, session.has_expires, session.is_persistent), (0, 0, 0));
    let types = query(&path, "SELECT typeof(value), typeof(encrypted_value) FROM cookies LIMIT 1");
    assert_eq!((types[0][0].text(), types[0][1].text()), (b"text".to_vec(), b"blob".to_vec()));
}

#[test]
fn a_store_without_crypto_writes_plaintext_and_an_empty_blob() {
    let path = scratch("plaintext");
    let mut store = CookieStore::open(&path, StoreConfig { crypto: None, ..config(SessionCookies::Restore) }).expect("opens");
    store.add(&cookie("plain", "profile.test")).expect("queued");
    store.close().expect("closes");
    let rows = query(&path, "SELECT value, typeof(encrypted_value), length(encrypted_value) FROM cookies");
    assert_eq!((rows[0][0].text(), rows[0][1].text(), rows[0][2].int64()), (b"plain-value".to_vec(), b"blob".to_vec(), 0));
    let (loaded, problems) = reload(&path, SessionCookies::Restore);
    assert!(problems.is_empty());
    assert_eq!(loaded, vec![cookie("plain", "profile.test")], "a crypto store still reads plaintext rows");
}

#[test]
fn the_batch_collapses_operations_per_cookie_and_commits_at_512() {
    let path = scratch("batch");
    let mut store = CookieStore::open(&path, config(SessionCookies::Restore)).expect("opens");
    let first = cookie("first", "profile.test");
    assert_eq!(store.add(&first).expect("queued"), Batch::Scheduled, "the first operation schedules a commit");
    assert_eq!(store.update_access_time(&first).expect("queued"), Batch::Queued);
    assert_eq!(store.update_access_time(&first).expect("queued"), Batch::Queued);
    assert_eq!(store.queued_operations(), 2, "consecutive access updates collapse");
    store.delete(&first).expect("queued");
    assert_eq!(store.queued_operations(), 1, "a delete supersedes earlier operations");
    store.add(&first).expect("queued");
    assert_eq!(store.queued_operations(), 2);
    let mut outcome = Batch::Queued;
    for index in 0..506 {
        outcome = store.add(&cookie(&format!("bulk{index}"), "profile.test")).expect("queued");
    }
    assert_eq!(outcome, Batch::Queued, "511 calls stay queued");
    let committed = store.add(&cookie("last", "profile.test")).expect("committed");
    let Batch::Committed(report) = committed else { panic!("the 512th call commits: {committed:?}") };
    assert_eq!((report.applied, report.problems.len()), (509, 0), "the delete and add of first, 506 bulk adds and last ran");
    assert_eq!(store.queued_operations(), 0);
    assert_eq!(store.add(&cookie("next", "profile.test")).expect("queued"), Batch::Scheduled, "a new batch starts");
    store.close().expect("closes");
    let (loaded, _) = reload(&path, SessionCookies::Restore);
    assert_eq!(loaded.len(), 509);
}

#[test]
fn a_commit_applies_each_operation_inside_one_transaction_and_reports_failures() {
    let path = scratch("commit");
    write(&path, &[cookie("existing", "profile.test")]);
    let mut store = CookieStore::open(&path, config(SessionCookies::Restore)).expect("opens");
    let mut renewed = cookie("existing", "profile.test");
    renewed.value = "renewed".to_string();
    store.add(&renewed).expect("queued");
    store.add(&cookie("fresh", "profile.test")).expect("queued");
    let mut accessed = cookie("fresh", "profile.test");
    accessed.last_access = ChromeTime::from_windows_epoch_micros(CREATION + DAY);
    store.update_access_time(&accessed).expect("queued");
    let report = store.flush().expect("the transaction commits");
    assert_eq!(report.problems, vec![CommitProblem::Add], "an add without its delete violates the unique index");
    assert_eq!(report.applied, 2);
    store.close().expect("closes");
    let (loaded, _) = reload(&path, SessionCookies::Restore);
    let values: Vec<(&str, &str, i64)> = loaded.iter().map(|cookie| (cookie.name.as_str(), cookie.value.as_str(), cookie.last_access.windows_epoch_micros())).collect();
    assert_eq!(values, vec![("existing", "existing-value", CREATION + 1), ("fresh", "fresh-value", CREATION + DAY)]);
}

#[test]
fn atomic_cookie_mutations_rollback_the_whole_batch_on_failure() {
    let path = scratch("atomic-cookie-mutations");
    let original = cookie("existing", "profile.test");
    write(&path, std::slice::from_ref(&original));
    let mut store = CookieStore::open(&path, config(SessionCookies::Restore)).expect("opens");
    let replacement = { let mut value = original.clone(); value.value = "replacement".into(); value };
    let fresh = cookie("fresh", "profile.test");
    let failed = [CookieMutation::Delete(&original), CookieMutation::Add(&replacement),
        CookieMutation::Add(&fresh), CookieMutation::Add(&fresh)];
    assert!(matches!(store.apply_atomic(&failed), Err(StoreError::Transaction)));
    assert!(matches!(store.apply_atomic(&[CookieMutation::Add(&fresh)]), Err(StoreError::Open)));
    assert!(matches!(store.add(&fresh), Err(StoreError::Open)));
    store.close().expect("closes");
    let (loaded, _) = reload(&path, SessionCookies::Restore);
    assert_eq!(loaded, [original.clone()], "a duplicate insert must not publish any partial batch");

    let mut store = CookieStore::open(&path, config(SessionCookies::Restore)).expect("reopens");
    store.apply_atomic(&[CookieMutation::Delete(&original), CookieMutation::Add(&replacement), CookieMutation::Add(&fresh)])
        .expect("the ordered replacement and insert commit");
    store.close().expect("closes");
    let (loaded, _) = reload(&path, SessionCookies::Restore);
    assert_eq!(loaded, [replacement, fresh]);
}

#[test]
fn atomic_cookie_mutations_do_not_overtake_queued_store_operations() {
    let path = scratch("atomic-cookie-pending");
    let mut store = CookieStore::open(&path, config(SessionCookies::Restore)).expect("opens");
    let pending = cookie("pending", "profile.test");
    let newer = cookie("newer", "profile.test");
    store.add(&pending).expect("queues the earlier operation");
    assert!(matches!(store.apply_atomic(&[CookieMutation::Add(&newer)]), Err(StoreError::Step(_))));
    assert_eq!(store.queued_operations(), 1);
    store.flush().expect("flushes the original operation");
    store.apply_atomic(&[CookieMutation::Add(&newer)]).expect("the later batch commits after flush");
    store.close().expect("closes");
    let (loaded, _) = reload(&path, SessionCookies::Restore);
    assert_eq!(loaded.len(), 2);
    assert!(loaded.contains(&pending) && loaded.contains(&newer));
}

#[test]
fn close_and_drop_commit_pending_operations() {
    let path = scratch("drop");
    {
        let mut store = CookieStore::open(&path, config(SessionCookies::Restore)).expect("opens");
        store.add(&cookie("dropped", "profile.test")).expect("queued");
    }
    let (loaded, _) = reload(&path, SessionCookies::Restore);
    assert_eq!(loaded, vec![cookie("dropped", "profile.test")]);
}

#[test]
fn opening_without_session_restore_deletes_session_rows() {
    let path = scratch("session");
    write(&path, &variety());
    let restored = path.with_file_name("Restored");
    fs::copy(&path, &restored).expect("a copy");
    let (kept, _) = reload(&restored, SessionCookies::Restore);
    assert!(kept.iter().any(|cookie| cookie.name == "session"), "restore keeps session cookies");
    let (loaded, _) = reload(&path, SessionCookies::Discard);
    assert!(loaded.iter().all(CanonicalCookie::is_persistent));
    let remaining = query(&path, "SELECT count(*) FROM cookies WHERE is_persistent != 1");
    assert_eq!(remaining[0][0].int64(), 0, "the session row was deleted on open");
}

#[test]
fn a_reload_returns_the_committed_persistent_cookies_again() {
    let path = scratch("reload");
    write(&path, &[]);
    let mut store = CookieStore::open(&path, config(SessionCookies::Discard)).expect("the store opens");
    assert!(store.load().expect("the store loads").cookies.is_empty());
    let kept = variety().into_iter().filter(CanonicalCookie::is_persistent).collect::<Vec<_>>();
    for cookie in variety() { store.add(&cookie).expect("queued"); }
    store.flush().expect("committed");
    assert!(store.load().expect("a second load").cookies.is_empty(), "a load hands each host over once");
    let reloaded = store.reload().expect("the store reloads");
    assert!(reloaded.problems.is_empty(), "{:?}", reloaded.problems);
    assert_eq!(sorted(reloaded.cookies), sorted(kept));
    store.close().expect("the store closes");
}

#[test]
fn a_row_that_cannot_load_drops_its_registrable_domain_group() {
    for (label, damage, problem) in [
        ("unhashed", 0, RowProblem::HashFailed),
        ("both", 1, RowProblem::ValuesInBothFields),
        ("garbled", 2, RowProblem::DecryptFailed),
        ("priority", 3, RowProblem::InvalidPriority),
    ] {
        let path = scratch(label);
        write(&path, &[cookie("a", "a.example.test"), cookie("b", "b.example.test"), cookie("c", "other.test")]);
        let crypto = CookieCrypto::posix();
        let mut row = StoredRow::from_cookie(&cookie("broken", "a.example.test"), Some(&crypto));
        match damage {
            0 => row.encrypted_value = crypto.encrypt(b"broken-value"),
            1 => row.value = b"plaintext".to_vec(),
            2 => row.encrypted_value.truncate(row.encrypted_value.len() - 1),
            _ => row.priority = 7,
        }
        let mut store = CookieStore::open(&path, config(SessionCookies::Restore)).expect("opens");
        store.insert_row(&row).expect("the damaged row is inserted");
        store.close().expect("closes");
        let (loaded, problems) = reload(&path, SessionCookies::Restore);
        assert_eq!(problems, vec![LoadProblem::Row(problem)], "{label}");
        assert_eq!(loaded, vec![cookie("c", "other.test")], "{label}: the example.test group is dropped");
        let hosts = query(&path, "SELECT DISTINCT host_key FROM cookies");
        assert_eq!(hosts.iter().map(|row| row[0].text()).collect::<Vec<_>>(), vec![b"other.test".to_vec()], "{label}: the group's rows are deleted");
    }
}

#[test]
fn an_encrypted_row_without_crypto_fails_its_group() {
    let path = scratch("no-crypto");
    write(&path, &[cookie("a", "profile.test")]);
    let mut store = CookieStore::open(&path, StoreConfig { crypto: None, ..config(SessionCookies::Restore) }).expect("opens");
    let loaded = store.load().expect("loads");
    store.close().expect("closes");
    assert_eq!((loaded.cookies.len(), loaded.problems), (0, vec![LoadProblem::Row(RowProblem::NoCrypto)]));
}

#[test]
fn an_invalid_partition_key_deletes_only_its_rows() {
    let path = scratch("partition");
    write(&path, &[cookie("a", "profile.test"), cookie("b", "profile.test")]);
    let mut store = CookieStore::open(&path, config(SessionCookies::Restore)).expect("opens");
    for site in ["https://sub.top.test", "https://top.test:8443", "https://Top.test", "ftp://top.test:2121", "data://"] {
        let mut bad = cookie("bad", "profile.test");
        bad.partition_key = Some(PartitionKey { top_level_site: site.to_string(), has_cross_site_ancestor: false });
        store.insert_row(&StoredRow::from_cookie(&bad, Some(&CookieCrypto::posix()))).expect("inserted");
    }
    store.close().expect("closes");
    let (loaded, problems) = reload(&path, SessionCookies::Restore);
    assert!(problems.is_empty(), "a partition key failure is not a group failure: {problems:?}");
    assert_eq!(loaded, vec![cookie("a", "profile.test"), cookie("b", "profile.test")]);
    let rows = query(&path, "SELECT count(*) FROM cookies");
    assert_eq!(rows[0][0].int64(), 2, "the rows with invalid partition keys were deleted");
}

#[test]
fn non_http_debugger_partition_keys_survive_reopen() {
    let path = scratch("debugger-partitions");
    let cookies = ["file://", "file://server", "ftp://top.test", "ws://top.test", "wss://top.test"]
        .map(|site| {
            let mut cookie = cookie("partitioned", "profile.test");
            cookie.partition_key = Some(PartitionKey { top_level_site: site.into(), has_cross_site_ancestor: false });
            cookie
        });
    write(&path, &cookies);
    assert_eq!(reload(&path, SessionCookies::Restore), (sorted(cookies.into()), Vec::new()));
}

#[test]
fn version_23_migrates_by_prefixing_the_domain_hash() {
    let path = scratch("v23");
    write(&path, &[cookie("a", "profile.test")]);
    let crypto = CookieCrypto::posix();
    let unhashed = crypto.encrypt(b"a-value");
    let mut legacy = StoredRow::from_cookie(&cookie("b", "profile.test"), None);
    legacy.value = b"plain-b".to_vec();
    let mut store = CookieStore::open(&path, config(SessionCookies::Restore)).expect("opens");
    store.insert_row(&legacy).expect("inserted");
    store.close().expect("closes");
    let literal: String = unhashed.iter().map(|byte| format!("{byte:02X}")).collect();
    execute(&path, &format!("UPDATE cookies SET encrypted_value = X'{literal}' WHERE name = 'a'"));
    execute(&path, "UPDATE meta SET value = 23 WHERE key IN ('version', 'last_compatible_version')");
    let (loaded, problems) = reload(&path, SessionCookies::Restore);
    assert!(problems.is_empty(), "{problems:?}");
    let values: Vec<(&str, &str)> = loaded.iter().map(|cookie| (cookie.name.as_str(), cookie.value.as_str())).collect();
    assert_eq!(values, vec![("a", "a-value"), ("b", "plain-b")]);
    let meta = query(&path, "SELECT value FROM meta WHERE key IN ('version', 'last_compatible_version')");
    assert!(meta.iter().all(|row| row[0].int64() == 24), "the meta table is at version 24");
    let plaintext = query(&path, "SELECT count(*) FROM cookies WHERE value != ''");
    assert_eq!(plaintext[0][0].int64(), 0, "the migration encrypted the plaintext row");
}

#[test]
fn a_too_new_database_is_razed_and_refused() {
    let path = scratch("too-new");
    write(&path, &[cookie("a", "profile.test")]);
    execute(&path, "UPDATE meta SET value = 25 WHERE key = 'last_compatible_version'");
    let error = CookieStore::open(&path, config(SessionCookies::Restore)).expect_err("a too-new database is refused");
    assert!(matches!(error, StoreError::TooNew { compatible_version: 25 }), "{error:?}");
    let tables = query(&path, "SELECT count(*) FROM sqlite_schema");
    assert_eq!(tables[0][0].int64(), 0, "Chromium's Reset razes the database");
}

#[test]
fn an_unsupported_version_is_replaced_by_a_fresh_database() {
    let path = scratch("unsupported");
    write(&path, &[cookie("a", "profile.test")]);
    execute(&path, "UPDATE meta SET value = 22 WHERE key IN ('version', 'last_compatible_version')");
    let (loaded, problems) = reload(&path, SessionCookies::Restore);
    assert!(loaded.is_empty() && problems.is_empty(), "the version 22 store is deleted and recreated");
    let meta = query(&path, "SELECT value FROM meta WHERE key = 'version'");
    assert_eq!(meta[0][0].int64(), i64::from(cookie_store::CURRENT_VERSION));
}

#[test]
fn bounded_bootstrap_limits_rows_and_raw_bytes_before_modifying_profile() {
    let path = scratch("bounded-bootstrap");
    let first = cookie("first", "a.example.test");
    let second = cookie("second", "b.example.test");
    write(&path, &[first.clone(), second.clone()]);
    let before = fs::read(&path).unwrap();
    assert!(matches!(CookieStore::open_bounded(&path, config(SessionCookies::Discard), BootstrapLimits { max_rows: 1, max_bytes: usize::MAX }), Err(StoreError::BootstrapLimit)));
    assert_eq!(fs::read(&path).unwrap(), before);
    let row1 = StoredRow::from_cookie(&first, config(SessionCookies::Restore).crypto.as_ref());
    let row2 = StoredRow::from_cookie(&second, config(SessionCookies::Restore).crypto.as_ref());
    let size = |row: &StoredRow| 256 + row.host_key.len() + row.top_frame_site_key.len() + row.name.len() + row.value.len() + row.encrypted_value.len() + row.path.len();
    let bytes = size(&row1) + size(&row2);
    assert!(matches!(CookieStore::open_bounded(&path, config(SessionCookies::Restore), BootstrapLimits { max_rows: 2, max_bytes: bytes - 1 }), Err(StoreError::BootstrapLimit)));
    assert_eq!(fs::read(&path).unwrap(), before);
    let (store, loaded) = CookieStore::open_bounded(&path, config(SessionCookies::Restore), BootstrapLimits { max_rows: 2, max_bytes: bytes }).unwrap();
    assert_eq!(sorted(loaded.cookies), sorted(vec![first, second]));
    assert!(loaded.problems.is_empty());
    store.close().unwrap();
}

#[test]
fn bounded_bootstrap_rejects_one_oversized_host_or_blob() {
    for field in ["host_key", "encrypted_value", "creation_utc", "extra"] {
        let path = scratch(field);
        write(&path, &[cookie("large", "example.test")]);
        if field == "extra" { execute(&path, "ALTER TABLE cookies ADD COLUMN extra BLOB"); }
        execute(&path, &format!("UPDATE cookies SET {field} = zeroblob(1048576)"));
        let before = fs::read(&path).unwrap();
        assert!(matches!(CookieStore::open_bounded(&path, config(SessionCookies::Restore), BootstrapLimits { max_rows: 10, max_bytes: 4096 }), Err(StoreError::BootstrapLimit)));
        assert_eq!(fs::read(&path).unwrap(), before);
    }
}

#[test]
fn bounded_bootstrap_preserves_group_recovery_and_session_policy() {
    let path = scratch("bounded-recovery");
    let mut session = cookie("session", "other.test");
    session.expiry = ChromeTime::NULL;
    write(&path, &[cookie("good", "good.test"), cookie("bad", "bad.test"), session]);
    execute(&path, "UPDATE cookies SET priority = 99 WHERE host_key = 'bad.test'");
    let (store, loaded) = CookieStore::open_bounded(&path, config(SessionCookies::Discard), BootstrapLimits { max_rows: 20, max_bytes: 100_000 }).unwrap();
    assert_eq!(loaded.cookies, vec![cookie("good", "good.test")]);
    assert_eq!(loaded.problems, vec![LoadProblem::Row(RowProblem::InvalidPriority)]);
    store.close().unwrap();
    assert_eq!(query(&path, "SELECT count(*) FROM cookies")[0][0].int64(), 1);
}

#[test]
fn bounded_bootstrap_recreates_unsupported_legacy_session() {
    let path = scratch("bounded-v22");
    write(&path, &[cookie("old", "legacy.test")]);
    execute(&path, "UPDATE meta SET value = 22 WHERE key IN ('version', 'last_compatible_version')");
    let (store, loaded) = CookieStore::open_bounded(&path, config(SessionCookies::Restore), BootstrapLimits { max_rows: 0, max_bytes: 0 }).unwrap();
    assert!(loaded.cookies.is_empty() && loaded.problems.is_empty());
    store.close().unwrap();
    assert_eq!(query(&path, "SELECT value FROM meta WHERE key = 'version'")[0][0].int64(), i64::from(cookie_store::CURRENT_VERSION));
}

#[test]
fn bounded_bootstrap_migrates_v23_only_after_size_check() {
    let path = scratch("bounded-v23");
    write(&path, &[cookie("a", "profile.test")]);
    let encrypted = CookieCrypto::posix().encrypt(b"a-value");
    let literal: String = encrypted.iter().map(|byte| format!("{byte:02X}")).collect();
    execute(&path, &format!("UPDATE cookies SET encrypted_value = X'{literal}'"));
    execute(&path, "UPDATE meta SET value = 23 WHERE key IN ('version', 'last_compatible_version')");
    let before = fs::read(&path).unwrap();
    assert!(matches!(CookieStore::open_bounded(&path, config(SessionCookies::Restore), BootstrapLimits { max_rows: 0, max_bytes: 0 }), Err(StoreError::BootstrapLimit)));
    assert_eq!(fs::read(&path).unwrap(), before);
    let (store, loaded) = CookieStore::open_bounded(&path, config(SessionCookies::Restore), BootstrapLimits { max_rows: 10, max_bytes: 10_000 }).unwrap();
    assert_eq!(loaded.cookies, vec![cookie("a", "profile.test")]);
    assert!(loaded.problems.is_empty());
    store.close().unwrap();
    assert_eq!(query(&path, "SELECT value FROM meta WHERE key = 'version'")[0][0].int64(), 24);
}

#[test]
fn bounded_bootstrap_scans_a_realistic_profile_at_the_exact_limit() {
    let path = scratch("bounded-realistic");
    let plain = StoreConfig::new(SessionCookies::Restore, None);
    let rows: Vec<_> = (0..3300).map(|index| cookie(&format!("cookie-{index}"), "profile.test")).collect();
    let bytes: usize = rows.iter().map(|cookie| {
        256 + cookie.domain.len() + cookie.name.len() + cookie.value.len() + cookie.path.len()
    }).sum();
    let mut store = CookieStore::open(&path, plain.clone()).unwrap();
    let mutations: Vec<_> = rows.iter().map(CookieMutation::Add).collect();
    store.apply_atomic(&mutations).unwrap();
    store.close().unwrap();
    let (store, loaded) = CookieStore::open_bounded(&path, plain, BootstrapLimits { max_rows: rows.len(), max_bytes: bytes }).unwrap();
    assert_eq!(sorted(loaded.cookies), sorted(rows));
    assert!(loaded.problems.is_empty());
    store.close().unwrap();
}

#[test]
fn bounded_bootstrap_rejects_oversized_version_metadata_without_changes() {
    let path = scratch("bounded-meta");
    write(&path, &[cookie("a", "profile.test")]);
    execute(&path, "UPDATE meta SET value = zeroblob(1048576) WHERE key = 'version'");
    let before = fs::read(&path).unwrap();
    assert!(matches!(CookieStore::open_bounded(&path, config(SessionCookies::Discard), BootstrapLimits { max_rows: 10, max_bytes: 4096 }), Err(StoreError::BootstrapLimit)));
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn bounded_bootstrap_handles_shadowed_rowid_without_reading_its_value() {
    let path = scratch("bounded-shadowed-rowid");
    write(&path, &[cookie("a", "profile.test")]);
    execute(&path, "ALTER TABLE cookies ADD COLUMN rowid BLOB");
    execute(&path, "UPDATE cookies SET rowid = zeroblob(1048576)");
    let before = fs::read(&path).unwrap();
    assert!(matches!(CookieStore::open_bounded(&path, config(SessionCookies::Restore), BootstrapLimits { max_rows: 10, max_bytes: 4096 }), Err(StoreError::BootstrapLimit)));
    assert_eq!(fs::read(&path).unwrap(), before);
    execute(&path, "ALTER TABLE cookies ADD COLUMN _rowid_ INTEGER");
    execute(&path, "ALTER TABLE cookies ADD COLUMN oid INTEGER");
    let before = fs::read(&path).unwrap();
    assert!(matches!(CookieStore::open_bounded(&path, config(SessionCookies::Restore), BootstrapLimits { max_rows: 10, max_bytes: 4096 }), Err(StoreError::Statement("unshadowed bootstrap rowid"))));
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn bounded_bootstrap_rejects_without_rowid_metadata_without_writes() {
    let path = scratch("bounded-without-rowid");
    write(&path, &[cookie("a", "profile.test")]);
    execute(&path, "ALTER TABLE meta RENAME TO old_meta");
    execute(&path, "CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID");
    execute(&path, "INSERT INTO meta SELECT * FROM old_meta");
    execute(&path, "DROP TABLE old_meta");
    let before = fs::read(&path).unwrap();
    assert!(matches!(CookieStore::open_bounded(&path, config(SessionCookies::Restore), BootstrapLimits { max_rows: 10, max_bytes: 4096 }), Err(StoreError::Statement("unshadowed bootstrap rowid"))));
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn bounded_bootstrap_handles_shadowed_metadata_rowid() {
    let path = scratch("bounded-meta-shadowed");
    write(&path, &[cookie("a", "profile.test")]);
    execute(&path, "ALTER TABLE meta ADD COLUMN rowid BLOB");
    execute(&path, "UPDATE meta SET rowid = zeroblob(1048576) WHERE key = 'version'");
    let before = fs::read(&path).unwrap();
    assert!(matches!(CookieStore::open_bounded(&path, config(SessionCookies::Restore), BootstrapLimits { max_rows: 10, max_bytes: 4096 }), Err(StoreError::BootstrapLimit)));
    assert_eq!(fs::read(&path).unwrap(), before);
}
