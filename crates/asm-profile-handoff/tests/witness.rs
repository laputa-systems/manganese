use std::collections::BTreeSet;
use std::fs;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::Command;
use std::time::SystemTime;

use asm_profile_handoff::{
    ALPHA, BETA, CHANGED_ALPHA, CHANGED_HTTP, GAMMA, INDEXED, INTERRUPTED_DELETE, JOURNAL_MAGIC, BrowserOutcome, browser,
    change_cookies, cookie_db, cookie_line, cookie_lines, copy_profile, document_cookies, entries, hydrogen_cookie_profile,
    hydrogen_profile, indexeddb_db, load_cookies, manganese_cookie, open_cookies, raw_get, repo_root, storage_key,
    truncate_active_log, write, write_raw,
};
use profile_cookies::{CanonicalCookie, ChromeTime, CookieCrypto, LoadProblem, RowProblem, SessionCookies, SourceType, StoredRow};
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
