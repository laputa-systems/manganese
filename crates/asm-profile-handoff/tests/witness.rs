use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use asm_profile_handoff::{
    ALPHA, BETA, CHANGED_ALPHA, CHANGED_HTTP, GAMMA, INDEXED, INTERRUPTED_DELETE, JOURNAL_MAGIC, BrowserOutcome, browser,
    change_cookies, cookie_db, cookie_line, cookie_lines, copy_profile, document_cookies, entries, hydrogen_cookie_profile,
    hydrogen_profile, indexeddb_db, load_cookies, manganese_cookie, open_cookies, raw_get, repo_root, scratch, storage_key,
    truncate_active_log, write, write_raw,
};
use profile_cookies::{CanonicalCookie, ChromeTime, CookieCrypto, LoadProblem, RowProblem, SessionCookies, SourceType, StoredRow};
use asm_profile_handoff::{
    BytewiseImpostor, INTERRUPTED_IDB_DELETE, active_log_bytes, apply_idb_change, change_idb, describe_value, entry_line, hydrogen_idb_profile,
    idb_changes, idb_dump, idb_records, largest_file_bytes, little_endian_string_key, raw_idb_put, rebuild_idb_tables, record_line,
    big_endian_two_byte_value,
};
use leveldb::{ChromiumOptions, Comparator};
use profile_indexeddb::{DataFormatVersion, IdbComparator, Key, Value, coding};
use profile_preferences::{Adblock, Error as PreferencesError, Preferences, ValueKind, preferences_path};
use serde_json_lenient::Value as JsonValue;
const INCOMPATIBLE: &str = "manganese-incompatible";

fn changed(profile: &std::path::Path) {
    write(profile, &[("alpha", Some(CHANGED_ALPHA)), ("beta", None), ("gamma", Some(GAMMA))]);
}

fn assert_indexeddb_present(profile: &std::path::Path) {
    assert!(indexeddb_db(profile).join("CURRENT").is_file(), "the IndexedDB database is still in the profile");
}

fn assert_browser_saw(outcome: &BrowserOutcome, expected: &[&str]) {
    assert!(outcome.ok, "the frozen browser reopened the profile: {}", outcome.detail());
    for text in expected {
        assert!(outcome.stdout.contains(text), "missing {text:?} in {}", outcome.stdout.trim());
    }
}

#[test]
fn step1_frozen_browser_writes_a_profile_the_rust_reader_opens() {
    let root = repo_root();
    let profile = hydrogen_profile(&root);
    let values = entries(&profile);
    assert_eq!(values.get("alpha").map(String::as_str), Some(ALPHA));
    assert_eq!(values.get("beta").map(String::as_str), Some(BETA));
    assert!(!values.contains_key("removed"), "the browser's delete reached the database");
    assert_eq!(raw_get(&profile, b"VERSION"), Some(b"1".to_vec()));
    assert_indexeddb_present(&profile);
    println!("step 1: Rust read {} Local Storage entries from the Hydrogen profile", values.len());
}

#[test]
fn step2_rust_changes_state_flushes_and_reopens_it() {
    let profile = hydrogen_profile(&repo_root());
    changed(&profile);
    let first = entries(&profile);
    assert_eq!(first.get("alpha").map(String::as_str), Some(CHANGED_ALPHA));
    assert_eq!(first.get("gamma").map(String::as_str), Some(GAMMA));
    assert!(!first.contains_key("beta"), "the selected state was deleted");
    let reopened = entries(&profile);
    assert_eq!(first, reopened, "the flush survives a close and reopen in the Rust reader");
    assert_indexeddb_present(&profile);
    println!("step 2: Rust wrote, flushed and reopened {} entries", reopened.len());
}

#[test]
fn step3_frozen_browser_reopens_the_manganese_written_profile() {
    let root = repo_root();
    let profile = hydrogen_profile(&root);
    changed(&profile);
    let outcome = browser(&root, "read", &profile, Some(("alpha", CHANGED_ALPHA)));
    assert_browser_saw(&outcome, &[INDEXED, "\"beta\": null", "\"local\": 2", GAMMA]);
    println!("step 3: the frozen browser observed {}", outcome.stdout.trim());
}

#[test]
fn step4_interrupted_write_recovers_for_both_readers() {
    let root = repo_root();
    let profile = hydrogen_profile(&root);
    write(&profile, &[("alpha", Some("manganese-interrupted"))]);
    let log = truncate_active_log(&profile);
    let recovered = entries(&profile);
    assert_eq!(recovered.get("alpha").map(String::as_str), Some(ALPHA), "the interrupted write did not replace committed state");
    assert_eq!(raw_get(&profile, b"VERSION"), Some(b"1".to_vec()));
    assert_indexeddb_present(&profile);
    let outcome = browser(&root, "read", &profile, Some(("alpha", ALPHA)));
    assert_browser_saw(&outcome, &[INDEXED]);
    println!("step 4: recovery after truncating {} kept both readers on the committed profile", log.display());
}

