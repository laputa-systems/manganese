use std::path::Path;
use std::process::Command;

use asm_profile_handoff::{
    IDB_DATABASE, browser, change_idb, copy_profile, hydrogen_idb_profile, idb_dump, indexeddb_db,
    open_idb, record_line, repo_root, scratch,
};
use leveldb::engine::WriteBatch;
use profile_indexeddb::{Key, Value, coding, leveldb_options};

fn protobuf_bytes(field: u8, bytes: &[u8]) -> Vec<u8> {
    let mut encoded = vec![(field << 3) | 2];
    coding::encode_var_int(bytes.len().try_into().expect("fixture length"), &mut encoded);
    encoded.extend_from_slice(bytes);
    encoded
}

fn write_interrupted_scope(profile: &Path, database_id: i64, store_id: i64, keys: &[Key; 4]) {
    let scope_id = 42;
    let lock = protobuf_bytes(1, IDB_DATABASE.as_bytes());
    let mut batch = WriteBatch::default();
    batch.put(&[0, 0, 0, 0, 50, 1, scope_id], &protobuf_bytes(1, &protobuf_bytes(2, &lock)));

    let mut sequence = i64::MAX;
    for row_key in [coding::object_store_data_key, coding::exists_entry_key] {
        let [single, first, _, end] = keys.each_ref().map(|key| row_key(database_id, store_id, &key.encode()));
        let mut range = protobuf_bytes(1, &first);
        range.extend(protobuf_bytes(2, &end));
        for task in [protobuf_bytes(2, &protobuf_bytes(1, &single)), protobuf_bytes(3, &range)] {
            let mut undo_key = vec![0, 0, 0, 0, 50, 2, scope_id, 0];
            undo_key.extend(sequence.to_be_bytes());
            batch.put(&undo_key, &task);
            sequence -= 1;
        }
    }
    let mut db = leveldb::open_db(&indexeddb_db(profile), &leveldb_options()).expect("open the crash image");
    db.write(batch, true).expect("persist the interrupted scope");
    db.close().expect("close the crash image");
}

#[test]
fn indexeddb_scope_undo_deletes_one_key_and_an_exclusive_range_in_both_readers() {
    let root = repo_root();
    let (profile, baseline) = hydrogen_idb_profile(&root);
    let keys = [101.0, 102.0, 103.0, 104.0].map(Key::Number);
    let mut store = open_idb(&profile);
    let database = store.database(IDB_DATABASE).expect("read database metadata").expect("the witness database exists");
    let mixed = database.object_store("mixed").expect("the mixed store exists");
    let mut transaction = store.transaction(&database);
    for key in &keys {
        transaction.add("mixed", Some(key.clone()), &Value::Null).expect("add the fixture record");
    }
    transaction.commit().expect("persist the fixture records");
    store.close().expect("close the writer");

    let control = browser(&root, "idb-read", &profile, None);
    assert!(control.ok, "{}", control.detail());
    let control = control.idb_lines();
    let added = keys.each_ref().map(|key| record_line("mixed", key, &Value::Null));
    for row in &added {
        assert!(control.contains(row), "the image without undo must retain {row}");
    }
    let expected: Vec<_> = control.into_iter().filter(|row| !added[..3].contains(row)).collect();
    assert_eq!(expected.iter().filter(|row| *row != &added[3]).cloned().collect::<Vec<_>>(), baseline);

    write_interrupted_scope(&profile, database.id, mixed.id, &keys);
    let native = scratch("idb-native-undo");
    copy_profile(&profile, &native);
    let recovered = browser(&root, "idb-recover", &native, None);
    assert!(recovered.ok, "{}", recovered.detail());
    assert_eq!(recovered.idb_lines(), expected, "Hydrogen applies both undo operations");
    assert_eq!(idb_dump(&native), expected, "Manganese reopens the Hydrogen recovery");

    assert_eq!(idb_dump(&profile), expected, "Manganese applies both undo operations");
    let recovered = browser(&root, "idb-read", &profile, None);
    assert!(recovered.ok, "{}", recovered.detail());
    assert_eq!(recovered.idb_lines(), expected, "Hydrogen reopens the Manganese recovery");
}

#[test]
fn indexeddb_full_disk_fails_explicitly_and_preserves_the_profile() {
    let root = repo_root();
    let (profile, hydrogen_written) = hydrogen_idb_profile(&root);
    let (manganese, _) = hydrogen_idb_profile(&root);
    let manganese_written = change_idb(&manganese);
    for (writer, source, expected) in [("hydrogen", profile, hydrogen_written), ("manganese", manganese, manganese_written)] {
        let mount = scratch(&format!("idb-full-{writer}-tmpfs"));
        let recovered = scratch(&format!("idb-full-{writer}-recovered"));
        let output = Command::new("unshare").args(["-Urm", "sh", "-ec", r#"
            mount -t tmpfs -o size=2m tmpfs "$1"
            mkdir "$1/Default"
            cp -R "$2/Default/IndexedDB" "$1/Default"
            "$3" "$1" --full-disk
            cp -R "$1/." "$4"
        "#, "sh"])
            .arg(&mount).arg(&source).arg(env!("CARGO_BIN_EXE_interrupted-idb-commit")).arg(&recovered)
            .output().expect("run the bounded disk exhaustion witness");
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));

        let rust = scratch(&format!("idb-full-{writer}-rust"));
        copy_profile(&recovered, &rust);
        assert_eq!(idb_dump(&rust), expected, "Rust reopens the committed records");
        let reopened = browser(&root, "idb-read", &recovered, None);
        assert!(reopened.ok, "{}", reopened.detail());
        assert_eq!(reopened.idb_lines(), expected, "Hydrogen reopens the committed records");
    }
}
