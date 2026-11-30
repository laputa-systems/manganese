use std::path::PathBuf;
use std::process::ExitCode;

use asm_profile_handoff::{IDB_DATABASE, INTERRUPTED_IDB_DELETE, INTERRUPTED_RECORDS, open_idb};
use profile_indexeddb::{Key, Value};

fn main() -> ExitCode {
    let Some(profile) = std::env::args_os().nth(1).map(PathBuf::from) else {
        eprintln!("usage: interrupted-idb-commit PROFILE");
        return ExitCode::from(2);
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
    match transaction.commit() {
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