#[test]
fn negative_control_incompatible_value_breaks_the_browser_reopen() {
    let root = repo_root();
    let profile = hydrogen_profile(&root);
    write_raw(&profile, "alpha", INCOMPATIBLE.as_bytes());
    assert_eq!(raw_get(&profile, &storage_key("alpha")), Some(INCOMPATIBLE.as_bytes().to_vec()));
    let outcome = browser(&root, "read", &profile, Some(("alpha", INCOMPATIBLE)));
    assert!(!outcome.ok, "an incompatible value must not be observed by the frozen browser: {}", outcome.detail());
    println!("negative control: the browser rejected the incompatible value ({})", outcome.detail());
}

const SIGXFSZ: i32 = 25;

fn sorted(mut cookies: Vec<CanonicalCookie>) -> Vec<CanonicalCookie> {
    cookies.sort_by_key(CanonicalCookie::strictly_unique_key);
    cookies
}

fn assert_browser_cookies(outcome: &BrowserOutcome, expected: &BTreeSet<String>) {
    assert!(outcome.ok, "the frozen browser reopened the profile: {}", outcome.detail());
    let observed = outcome.cookie_lines();
    let missing: Vec<&String> = expected.difference(&observed).collect();
    let unexpected: Vec<&String> = observed.difference(expected).collect();
    assert!(missing.is_empty() && unexpected.is_empty(), "the browser's cookies differ: missing {missing:#?} unexpected {unexpected:#?}");
}

fn insert_rows(profile: &Path, rows: &[StoredRow]) {
    let mut store = open_cookies(profile, SessionCookies::Discard);
    for row in rows {
        store.insert_row(row).expect("the row is inserted");
    }
    store.close().expect("the store closes");
}

fn sibling(profile: &Path, name: &str) -> std::path::PathBuf {
    let copy = profile.with_file_name(format!("{}-{name}", profile.file_name().and_then(|name| name.to_str()).expect("a profile name")));
    copy_profile(profile, &copy);
    copy
}

#[test]
fn cookie_step1_frozen_browser_writes_cookies_the_rust_store_loads() {
    let (profile, written) = hydrogen_cookie_profile(&repo_root());
    let session = written.iter().find(|line| line.contains(" expires=session ")).expect("the browser held a session cookie").clone();
    let mut store = open_cookies(&profile, SessionCookies::Restore);
    let rows = store.stored_rows().expect("the raw rows");
    store.close().expect("the store closes");
    assert_eq!(rows.len(), written.len(), "every cookie the browser held reached the database, the session cookie included");
    for row in &rows {
        assert!(row.value.is_empty() && row.encrypted_value.starts_with(b"v10"), "Hydrogen encrypts every value with os_crypt's posix provider: {row:?}");
    }
    let loaded = load_cookies(&profile);
    assert!(loaded.problems.is_empty(), "the Hydrogen cookies load cleanly: {:?}", loaded.problems);
    let mut expected = written.clone();
    expected.remove(&session);
    assert_eq!(cookie_lines(&loaded.cookies), expected, "the Rust store decodes what the browser reports through CDP, less the session cookie");
    let script = loaded.cookies.iter().find(|cookie| cookie.name == "hydrogen_script").expect("the script cookie");
    assert_eq!(script.source_type, SourceType::Script, "document.cookie writes record their source type");
    let mut store = open_cookies(&profile, SessionCookies::Restore);
    let remaining = store.stored_rows().expect("the raw rows").len();
    store.close().expect("the store closes");
    assert_eq!(remaining, rows.len() - 1, "opening without session restore deleted the session row, as Hydrogen does");
    println!("cookie step 1: Rust decoded {} Hydrogen cookies and dropped the session cookie", loaded.cookies.len());
}

#[test]
fn cookie_step2_rust_changes_cookies_flushes_and_reopens_them() {
    let (profile, _) = hydrogen_cookie_profile(&repo_root());
    let expected = change_cookies(&profile);
    let reopened = load_cookies(&profile);
    assert!(reopened.problems.is_empty(), "the changed store reloads cleanly: {:?}", reopened.problems);
    assert_eq!(sorted(reopened.cookies), sorted(expected.clone()), "every column, times included, survives the flush, close and reopen");
    assert!(expected.iter().any(|cookie| cookie.value == CHANGED_HTTP && cookie.http_only));
    assert!(!expected.iter().any(|cookie| cookie.name == "hydrogen_lax"));
    let mut store = open_cookies(&profile, SessionCookies::Discard);
    let rows = store.stored_rows().expect("the raw rows");
    store.close().expect("the store closes");
    assert!(rows.iter().all(|row| row.value.is_empty() && row.encrypted_value.starts_with(b"v10")), "Rust writes values the way Hydrogen does");
    println!("cookie step 2: Rust committed its changes and reopened {} cookies", expected.len());
}

