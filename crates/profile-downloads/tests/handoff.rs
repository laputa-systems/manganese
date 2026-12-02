use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use profile_downloads::DownloadStore;

#[test]
#[ignore = "requires HYDROGEN_CHROME and DOWNLOAD_ORACLE_DB"]
fn frozen_profile_checkpoint_survives_rust_edit_and_browser_reopen() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let profile = root.join(".work/tmp").join(format!("download-handoff-{}", std::process::id()));
    fs::create_dir_all(profile.join("Default")).unwrap();
    let source = std::env::var_os("DOWNLOAD_ORACLE_DB").expect("DOWNLOAD_ORACLE_DB names the pre-restart shared database");
    let destination = profile.join("Default/shared_proto_db");
    assert!(Command::new("cp").arg("-a").arg(source).arg(&destination).status().unwrap().success());
    let mut store = DownloadStore::open(&profile).unwrap();
    let mut records = store.records().unwrap();
    assert_eq!(records.len(), 1);
    let mut record = records.remove(0);
    let guid = record.checkpoint.guid.clone();
    let receipt = record.receipt_context();
    assert!(receipt.start_micros > 0 && receipt.start_micros % 1000 == 0);
    assert_eq!(receipt.tab_url, "about:blank");
    assert_eq!(receipt.mime_type, "application/octet-stream");
    assert_eq!(receipt.original_mime_type, "application/octet-stream");
    assert!(record.partial_hash().is_empty());
    assert!(!record.has_received_slices() && !record.has_request_headers() && !record.has_arbitrary_range());
    assert_eq!(record.checkpoint.url_chain, ["http://forms.test/attachment"]);
    assert_eq!(record.checkpoint.etag, "\"download-restart\"");
    assert_eq!(record.checkpoint.last_modified, "Sat, 01 Nov 2025 00:00:00 GMT");
    assert_eq!((record.checkpoint.received_bytes, record.checkpoint.total_bytes, record.checkpoint.state, record.checkpoint.interrupt_reason), (131072, 1028096, 0, 0));
    assert_eq!(record.checkpoint.current_path.file_name().unwrap(), "restart.bin.crdownload");
    assert_eq!(record.checkpoint.target_path.file_name().unwrap(), "restart.bin");
    store.close().unwrap();
    let key = format!("21_download,{guid}");
    let mut db = leveldb::open_db(&destination, &leveldb::ChromiumOptions::default()).unwrap();
    let native = db.get(key.as_bytes()).unwrap().unwrap().to_vec();
    db.close().unwrap();
    let mut store = DownloadStore::open(&profile).unwrap();
    store.put(&mut record).unwrap();
    store.close().unwrap();
    let mut db = leveldb::open_db(&destination, &leveldb::ChromiumOptions::default()).unwrap();
    assert_eq!(db.get(key.as_bytes()).unwrap().unwrap().as_ref(), native);
    db.close().unwrap();
    let mut store = DownloadStore::open(&profile).unwrap();
    let downloads = profile.join("downloads");
    fs::create_dir_all(&downloads).unwrap();
    let partial = std::env::var_os("DOWNLOAD_ORACLE_PARTIAL").expect("DOWNLOAD_ORACLE_PARTIAL names the captured partial file");
    fs::copy(partial, downloads.join("restart.bin.crdownload")).unwrap();
    record.checkpoint.current_path = downloads.join("restart.bin.crdownload");
    record.checkpoint.target_path = downloads.join("restart.bin");
    record.checkpoint.received_bytes = 65536;
    record.checkpoint.etag = "\"rust-checkpoint\"".to_string();
    store.put(&mut record).unwrap();
    store.close().unwrap();
    let mut store = DownloadStore::open(&profile).unwrap();
    assert_eq!(store.get(&guid).unwrap().unwrap().checkpoint, record.checkpoint);
    store.close().unwrap();
    let chrome = std::env::var_os("HYDROGEN_CHROME").expect("HYDROGEN_CHROME names the pinned browser");
    let output = Command::new("python3").arg("-B").arg(root.join("oracle/harness/download-profile-handoff/browser.py"))
        .arg(chrome).arg(&profile).output().unwrap();
    assert!(output.status.success(), "browser failed: {} stdout: {}", String::from_utf8_lossy(&output.stderr), String::from_utf8_lossy(&output.stdout));
    println!("{}", String::from_utf8_lossy(&output.stdout));
    let mut store = DownloadStore::open(&profile).unwrap();
    let reopened = store.get(&guid).unwrap().expect("the browser retained the GUID");
    assert_eq!(reopened.checkpoint.received_bytes, 65536);
    assert_eq!(reopened.checkpoint.etag, "\"rust-checkpoint\"");
    store.close().unwrap();
    fs::remove_dir_all(Path::new(&profile)).unwrap();
}

