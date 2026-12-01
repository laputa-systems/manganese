use std::path::PathBuf;
use std::process::ExitCode;

use sqlite::database::{Database, DatabaseOptions};
use sqlite::sql_value::SqlValue;

fn main() -> ExitCode {
    let Some(profile) = std::env::args_os().nth(1).map(PathBuf::from) else { return ExitCode::from(2); };
    let mut db = Database::new(DatabaseOptions {
        wal_mode: false, exclusive_locking: false, read_only: false, mmap_enabled: true,
        enable_triggers: false, enable_views: false, no_sync: false, page_size: 4096, cache_size: 0,
    });
    if !db.open(&profile.join("Default/History")) || !db.begin_transaction() { return ExitCode::from(3); }
    for index in 0..400 {
        let statement = db.unique_statement(b"INSERT INTO urls(url,title,visit_count,typed_count,last_visit_time,hidden) VALUES(?,?,1,0,1,0)");
        db.bind(statement, 0, &SqlValue::Text(format!("https://interrupted.test/{index}").into_bytes()));
        db.bind(statement, 1, &SqlValue::Text(vec![b'x'; 2048]));
        if !db.run(statement) { return ExitCode::from(4); }
        db.finalize(statement);
    }
    if db.commit_transaction() { ExitCode::from(5) } else { ExitCode::from(6) }
}