#[test]
fn cookie_step3_frozen_browser_reopens_the_rust_written_cookies() {
    let root = repo_root();
    let (profile, _) = hydrogen_cookie_profile(&root);
    let expected = change_cookies(&profile);
    let outcome = browser(&root, "cookie-read", &profile, None);
    assert_browser_cookies(&outcome, &cookie_lines(&expected));
    assert_eq!(outcome.document_cookies(), document_cookies(&expected), "document.cookie shows the script-visible cookies");
    let observed = outcome.cookie_lines();
    assert!(observed.iter().any(|line| line.starts_with("name=hydrogen_http ") && line.contains(CHANGED_HTTP) && line.contains(" httponly=1 ")));
    assert!(observed.iter().any(|line| line.starts_with("name=manganese_partitioned ") && line.ends_with(" port=8443 partition=https://top.test,0")));
    let after = load_cookies(&profile);
    assert!(after.problems.is_empty(), "{:?}", after.problems);
    assert_eq!(cookie_lines(&after.cookies), cookie_lines(&expected), "Rust reopens the profile the browser closed and finds the same cookies");
    println!("cookie step 3: the frozen browser observed {} Rust-written cookies", observed.len());
}

#[test]
fn cookie_step4_interrupted_commit_recovers_for_both_readers() {
    let root = repo_root();
    let (profile, _) = hydrogen_cookie_profile(&root);
    let committed = change_cookies(&profile);
    let db = cookie_db(&profile);
    let before = fs::read(&db).expect("the committed database");
    let blocks = (before.len() as u64 + 16_384) / 512;
    let status = Command::new("sh")
        .arg("-c")
        .arg("ulimit -f \"$1\" && exec \"$2\" \"$3\"")
        .arg("sh")
        .arg(blocks.to_string())
        .arg(env!("CARGO_BIN_EXE_interrupted-commit"))
        .arg(&profile)
        .status()
        .expect("the interrupted writer starts");
    assert_eq!(status.signal(), Some(SIGXFSZ), "the file size limit stopped the commit mid-write: {status:?}");
    let journal = fs::read(db.with_file_name("Cookies-journal")).expect("the rollback journal");
    assert!(journal.len() > 512 && journal.starts_with(&JOURNAL_MAGIC), "the interrupted commit left a hot journal of {} bytes", journal.len());
    assert_ne!(fs::read(&db).expect("the crashed database"), before, "the interrupted commit had already changed the database file");
    let rust_copy = sibling(&profile, "rust");
    let recovered = load_cookies(&rust_copy);
    assert!(recovered.problems.is_empty(), "{:?}", recovered.problems);
    assert_eq!(cookie_lines(&recovered.cookies), cookie_lines(&committed), "Rust rolls the hot journal back to the committed cookies");
    assert!(recovered.cookies.iter().any(|cookie| cookie.name == INTERRUPTED_DELETE), "the interrupted delete did not take effect");
    let outcome = browser(&root, "cookie-read", &profile, None);
    assert_browser_cookies(&outcome, &cookie_lines(&committed));
    println!("cookie step 4: both readers rolled back a {}-byte hot journal to {} committed cookies", journal.len(), committed.len());
}

fn control_cookie(name: &str) -> CanonicalCookie {
    manganese_cookie(name, ChromeTime::from_system_time(SystemTime::now()))
}

#[test]
fn cookie_negative_control_unhashed_value_breaks_the_browser_reopen() {
    let root = repo_root();
    let (profile, _) = hydrogen_cookie_profile(&root);
    let crypto = CookieCrypto::posix();
    let cookie = control_cookie("manganese_unhashed");
    let mut row = StoredRow::from_cookie(&cookie, Some(&crypto));
    row.encrypted_value = crypto.encrypt(cookie.value.as_bytes());
    let compatible = sibling(&profile, "compatible");
    insert_rows(&profile, &[row]);
    let rust = load_cookies(&sibling(&profile, "rust"));
    assert_eq!(rust.problems, vec![LoadProblem::Row(RowProblem::HashFailed)], "the Rust reader rejects the value");
    assert!(rust.cookies.iter().all(|cookie| cookie.domain == "other.test"), "the Rust reader drops the profile.test group");
    let outcome = browser(&root, "cookie-read", &profile, None);
    assert!(outcome.ok, "{}", outcome.detail());
    let observed = outcome.cookie_lines();
    assert!(!observed.contains(&cookie_line(&cookie)), "an unhashed value must not be observed by the frozen browser: {observed:#?}");
    assert_eq!(observed, cookie_lines(&rust.cookies), "the browser dropped the same group the Rust reader dropped");
    insert_rows(&compatible, &[StoredRow::from_cookie(&cookie, Some(&crypto))]);
    let accepted = browser(&root, "cookie-read", &compatible, None);
    assert!(accepted.ok && accepted.cookie_lines().contains(&cookie_line(&cookie)), "the compatible encoding of the same cookie is observed: {}", accepted.detail());
    println!("negative control: the browser rejected the unhashed value and kept {} cookies", observed.len());
}

#[test]
fn cookie_negative_control_unix_epoch_expiry_breaks_the_browser_reopen() {
    let root = repo_root();
    let (profile, _) = hydrogen_cookie_profile(&root);
    let crypto = CookieCrypto::posix();
    let cookie = control_cookie("manganese_unix_epoch");
    let mut row = StoredRow::from_cookie(&cookie, Some(&crypto));
    for time in [&mut row.creation_utc, &mut row.expires_utc, &mut row.last_access_utc, &mut row.last_update_utc] {
        *time = ChromeTime::from_windows_epoch_micros(*time).unix_micros();
    }
    let compatible = sibling(&profile, "compatible");
    insert_rows(&profile, &[row]);
    let outcome = browser(&root, "cookie-read", &profile, None);
    assert!(outcome.ok, "{}", outcome.detail());
    let observed = outcome.cookie_lines();
    assert!(!observed.iter().any(|line| line.starts_with("name=manganese_unix_epoch ")), "a Unix-epoch expiry must not be observed as a live cookie: {observed:#?}");
    insert_rows(&compatible, &[StoredRow::from_cookie(&cookie, Some(&crypto))]);
    let accepted = browser(&root, "cookie-read", &compatible, None);
    assert!(accepted.ok && accepted.cookie_lines().contains(&cookie_line(&cookie)), "the Windows-epoch encoding of the same cookie is observed: {}", accepted.detail());
    println!("negative control: the browser expired the Unix-epoch cookie");
}

