use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::path::Path;

use sqlite::database::{Database, DatabaseOptions};

#[test]
fn non_utf8_path_fails_open_without_panicking() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp");
    fs::create_dir_all(&root).expect("the repository scratch directory");
    let dir = root.join(format!("sqlite-non-utf8-{}", std::process::id()));
    fs::create_dir(&dir).expect("a private test directory");
    let path = dir.join(OsString::from_vec(b"db-\xff".to_vec()));
    let mut db = Database::new(DatabaseOptions::from_flags(0, 4096, 0));
    assert!(!db.open(&path), "non-UTF-8 database paths must fail cleanly");
    db.close();
    fs::remove_dir_all(&dir).expect("cleanup");
}
