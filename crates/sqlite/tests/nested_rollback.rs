use std::fs;
use std::path::{Path, PathBuf};

use sqlite::database::{Database, DatabaseOptions};
use sqlite::engine::SQLITE_ABORT_ROLLBACK;
use sqlite::sql_value::SqlValue;

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            eprintln!("cannot remove {}: {error}", self.0.display());
        }
    }
}

#[test]
fn a_reader_survives_until_the_deferred_schema_rollback_runs() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp");
    fs::create_dir_all(&root).expect("the repository scratch directory");
    let path = root.join(format!("sqlite-nested-rollback-{}", std::process::id()));
    fs::create_dir(&path).expect("a private test directory");
    let scratch = Scratch(path);
    let mut db = Database::new(DatabaseOptions::from_flags(0, 4096, 0));
    assert!(db.open(&scratch.0.join("db")));
    assert!(db.execute("CREATE TABLE t(a); INSERT INTO t VALUES (1), (2), (3)"));
    let reader = db.unique_statement(b"SELECT a FROM t");
    assert!(db.step(reader));
    assert_eq!(db.row(reader), &[SqlValue::Integer(1)]);

    assert!(db.begin_transaction());
    db.set_transaction_slot(Some(0));
    assert!(db.execute("CREATE TABLE u(x)"));
    assert!(db.begin_transaction());
    db.rollback_explicit(0);

    assert!(db.step(reader), "nested rollback must leave the reader active");
    assert_eq!(db.row(reader), &[SqlValue::Integer(2)]);
    assert!(!db.commit_transaction(), "the outer transaction must roll back");
    assert!(!db.step(reader), "the schema rollback must abort the active reader");
    assert_eq!(db.error_code(), SQLITE_ABORT_ROLLBACK);
    db.finalize(reader);
    db.close();
}