fn assert_same_lines(observed: &[String], expected: &[String], what: &str) {
    if observed != expected {
        let missing: Vec<&String> = expected.iter().filter(|line| !observed.contains(line)).collect();
        let unexpected: Vec<&String> = observed.iter().filter(|line| !expected.contains(line)).collect();
        panic!("{what}: missing {missing:#?} unexpected {unexpected:#?} observed {observed:#?}");
    }
}

fn record_lines(records: &std::collections::BTreeMap<String, Vec<profile_indexeddb::Record>>) -> Vec<String> {
    records.iter().flat_map(|(store, rows)| rows.iter().map(move |row| record_line(store, &row.key, &row.value))).collect()
}

#[test]
fn idb_step1_frozen_browser_writes_records_the_rust_store_reads() {
    let (profile, written) = hydrogen_idb_profile(&repo_root());
    let bytewise = sibling(&profile, "bytewise");
    let refused = leveldb::open_db(&indexeddb_db(&bytewise), &ChromiumOptions::default());
    assert!(refused.is_err(), "the browser's backing store is not ordered by LevelDB's bytewise comparator");
    let mut raw = leveldb::open_db(&indexeddb_db(&profile), &profile_indexeddb::leveldb_options()).expect("the idb_cmp1 comparator opens it");
    let schema = raw.get(&coding::schema_version_key()).expect("a read").expect("a schema version").to_vec();
    let data = raw.get(&coding::data_version_key()).expect("a read").expect("a data version").to_vec();
    raw.close().expect("the database closes");
    assert_eq!(schema, vec![5], "the browser writes backing store schema 5");
    let data = coding::decode_int(&mut data.as_slice()).and_then(DataFormatVersion::decode);
    assert_eq!(data, Some(DataFormatVersion::CURRENT), "the browser's values use V8 format 16 inside Blink format 21");
    let dump = idb_dump(&profile);
    assert_same_lines(&dump, &written, "Rust reads the browser's databases, stores, indexes, records and index entries in the browser's order");
    println!("idb step 1: Rust read {} lines that equal the frozen browser's own IndexedDB view", dump.len());
}

#[test]
fn idb_step2_rust_changes_records_flushes_and_reopens_them() {
    let (profile, _) = hydrogen_idb_profile(&repo_root());
    let mut expected = idb_records(&profile);
    for change in idb_changes() {
        apply_idb_change(&mut expected, &change);
    }
    let committed = change_idb(&profile);
    let tables = fs::read_dir(indexeddb_db(&profile)).expect("the database directory").flatten().filter(|entry| entry.path().extension().is_some_and(|extension| extension == "ldb")).count();
    assert!(tables > 0, "the compaction wrote the records into Rust-built tables");
    let reopened = idb_dump(&profile);
    assert_same_lines(&reopened, &committed, "the committed, compacted, closed and reopened store reads what the transaction committed");
    assert_eq!(record_lines(&idb_records(&profile)), record_lines(&expected), "every put, add and delete landed, with keys in IndexedDB order");
    for line in [
        entry_line("notes", "by_title", &Key::String("alpha".into()), &Key::String("n3".into())),
        entry_line("notes", "by_title", &Key::String("delta λ".into()), &Key::String("n4".into())),
        entry_line("notes", "by_title", &Key::String("gamma".into()), &Key::String("n1".into())),
        entry_line("notes", "by_slug", &Key::String("first".into()), &Key::String("n1".into())),
        entry_line("notes", "by_tag", &Key::String("blue".into()), &Key::String("n4".into())),
        entry_line("notes", "by_tag", &Key::String("green".into()), &Key::String("n1".into())),
        entry_line("notes", "by_tag", &Key::String("violet".into()), &Key::String("n4".into())),
    ] {
        assert!(reopened.contains(&line), "the index holds {line}");
    }
    for stale in [
        entry_line("notes", "by_title", &Key::String("alpha".into()), &Key::String("n1".into())),
        entry_line("notes", "by_title", &Key::String("beta".into()), &Key::String("n2".into())),
        entry_line("notes", "by_tag", &Key::String("blue".into()), &Key::String("n1".into())),
        entry_line("notes", "by_tag", &Key::String("red".into()), &Key::String("n1".into())),
    ] {
        assert!(!reopened.contains(&stale), "the stale index row {stale} is not live");
    }
    assert_eq!(reopened.iter().filter(|line| line.starts_with("entry \"notes\" \"by_tag\" s\"blue\" s\"n4\"")).count(), 1, "a multi-entry index stores a repeated tag once");
    println!("idb step 2: Rust committed {} changes, compacted {tables} tables and reopened {} lines", idb_changes().len(), reopened.len());
}

