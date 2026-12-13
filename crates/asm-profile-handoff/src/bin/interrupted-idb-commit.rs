use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::{ffi::OsStr, fs};

use asm_profile_handoff::{IDB_DATABASE, INTERRUPTED_IDB_DELETE, INTERRUPTED_RECORDS, open_idb};
use leveldb::engine::StatusCode;
use profile_indexeddb::{Key, StoreError, Value};

fn fill_bounded_profile_disk(path: &Path) {
    let mut file = fs::OpenOptions::new().write(true).create_new(true).open(path).expect("open the fill file");
    let page = [0; 4096];
    for _ in 0..512 {
        match file.write_all(&page) {
            Ok(()) => (),
            Err(error) if error.kind() == ErrorKind::StorageFull => return,
            Err(error) => panic!("filling the profile filesystem failed: {error}"),
        }
    }
    panic!("the profile filesystem did not run out of space within 2 MiB");
}

fn main() -> ExitCode {
    let mut arguments = std::env::args_os().skip(1);
    let Some(profile) = arguments.next().map(PathBuf::from) else {
        eprintln!("usage: interrupted-idb-commit PROFILE [--full-disk]");
        return ExitCode::from(2);
    };
    let full_disk = match arguments.next().as_deref() {
        None => false,
        Some(flag) if flag == OsStr::new("--full-disk") && arguments.next().is_none() => true,
        Some(_) => {
            eprintln!("usage: interrupted-idb-commit PROFILE [--full-disk]");
            return ExitCode::from(2);
        }
    };
    let mut store = open_idb(&profile);
    let database = store.database(IDB_DATABASE).expect("the metadata").expect("the witness database");
    let mut transaction = store.transaction(&database);
    let deleted = transaction.delete("notes", &Key::String(INTERRUPTED_IDB_DELETE.to_string())).expect("the delete is queued");
    assert!(deleted, "the committed note to delete exists");
    let large = Value::String("x".repeat(2048));
    for index in 0..INTERRUPTED_RECORDS {
        transaction.put("mixed", Some(Key::String(format!("interrupted-{index}"))), &large).expect("the put is queued");
    }
    let filler = profile.join("disk-fill");
    if full_disk { fill_bounded_profile_disk(&filler); }
    let result = transaction.commit();
    if full_disk { fs::remove_file(filler).expect("release the disk space"); }
    match result {
        Err(StoreError::Engine(status)) if full_disk && status.code == StatusCode::IOError => ExitCode::SUCCESS,
        Ok(()) => {
            eprintln!("interrupted-idb-commit: the commit completed");
            ExitCode::from(3)
        }
        Err(error) => {
            eprintln!("interrupted-idb-commit: the commit failed without interruption: {error}");
            ExitCode::from(4)
        }
    }
}
