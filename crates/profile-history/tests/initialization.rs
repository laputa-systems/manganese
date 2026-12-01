use std::path::Path;

use profile_history::{Error, HistoryStore};
use sqlite::database::{Database, DatabaseOptions};

#[test]
fn an_existing_database_without_history_metadata_is_preserved() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp").join(format!("foreign-history-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("History");
    let mut database = Database::new(DatabaseOptions::from_flags(0, 4096, 0));
    assert!(database.open(&path));
    assert!(database.execute("CREATE TABLE existing(value); INSERT INTO existing VALUES(47)"));
    database.close();
    assert!(matches!(HistoryStore::open_or_create(&path), Err(Error::CorruptRow)));
    assert!(database.open(&path));
    assert!(!database.does_table_exist(b"meta"));
    let query = database.unique_statement(b"SELECT value FROM existing");
    assert!(database.step(query));
    assert_eq!(database.row(query)[0].int64(), 47);
    database.finalize(query);
    database.close();
    std::fs::remove_dir_all(root).unwrap();
}