#[test]
fn idb_step3_frozen_browser_reopens_the_rust_written_records() {
    let root = repo_root();
    let (profile, _) = hydrogen_idb_profile(&root);
    let committed = change_idb(&profile);
    let outcome = browser(&root, "idb-append", &profile, None);
    assert!(outcome.ok, "the frozen browser reopened the profile: {}", outcome.detail());
    assert_same_lines(&outcome.idb_lines(), &committed, "the frozen browser's cursors and indexes read exactly what Rust committed");
    assert_eq!(outcome.generated_key().as_deref(), Some("n4026000000000000"), "the browser's key generator continues after Rust's explicit key 10");
    let appended = record_line("counter", &Key::Number(11.0), &Value::String("hydrogen appended".into()));
    let mut expected = committed.clone();
    let last_counter = expected.iter().rposition(|line| line.starts_with("record \"counter\" ")).expect("counter records");
    expected.insert(last_counter + 1, appended);
    assert_same_lines(&idb_dump(&profile), &expected, "Rust reopens what the browser closed, the browser's own addition included");
    println!("idb step 3: the frozen browser observed {} Rust-written lines and generated key 11", committed.len());
}

#[test]
fn idb_step4_interrupted_commit_recovers_for_both_readers() {
    let root = repo_root();
    let (profile, _) = hydrogen_idb_profile(&root);
    let committed = change_idb(&profile);
    let directory = indexeddb_db(&profile);
    let before = active_log_bytes(&profile);
    let blocks = (largest_file_bytes(&directory) + 65_536) / 512 + 1;
    let status = Command::new("sh")
        .arg("-c")
        .arg("ulimit -f \"$1\" && exec \"$2\" \"$3\"")
        .arg("sh")
        .arg(blocks.to_string())
        .arg(env!("CARGO_BIN_EXE_interrupted-idb-commit"))
        .arg(&profile)
        .status()
        .expect("the interrupted writer starts");
    assert_eq!(status.signal(), Some(SIGXFSZ), "the file size limit stopped the commit mid-write: {status:?}");
    let after = active_log_bytes(&profile);
    assert!(after > before + 4096, "the interrupted batch had partly reached the log: {before} then {after} bytes");
    let rust_copy = sibling(&profile, "rust");
    let recovered = idb_dump(&rust_copy);
    assert_same_lines(&recovered, &committed, "Rust recovers exactly the committed state");
    let kept = format!("record \"notes\" s\"{INTERRUPTED_IDB_DELETE}\" ");
    assert!(recovered.iter().any(|line| line.starts_with(&kept)), "the interrupted delete did not take effect");
    let outcome = browser(&root, "idb-read", &profile, None);
    assert!(outcome.ok, "the frozen browser reopened the crash image: {}", outcome.detail());
    assert_same_lines(&outcome.idb_lines(), &committed, "the frozen browser recovers exactly the committed state");
    println!("idb step 4: both readers dropped a torn batch of {} log bytes and kept {} committed lines", after - before, committed.len());
}

#[test]
fn idb_negative_control_bytewise_comparator_breaks_the_browser_reopen() {
    let root = repo_root();
    let (profile, _) = hydrogen_idb_profile(&root);
    let committed = change_idb(&profile);
    let compatible = sibling(&profile, "compatible");
    rebuild_idb_tables(&profile, Comparator::Custom(|| Box::new(BytewiseImpostor)));
    let outcome = browser(&root, "idb-read", &profile, None);
    assert!(outcome.ok, "the frozen browser opened the bytewise rebuild and answered: {}", outcome.detail());
    let observed = outcome.idb_lines();
    assert_ne!(observed, committed, "tables ordered bytewise under the idb_cmp1 name must not read back as the committed state");
    rebuild_idb_tables(&compatible, Comparator::Custom(|| Box::new(IdbComparator)));
    let accepted = browser(&root, "idb-read", &compatible, None);
    assert!(accepted.ok, "the frozen browser reopened the idb_cmp1 rebuild: {}", accepted.detail());
    assert_same_lines(&accepted.idb_lines(), &committed, "the same rebuild ordered by idb_cmp1 is observed exactly");
    let kept = observed.iter().filter(|line| committed.contains(line)).count();
    let first_missing = committed.iter().find(|line| !observed.contains(line));
    println!("negative control: the browser misread bytewise tables ({kept} of {} lines kept, first missing {first_missing:?})", committed.len());
}

const ENCODING_KEY: &str = "manganese-encoding";

