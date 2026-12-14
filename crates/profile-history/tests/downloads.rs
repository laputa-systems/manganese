use std::path::{Path, PathBuf};
use profile_history::{CompletedDownload, DownloadInterruption, DownloadStop, Error, HistoryStore, StoppedDownload};
use sqlite::database::{Database, DatabaseOptions};
use sqlite::sql_value::SqlValue;

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp").join(format!("history-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn rows(path: &Path, sql: &str) -> Vec<Vec<SqlValue>> {
    let mut db = Database::new(DatabaseOptions::from_flags(0, 4096, 0));
    assert!(db.open(path));
    let statement = db.unique_statement(sql.as_bytes());
    let mut rows = Vec::new();
    while db.step(statement) { rows.push(db.row(statement).to_vec()); }
    assert!(db.succeeded(statement));
    db.finalize(statement);
    db.close();
    rows
}

#[test]
fn shutdown_cancel_records_native_terminal_state_and_chain() {
    let dir = scratch("shutdown");
    let path = dir.join("History");
    let urls = vec!["https://example.test/start".into(), "https://example.test/file".into()];
    let mut store = HistoryStore::open_or_create(&path).unwrap();
    let item = StoppedDownload {
        guid: "shutdown-guid", target_path: "/home/browser/Downloads/report.bin", urls: &urls,
        tab_url: "about:blank", mime: "application/octet-stream", original_mime: "application/octet-stream", etag: b"\"strong\"",
        last_modified: b"Sat, 01 Nov 2025 00:00:00 GMT", total_bytes: 1028096, start_micros: 100, stop: DownloadStop::BrowserShutdown,
    };
    store.record_stopped_download(&item).unwrap();
    assert_eq!(store.download_guids().unwrap(), ["shutdown-guid"]);
    store.record_stopped_download(&StoppedDownload { guid: "before-target", target_path: "", total_bytes: 0, ..item }).unwrap();
    store.record_stopped_download(&StoppedDownload { guid: "refused", target_path: "", stop: DownloadStop::RefusedByPolicy, ..item }).unwrap();
    assert!(matches!(store.record_stopped_download(&StoppedDownload { guid: "", ..item }), Err(Error::InvalidDownload)));
    drop(store);
    let actual = rows(&path, "SELECT guid,current_path,target_path,start_time,received_bytes,total_bytes,state,danger_type,interrupt_reason,hash,end_time,opened,last_access_time,transient,referrer,site_url,embedder_download_data,tab_url,tab_referrer_url,http_method,by_ext_id,by_ext_name,by_web_app_id,etag,last_modified,mime_type,original_mime_type FROM downloads WHERE guid='shutdown-guid'");
    let text = |value: &str| SqlValue::Text(value.as_bytes().to_vec());
    let empty = text("");
    assert_eq!(actual, vec![vec![text("shutdown-guid"), empty.clone(), text("/home/browser/Downloads/report.bin"), SqlValue::Integer(100), SqlValue::Integer(0), SqlValue::Integer(1028096), SqlValue::Integer(2), SqlValue::Integer(4), SqlValue::Integer(41), SqlValue::Blob(vec![]), SqlValue::Integer(0), SqlValue::Integer(0), SqlValue::Integer(0), SqlValue::Integer(0), empty.clone(), empty.clone(), SqlValue::Text(vec![10,8,10,0,18,0,24,0,32,0]), text("about:blank"), empty.clone(), empty.clone(), empty.clone(), empty.clone(), empty, text("\"strong\""), text("Sat, 01 Nov 2025 00:00:00 GMT"), text("application/octet-stream"), text("application/octet-stream")]]);
    let chain = rows(&path, "SELECT chain_index,url FROM downloads_url_chains WHERE id=(SELECT id FROM downloads WHERE guid='shutdown-guid') ORDER BY chain_index");
    assert_eq!(chain, vec![vec![SqlValue::Integer(0), text(&urls[0])], vec![SqlValue::Integer(1), text(&urls[1])]]);
    assert_eq!(rows(&path, "SELECT current_path,target_path,received_bytes,total_bytes FROM downloads WHERE guid='before-target'"),
        vec![vec![text(""), text(""), SqlValue::Integer(0), SqlValue::Integer(0)]]);
    assert_eq!(rows(&path, "SELECT state,interrupt_reason,danger_type FROM downloads WHERE guid='refused'"),
        vec![vec![SqlValue::Integer(2), SqlValue::Integer(40), SqlValue::Integer(0)]]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn failed_url_chain_insert_rolls_back_the_cancellation() {
    let dir = scratch("rollback");
    let path = dir.join("History");
    drop(HistoryStore::open_or_create(&path).unwrap());
    let mut db = Database::new(DatabaseOptions::from_flags(0, 4096, 0));
    assert!(db.open(&path));
    assert!(db.execute("CREATE UNIQUE INDEX unique_download_url ON downloads_url_chains(url)"));
    db.close();
    let urls = vec!["http://forms.test/file".into(), "http://forms.test/file".into()];
    let mut store = HistoryStore::open(&path).unwrap();
    let result = store.record_stopped_download(&StoppedDownload { guid: "rollback", target_path: "", urls: &urls,
        tab_url: "about:blank", mime: "application/octet-stream", original_mime: "application/octet-stream", etag: b"", last_modified: b"", total_bytes: 5,
        start_micros: 100, stop: DownloadStop::BrowserShutdown });
    assert!(result.is_err());
    drop(store);
    assert!(rows(&path, "SELECT guid FROM downloads").is_empty());
    assert!(rows(&path, "SELECT url FROM downloads_url_chains").is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn recovered_completion_retains_native_crash_reason() {
    let dir = scratch("crash");
    let path = dir.join("History");
    let urls = vec!["http://forms.test/attachment".into()];
    let mut store = HistoryStore::open_or_create(&path).unwrap();
    store.record_download(&CompletedDownload { guid: "resumed", path: "/home/browser/Downloads/file", urls: &urls,
        tab_url: "about:blank", mime: "application/octet-stream", original_mime: "application/octet-stream", etag: b"", last_modified: b"", bytes: 12,
        start_micros: 100, end_micros: 200, interruption: DownloadInterruption::Crash }).unwrap();
    drop(store);
    assert_eq!(rows(&path, "SELECT state,interrupt_reason,received_bytes,total_bytes FROM downloads"), vec![vec![SqlValue::Integer(1), SqlValue::Integer(50), SqlValue::Integer(12), SqlValue::Integer(12)]]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "requires HYDROGEN_CANCEL_HISTORY pointing to a closed native History database"]
fn shutdown_cancel_row_matches_the_frozen_browser() {
    let dir = scratch("native-cancel");
    let source = std::env::var_os("HYDROGEN_CANCEL_HISTORY").expect("HYDROGEN_CANCEL_HISTORY names the frozen browser History");
    let native = dir.join("native-History");
    std::fs::copy(source, &native).unwrap();
    let projection = "guid,current_path,target_path,start_time,received_bytes,total_bytes,state,danger_type,interrupt_reason,hash,end_time,opened,last_access_time,transient,referrer,site_url,embedder_download_data,tab_url,tab_referrer_url,http_method,by_ext_id,by_ext_name,by_web_app_id,etag,last_modified,mime_type,original_mime_type";
    let mut native_rows = rows(&native, &format!("SELECT {projection} FROM downloads WHERE state=2 AND interrupt_reason=41 ORDER BY id LIMIT 1"));
    assert_eq!(native_rows.len(), 1);
    let mut expected = native_rows.remove(0);
    let target = dir.join("downloads/restart.bin").to_string_lossy().into_owned();
    expected[2] = SqlValue::Text(target.as_bytes().to_vec());
    let string = |index: usize| String::from_utf8(expected[index].text()).unwrap();
    let guid = string(0);
    let tab_url = string(17);
    let mime = string(25);
    let etag = expected[23].text();
    let modified = expected[24].text();
    let total = expected[5].int64();
    let start = expected[3].int64();
    let urls: Vec<String> = rows(&native, "SELECT url FROM downloads_url_chains WHERE id=(SELECT id FROM downloads WHERE state=2 AND interrupt_reason=41 ORDER BY id LIMIT 1) ORDER BY chain_index")
        .into_iter().map(|row| String::from_utf8(row[0].text()).unwrap()).collect();
    let profile = dir.join("profile/Default");
    std::fs::create_dir_all(&profile).unwrap();
    let candidate = profile.join("History");
    let mut store = HistoryStore::open_or_create(&candidate).unwrap();
    store.record_stopped_download(&StoppedDownload { guid: &guid, target_path: &target, urls: &urls, tab_url: &tab_url, mime: &mime, original_mime: &mime,
        etag: &etag, last_modified: &modified, total_bytes: total, start_micros: start, stop: DownloadStop::BrowserShutdown }).unwrap();
    drop(store);
    assert_eq!(rows(&candidate, &format!("SELECT {projection} FROM downloads")), [expected.clone()]);
    let chrome = std::env::var_os("HYDROGEN_CHROME").expect("HYDROGEN_CHROME names the frozen browser");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let output = std::process::Command::new("python3").arg("-B").arg(root.join("oracle/harness/download-restart/history_read.py"))
        .arg(chrome).arg(profile.parent().unwrap()).arg(&target).output().unwrap();
    assert!(output.status.success(), "browser: {} stdout: {}", String::from_utf8_lossy(&output.stderr), String::from_utf8_lossy(&output.stdout));
    assert_eq!(rows(&candidate, &format!("SELECT {projection} FROM downloads")), [expected]);
    std::fs::remove_dir_all(dir).unwrap();
}