#[test]
#[ignore = "requires HYDROGEN_CHROME pointing to the frozen browser"]
fn fresh_rust_checkpoint_is_reopened_by_the_frozen_browser() {
    use profile_downloads::{Checkpoint, DownloadRecord};
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let profile = root.join(".work/tmp").join(format!("download-fresh-handoff-{}", std::process::id()));
    let downloads = profile.join("downloads");
    fs::create_dir_all(&downloads).unwrap();
    fs::write(downloads.join("restart.bin.crdownload"), vec![0; 65536]).unwrap();
    let checkpoint = Checkpoint {
        guid: "3d4def00-0000-4000-8000-000000000001".into(),
        url_chain: vec!["http://forms.test/attachment".into()],
        etag: "\"rust-checkpoint\"".into(), last_modified: "Sat, 01 Nov 2025 00:00:00 GMT".into(),
        total_bytes: 1028096, received_bytes: 65536, state: 0, interrupt_reason: 0,
        current_path: downloads.join("restart.bin.crdownload"), target_path: downloads.join("restart.bin"),
    };
    let mut store = DownloadStore::open_or_create(&profile).unwrap();
    let mut record = DownloadRecord::new(checkpoint.clone()).unwrap();
    store.put(&mut record).unwrap();
    store.close().unwrap();
    let chrome = std::env::var_os("HYDROGEN_CHROME").expect("HYDROGEN_CHROME names the pinned browser");
    let output = Command::new("python3").arg("-B").arg(root.join("oracle/harness/download-profile-handoff/browser.py"))
        .arg(chrome).arg(&profile).output().unwrap();
    assert!(output.status.success(), "browser failed: {} stdout: {}", String::from_utf8_lossy(&output.stderr), String::from_utf8_lossy(&output.stdout));
    let mut store = DownloadStore::open(&profile).unwrap();
    let reopened = store.get(&checkpoint.guid).unwrap().expect("the browser retained the Rust-created GUID");
    assert_eq!(reopened.checkpoint.received_bytes, checkpoint.received_bytes);
    assert_eq!(reopened.checkpoint.etag, checkpoint.etag);
    store.close().unwrap();
    let metadata = profile.join("Default/shared_proto_db/metadata");
    let mut db = leveldb::open_db(&metadata, &leveldb::ChromiumOptions::default()).unwrap();
    assert_eq!(db.get(b"__global").unwrap().unwrap().as_ref(), &[8, 0, 32, 0]);
    assert_eq!(db.get(b"21_").unwrap().unwrap().as_ref(), &[8, 0, 24, 1]);
    db.close().unwrap();
    fs::remove_dir_all(profile).unwrap();
}

#[test]
#[ignore = "requires HYDROGEN_CHROME pointing to the frozen browser"]
fn rust_receipt_context_survives_frozen_browser_reopen() {
    use profile_downloads::{Checkpoint, DownloadRecord, ReceiptContext};
    use std::time::{SystemTime, UNIX_EPOCH};
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let profile = root.join(".work/tmp").join(format!("download-receipt-handoff-{}", std::process::id()));
    let downloads = profile.join("downloads");
    fs::create_dir_all(&downloads).unwrap();
    fs::write(downloads.join("restart.bin.crdownload"), vec![0; 65536]).unwrap();
    let start_micros = i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_micros()).unwrap() + 11_644_473_600_000_000;
    let receipt = ReceiptContext { start_micros, tab_url: "https://source.test/page".into(), mime_type: "text/plain".into(),
        original_mime_type: "application/octet-stream".into() };
    let checkpoint = Checkpoint { guid: "4d4def00-0000-4000-8000-000000000001".into(), url_chain: vec!["http://forms.test/attachment".into()],
        etag: "\"rust-checkpoint\"".into(), last_modified: "Sat, 01 Nov 2025 00:00:00 GMT".into(), total_bytes: 1028096,
        received_bytes: 65536, state: 0, interrupt_reason: 0, current_path: downloads.join("restart.bin.crdownload"), target_path: downloads.join("restart.bin") };
    let mut store = DownloadStore::open_or_create(&profile).unwrap();
    let mut record = DownloadRecord::new_with_context(checkpoint.clone(), receipt.clone()).unwrap();
    let expected_start = record.receipt_context().start_micros;
    store.put(&mut record).unwrap();
    store.close().unwrap();
    let chrome = std::env::var_os("HYDROGEN_CHROME").expect("HYDROGEN_CHROME names the pinned browser");
    let started_seconds = (expected_start - 11_644_473_600_000_000) / 1_000_000;
    let output = Command::new("python3").arg("-B").arg(root.join("oracle/harness/download-profile-handoff/browser.py"))
        .arg(chrome).arg(&profile).arg(started_seconds.to_string()).output().unwrap();
    assert!(output.status.success(), "browser failed: {} stdout: {}", String::from_utf8_lossy(&output.stderr), String::from_utf8_lossy(&output.stdout));
    let mut store = DownloadStore::open(&profile).unwrap();
    let reopened = store.get(&checkpoint.guid).unwrap().expect("the browser retained the Rust-created GUID");
    assert_eq!(reopened.receipt_context(), &ReceiptContext { start_micros: expected_start, ..receipt });
    store.close().unwrap();
    fs::remove_dir_all(profile).unwrap();
}