#[test]
fn idb_negative_control_little_endian_string_key_breaks_the_browser_reopen() {
    let root = repo_root();
    let (profile, _) = hydrogen_idb_profile(&root);
    let value = Value::String("encoding control".into());
    let bits = value.encode().expect("the control value encodes");
    let intended = record_line("mixed", &Key::String(ENCODING_KEY.into()), &value);
    let compatible = sibling(&profile, "compatible");
    raw_idb_put(&profile, "mixed", &little_endian_string_key(ENCODING_KEY), &bits);
    let rust_view = idb_dump(&sibling(&profile, "rust"));
    assert!(!rust_view.contains(&intended), "the Rust reader reads the little-endian bytes as another key");
    let outcome = browser(&root, "idb-read", &profile, None);
    assert!(outcome.ok, "{}", outcome.detail());
    assert!(!outcome.idb_lines().contains(&intended), "a little-endian string key must not be observed as the intended key: {}", outcome.detail());
    assert_same_lines(&outcome.idb_lines(), &rust_view, "the browser reads the stored key as the Rust reader does");
    raw_idb_put(&compatible, "mixed", &Key::String(ENCODING_KEY.into()).encode(), &bits);
    let accepted = browser(&root, "idb-read", &compatible, None);
    assert!(accepted.ok && accepted.idb_lines().contains(&intended), "the big-endian encoding of the same key is observed: {}", accepted.detail());
    assert_same_lines(&accepted.idb_lines(), &idb_dump(&compatible), "the browser and the Rust reader agree on the compatible record");
    println!("negative control: the browser filed the little-endian record under another key");
}

const VALUE_KEY: &str = "manganese-value";
const VALUE_TEXT: &str = "λ value control";

#[test]
fn idb_negative_control_big_endian_string_value_breaks_the_browser_reopen() {
    let root = repo_root();
    let (profile, _) = hydrogen_idb_profile(&root);
    let key = Key::String(VALUE_KEY.into());
    let value = Value::String(VALUE_TEXT.into());
    let intended = record_line("mixed", &key, &value);
    let compatible = sibling(&profile, "compatible");
    raw_idb_put(&profile, "mixed", &key.encode(), &big_endian_two_byte_value(VALUE_TEXT));
    let rust_view = idb_dump(&sibling(&profile, "rust"));
    assert!(!rust_view.contains(&intended), "the Rust reader reads the big-endian code units as another string");
    let outcome = browser(&root, "idb-read", &profile, None);
    assert!(outcome.ok, "{}", outcome.detail());
    assert!(!outcome.idb_lines().contains(&intended), "a big-endian two-byte string must not be observed as the intended value: {}", outcome.detail());
    assert_same_lines(&outcome.idb_lines(), &rust_view, "the browser reads the stored value as the Rust reader does");
    raw_idb_put(&compatible, "mixed", &key.encode(), &value.encode().expect("the control value encodes"));
    let accepted = browser(&root, "idb-read", &compatible, None);
    assert!(accepted.ok && accepted.idb_lines().contains(&intended), "the little-endian encoding of the same value is observed: {}", accepted.detail());
    assert_same_lines(&accepted.idb_lines(), &idb_dump(&compatible), "the browser and the Rust reader agree on the compatible record");
    let observed = outcome.idb_lines().into_iter().find(|line| line.starts_with(&format!("record \"mixed\" s\"{VALUE_KEY}\" ")));
    println!("negative control: the browser read {} as {observed:?}", describe_value(&value));
}

fn preference_temporaries(profile: &Path) -> Vec<PathBuf> {
    let directory = preferences_path(profile).parent().map(Path::to_path_buf).expect("a Default directory");
    fs::read_dir(directory)
        .expect("the Default directory is readable")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with(".Preferences.tmp.")))
        .collect()
}

#[test]
fn preference_step1_frozen_browser_writes_preferences_the_rust_reader_opens() {
    let profile = hydrogen_profile(&repo_root());
    let path = preferences_path(&profile);
    assert!(path.is_file(), "the browser wrote {}", path.display());
    let raw: JsonValue = serde_json_lenient::from_slice(&fs::read(&path).expect("the Hydrogen Preferences")).expect("the Hydrogen Preferences is JSON");
    let expected = raw.as_object().expect("the Hydrogen Preferences is an object");
    let preferences = Preferences::load(&profile).expect("the Rust reader opens the Hydrogen Preferences");
    assert!(!expected.is_empty(), "the fixture file has keys");
    assert_eq!(preferences.document(), expected, "the Rust reader reads every key and value the file holds");
    assert_eq!(preferences.adblock(), Adblock::Missing, "Hydrogen's fixture does not write an adblock key");
    println!("preference step 1: Rust read all {} Hydrogen Preferences keys; adblock is {:?}", expected.len(), preferences.adblock());
}

