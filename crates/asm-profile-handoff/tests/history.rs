use std::os::unix::process::ExitStatusExt;
use std::process::Command;

use asm_profile_handoff::history::{HistoryStore, LinkVisit};
use asm_profile_handoff::{copy_profile, repo_root, scratch};
use serde_json_lenient::Value;
use sqlite::database::{Database, DatabaseOptions};

const ORIGIN: &str = "https://profile.test/";
const SOURCE: &str = "https://profile.test/articles/start";
const HYDROGEN: &str = "https://profile.test/hydrogen-visit";
const RUST: &str = "https://profile.test/rust-visit";

fn browser(mode: &str, profile: &std::path::Path) -> Value {
    let output = Command::new("timeout").arg("300").arg("python3").arg("-B")
        .arg(repo_root().join("oracle/harness/profile-handoff/history_session.py"))
        .arg(mode).arg(profile).output().expect("the frozen browser starts");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    serde_json_lenient::from_slice(&output.stdout).expect("the browser reports JSON")
}

#[test]
fn browser_and_rust_share_partitioned_visited_history() {
    let profile = scratch("history-handoff").join("profile");
    let created = browser("write", &profile);
    assert_eq!(created["session"], "hydrogen-session");
    let mut history = HistoryStore::open(&profile.join("Default/History")).expect("open Hydrogen history");
    let source = history.latest_visit(SOURCE).unwrap().expect("source visit");
    assert!(history.has_stored_visited_link(HYDROGEN, SOURCE, ORIGIN).unwrap());
    assert!(!history.has_stored_visited_link(RUST, SOURCE, ORIGIN).unwrap());
    assert!(history.record_link_visit(LinkVisit { url: RUST, top_level_url: SOURCE, frame_url: ORIGIN, from_visit: i64::MAX, visit_time: source.visit_time + 1 }).is_err());
    assert!(history.record_link_visit(LinkVisit { url: RUST, top_level_url: ORIGIN, frame_url: ORIGIN, from_visit: source.id, visit_time: source.visit_time + 1 }).is_err());
    assert!(history.record_link_visit(LinkVisit { url: RUST, top_level_url: SOURCE, frame_url: SOURCE, from_visit: source.id, visit_time: source.visit_time + 1 }).is_err());
    assert!(history.latest_visit(RUST).unwrap().is_none());
    history.record_link_visit(LinkVisit { url: RUST, top_level_url: SOURCE, frame_url: ORIGIN, from_visit: source.id, visit_time: source.visit_time + 1 }).expect("write visit");
    drop(history);
    let mut reopened = HistoryStore::open(&profile.join("Default/History")).unwrap();
    assert!(reopened.has_stored_visited_link(RUST, SOURCE, ORIGIN).unwrap());
    assert_eq!(reopened.latest_visit(RUST).unwrap().unwrap().from_visit, source.id);
    assert!(!reopened.has_stored_visited_link(RUST, "https://other.test/", "https://other.test/").unwrap());
    assert!(reopened.has_stored_visited_link("not a URL", ORIGIN, ORIGIN).is_err());
    reopened.record_link_visit(LinkVisit { url: RUST, top_level_url: SOURCE, frame_url: ORIGIN, from_visit: source.id, visit_time: source.visit_time + 2 }).expect("a repeat visit updates its existing partition");
    assert_eq!(reopened.latest_visit(RUST).unwrap().unwrap().visit_time, source.visit_time + 2);
    drop(reopened);
    let corrupt = profile.with_file_name("duplicate-partition");
    copy_profile(&profile, &corrupt);
    let mut db = Database::new(DatabaseOptions {
        wal_mode: false, exclusive_locking: false, read_only: false, mmap_enabled: true,
        enable_triggers: false, enable_views: false, no_sync: false, page_size: 4096, cache_size: 0,
    });
    assert!(db.open(&corrupt.join("Default/History")));
    assert!(db.execute("INSERT INTO visited_links(link_url_id,top_level_url,frame_url,visit_count) SELECT link_url_id,top_level_url,frame_url,visit_count FROM visited_links WHERE link_url_id=(SELECT id FROM urls WHERE url='https://profile.test/rust-visit')"));
    let query = db.unique_statement(b"SELECT visit_count FROM urls WHERE url='https://profile.test/rust-visit'");
    assert!(db.step(query));
    let before_count = db.row(query)[0].int64();
    db.finalize(query);
    db.close();
    let mut damaged = HistoryStore::open(&corrupt.join("Default/History")).unwrap();
    assert!(damaged.record_link_visit(LinkVisit { url: RUST, top_level_url: SOURCE, frame_url: ORIGIN, from_visit: source.id, visit_time: source.visit_time + 3 }).is_err());
    drop(damaged);
    assert!(db.open(&corrupt.join("Default/History")));
    let query = db.unique_statement(b"SELECT visit_count FROM urls WHERE url='https://profile.test/rust-visit'");
    assert!(db.step(query));
    assert_eq!(db.row(query)[0].int64(), before_count, "the rejected partition rolls back the earlier URL update");
    db.finalize(query);
    db.close();
    let db_path = profile.join("Default/History");
    let before = std::fs::read(&db_path).expect("the committed history database");
    let blocks = (before.len() as u64 + 16_384) / 512;
    let status = Command::new("sh").arg("-c").arg("ulimit -f \"$1\" && exec \"$2\" \"$3\"")
        .arg("sh").arg(blocks.to_string()).arg(env!("CARGO_BIN_EXE_interrupted-history-commit"))
        .arg(&profile).status().expect("the interrupted writer starts");
    assert_eq!(status.signal(), Some(25), "the file limit interrupted the history transaction: {status:?}");
    let journal = std::fs::read(db_path.with_file_name("History-journal")).expect("a rollback journal");
    assert!(journal.len() > 512 && journal.starts_with(&asm_profile_handoff::JOURNAL_MAGIC), "the interrupted transaction left a hot journal");
    assert_ne!(std::fs::read(&db_path).unwrap(), before, "the interrupted transaction changed database pages");
    let hydrogen_recovery = profile.with_file_name("hydrogen-recovery");
    copy_profile(&profile, &hydrogen_recovery);
    let mut recovered = HistoryStore::open(&db_path).expect("Rust recovers the hot journal");
    assert!(recovered.has_stored_visited_link(RUST, SOURCE, ORIGIN).unwrap());
    assert!(recovered.latest_visit("https://interrupted.test/0").unwrap().is_none());
    drop(recovered);
    let observed = browser("read", &profile);
    assert!(observed["session"].is_null(), "a new tab does not restore sessionStorage");
    assert_eq!(observed["captures"]["/rust-visit"], observed["captures"]["/hydrogen-visit"]);
    assert_ne!(observed["captures"]["/rust-visit"], observed["captures"]["/not-visited"]);
    let hydrogen = browser("read", &hydrogen_recovery);
    assert_eq!(hydrogen["captures"]["/rust-visit"], hydrogen["captures"]["/hydrogen-visit"]);
    assert_ne!(hydrogen["captures"]["/rust-visit"], hydrogen["captures"]["/not-visited"]);
}