#[test]
fn preference_step2_rust_toggles_saves_and_reopens_the_document() {
    let profile = hydrogen_profile(&repo_root());
    let path = preferences_path(&profile);
    let before = Preferences::load(&profile).expect("the Hydrogen Preferences");
    let original = before.document().clone();
    let mode = fs::metadata(&path).expect("the Hydrogen Preferences metadata").permissions().mode() & 0o777;
    let mut preferences = Preferences::load(&profile).expect("the Hydrogen Preferences");
    preferences.set_adblock(true).expect("the flag is set");
    preferences.save().expect("the document is saved atomically");
    assert!(preference_temporaries(&profile).is_empty(), "the saved file leaves no temporary sibling");
    let reopened = Preferences::load(&profile).expect("the saved file parses");
    assert_eq!(reopened.adblock(), Adblock::Enabled(true), "the saved flag reads back");
    assert_eq!(reopened.document().len(), original.len() + 1, "the save added only the adblock object");
    for (key, value) in &original {
        assert_eq!(reopened.document().get(key), Some(value), "the save kept {key}");
    }
    assert_eq!(fs::metadata(&path).expect("the saved file metadata").permissions().mode() & 0o777, mode, "the save kept the file's permissions");
    let raw: JsonValue = serde_json_lenient::from_slice(&fs::read(&path).expect("the saved file")).expect("the saved file is JSON");
    assert_eq!(raw.get("adblock").and_then(|adblock| adblock.get("enabled")), Some(&JsonValue::Bool(true)), "the file holds the toggled flag");
    let mut preferences = reopened;
    preferences.set_adblock(false).expect("the flag is set again");
    preferences.save().expect("the document is saved again");
    assert!(preference_temporaries(&profile).is_empty(), "the second save leaves no temporary sibling");
    let reopened = Preferences::load(&profile).expect("the second save parses");
    assert_eq!(reopened.adblock(), Adblock::Enabled(false), "the second save reads back");
    println!("preference step 2: Rust kept {} other keys at mode {mode:o} and reopened the toggled flag twice", original.len());
}

fn preference_key_changes_allowed(added: &[&String], removed: &[&String], helium: Option<&JsonValue>) -> bool {
    if !removed.is_empty() || added.iter().any(|key| key.as_str() != "helium") { return false; }
    if added.is_empty() { return true; }
    let expected: JsonValue = serde_json_lenient::from_str(r#"{"adblock":{"regional_defaults_initialized":true,"source_overrides":{}}}"#).expect("the regional defaults fixture parses");
    helium == Some(&expected)
}

#[test]
fn preference_key_changes_reject_unknown_additions_and_removals() {
    let helium = "helium".to_owned();
    let unexpected = "unexpected".to_owned();
    let existing = "profile".to_owned();
    let initialized: JsonValue = serde_json_lenient::from_str(r#"{"adblock":{"regional_defaults_initialized":true,"source_overrides":{}}}"#).unwrap();
    assert!(preference_key_changes_allowed(&[], &[], None));
    assert!(preference_key_changes_allowed(&[&helium], &[], Some(&initialized)));
    assert!(!preference_key_changes_allowed(&[&helium], &[], None));
    assert!(!preference_key_changes_allowed(&[&unexpected], &[], None));
    assert!(!preference_key_changes_allowed(&[&helium, &unexpected], &[], Some(&initialized)));
    assert!(!preference_key_changes_allowed(&[], &[&existing], None));
}

#[test]
fn preference_key_changes_replay_browser_initialization() {
    let before: JsonValue = serde_json_lenient::from_str(r#"{"profile":{}}"#).unwrap();
    let after: JsonValue = serde_json_lenient::from_str(r#"{"profile":{},"adblock":{"enabled":true},"helium":{"adblock":{"regional_defaults_initialized":true,"source_overrides":{}}}}"#).unwrap();
    let control: JsonValue = serde_json_lenient::from_str(r#"{"profile":{},"helium":{"adblock":{"regional_defaults_initialized":true,"source_overrides":{}}}}"#).unwrap();
    let keys: BTreeSet<String> = before.as_object().unwrap().keys().filter(|key| key.as_str() != "adblock").cloned().collect();
    let result_keys: BTreeSet<String> = after.as_object().unwrap().keys().filter(|key| key.as_str() != "adblock").cloned().collect();
    let added: Vec<&String> = result_keys.difference(&keys).collect();
    let removed: Vec<&String> = keys.difference(&result_keys).collect();
    assert!(!added.is_empty() || !removed.is_empty(), "the previous exact-key assertion rejects this browser output");
    assert!(preference_key_changes_allowed(&added, &removed, after.get("helium")));
    assert_eq!(after.get("helium"), control.get("helium"), "the unchanged profile has the same browser initialization");
    assert_eq!(after.pointer("/adblock/enabled"), Some(&JsonValue::Bool(true)));
    assert!(control.get("adblock").is_none());
}

#[test]
fn preference_step3_frozen_browser_reopens_the_rust_written_preferences() {
    let root = repo_root();
    let profile = hydrogen_profile(&root);
    let before = Preferences::load(&profile).expect("the Hydrogen Preferences");
    let keys: BTreeSet<String> = before.document().keys().filter(|key| key.as_str() != "adblock").cloned().collect();
    let mut preferences = Preferences::load(&profile).expect("the Hydrogen Preferences");
    preferences.set_adblock(true).expect("the flag is set");
    preferences.save().expect("the document is saved");
    let outcome = browser(&root, "preferences", &profile, None);
    assert!(outcome.ok, "the frozen browser reopened the Rust-written profile: {}", outcome.detail());
    let after = Preferences::load(&profile).expect("the browser's rewritten Preferences parses");
    assert_eq!(after.adblock(), Adblock::Enabled(true), "Hydrogen kept the toggled key and its value");
    let after_keys: BTreeSet<String> = after.document().keys().filter(|key| key.as_str() != "adblock").cloned().collect();
    let added: Vec<&String> = after_keys.difference(&keys).collect();
    let removed: Vec<&String> = keys.difference(&after_keys).collect();
    let changed: Vec<&String> = keys.intersection(&after_keys).filter(|key| before.document().get(*key) != after.document().get(*key)).collect();
    assert!(preference_key_changes_allowed(&added, &removed, after.document().get("helium")), "Hydrogen kept every original key and added only its initialized regional defaults: added {added:?} removed {removed:?}");
    println!(
        "preference step 3: Hydrogen reopened the profile and kept adblock={:?}; added {added:?}, removed {removed:?}, rewrote {} of {} other keys as {changed:?}",
        after.adblock(),
        changed.len(),
        keys.len()
    );
}

#[test]
fn preference_step4_interrupted_write_preserves_the_original_for_both_readers() {
    let root = repo_root();
    let profile = hydrogen_profile(&root);
    let path = preferences_path(&profile);
    let original = fs::read(&path).expect("the Hydrogen Preferences");
    let status = Command::new(env!("CARGO_BIN_EXE_interrupted-preferences")).arg(&profile).status().expect("the interrupted writer starts");
    assert_eq!(status.code(), Some(23), "the writer stopped between the temporary write and the rename: {status:?}");
    let staged = preference_temporaries(&profile);
    assert_eq!(staged.len(), 1, "the crash left exactly one staged file: {staged:?}");
    assert_eq!(fs::read(&path).expect("the original Preferences"), original, "the crash did not touch the target");
    let preferences = Preferences::load(&profile).expect("the original Preferences still parses");
    assert_eq!(preferences.adblock(), Adblock::Missing, "the staged toggle never reached the document");
    let outcome = browser(&root, "preferences", &profile, None);
    assert!(outcome.ok, "the frozen browser opened the profile with the staged file present: {}", outcome.detail());
    println!("preference step 4: the stopped writer left {} and both readers kept the original document", staged[0].display());
}

#[test]
fn preference_negative_control_malformed_and_truncated_files_lose_the_document() {
    let root = repo_root();
    let profile = hydrogen_profile(&root);
    let path = preferences_path(&profile);
    fs::write(&path, b"{\"adblock\": {\"enabled\": ").expect("the malformed file is written");
    match Preferences::load(&profile) {
        Err(PreferencesError::Json { .. }) => {}
        other => panic!("a malformed Preferences file is a typed JSON error, got {other:?}"),
    }
    let outcome = browser(&root, "preferences", &profile, None);
    let after = Preferences::load(&profile);
    let observed = match &after {
        Ok(preferences) => format!("a clean document with {} keys and adblock {:?}", preferences.document().len(), preferences.adblock()),
        Err(error) => format!("a file the Rust reader still rejects: {error}"),
    };
    println!("negative control: the Rust reader rejected the malformed file; the frozen browser opened it ok={} and left {observed}", outcome.ok);
    assert!(outcome.ok, "the frozen browser opened the profile despite the malformed Preferences: {}", outcome.detail());
    let profile = hydrogen_profile(&root);
    let path = preferences_path(&profile);
    let original = fs::read(&path).expect("the Hydrogen Preferences");
    let mut truncated = OpenOptions::new().write(true).truncate(true).open(&path).expect("the target opens for an in-place write");
    truncated.write_all(&original[..original.len() / 2]).expect("the first half is written in place");
    drop(truncated);
    match Preferences::load(&profile) {
        Err(PreferencesError::Json { .. }) => {}
        other => panic!("a truncated file loses the document and is a typed JSON error, got {other:?}"),
    }
    println!("negative control: an in-place truncating write lost the {} byte document, which the atomic path kept in steps 2 and 4", original.len());
}

#[test]
fn preference_negative_control_wrong_types_are_not_coerced() {
    let profile = scratch("preferences-absent");
    let preferences = Preferences::load(&profile).expect("an absent Preferences file is an empty object");
    assert!(preferences.document().is_empty(), "an absent file has no keys");
    assert_eq!(preferences.adblock(), Adblock::Missing, "an absent file has no adblock flag");
    let path = preferences_path(&profile);
    fs::create_dir_all(path.parent().expect("a Default directory")).expect("the profile is prepared");
    fs::write(&path, br#"{"adblock":"on","other":{"kept":true}}"#).expect("the wrong-typed flag is written");
    let mut preferences = Preferences::load(&profile).expect("valid JSON with a wrong-typed flag still loads");
    assert_eq!(preferences.adblock(), Adblock::WrongType { field: "adblock", found: ValueKind::String });
    match preferences.set_adblock(true) {
        Err(PreferencesError::AdblockNotObject { found: ValueKind::String }) => {}
        other => panic!("a non-object adblock is reported instead of discarded, got {other:?}"),
    }
    assert_eq!(
        preferences.document().get("other").and_then(|other| other.get("kept")),
        Some(&JsonValue::Bool(true)),
        "the refused set changed nothing"
    );
    fs::write(&path, br#"{"adblock":{"enabled":"yes"}}"#).expect("the wrong-typed enabled value is written");
    let preferences = Preferences::load(&profile).expect("valid JSON with a wrong-typed enabled value still loads");
    assert_eq!(preferences.adblock(), Adblock::WrongType { field: "adblock.enabled", found: ValueKind::String });
    println!("negative control: absent is an empty object and wrong types are reported, not coerced");
}
