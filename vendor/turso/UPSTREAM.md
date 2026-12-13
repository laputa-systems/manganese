Repository: https://github.com/laputa-systems/turso (fork of https://github.com/tursodatabase/turso)

Base: 9e928387c549fb3c303c902b741918039a4e4dc4 (2026-11-25, 0.9.0-pre.6).

Branch: manganese/chromium-sqlite.

Pushed commit: 15c18f50ccdc0a081e9ec95e0391d379a5cccf77 (fix(core): omit huge page advice for SQLite arenas).

The snapshot holds the crates Manganese builds: core (turso_core), ast (turso_ast), macros (turso_macros), sqlite/parser (turso_parser), sqlite/frontend (turso_sqlite) and extensions/core (turso_ext), with the upstream license files and sqlite/version. Its root manifest lists only those members; every other file in those crates matches the pushed commit.

Fork commits on the branch, oldest first:

- Build: an optional aegis feature (its cc build dependency is unconditional), a git-source-id feature for the build script's git query, and branches built with std (its no-std nightly path calls a removed intrinsic).
- Schema text: CREATE TABLE, CREATE INDEX and CREATE TRIGGER stored as written, as SQLite stores them, and ALTER TABLE ADD COLUMN spliced into the stored text; SQLite's sqlite_sequence layout for AUTOINCREMENT outside MVCC.
- secure_delete: a feature that zeroes dropped cells, as SQLITE_SECURE_DELETE does.
- Rollback journal: DatabaseOpts::with_rollback_journal keeps legacy-header databases in SQLite's rollback-journal mode (journal format and sync order, hot-journal playback, exclusive and normal locking finalization, journal_mode switches, locking_mode, VACUUM through the journal, removal of an empty -wal on the last close).
- WITHOUT ROWID: secondary and UNIQUE indexes in SQLite's layout, REPLACE and every conflict clause, UPDATE and DELETE through SQLite's two-pass plan.
- Text: TEXT keeps any bytes as SQLite does; ALTER TABLE RENAME TO and RENAME COLUMN edit stored schema text token by token; CREATE VIEW keeps its written text; CREATE INDEX resolves its table before its name.
- secure_delete also zeroes freed pages, emptied pages and defragmented gaps; PRAGMA case_sensitive_like; upper(X,'el') as ICU 78; REGEXP with ICU syntax through fancy-regex (MIT); VACUUM leaves the last insert rowid where SQLite does.
- A like_doesnt_match_blobs feature makes the built-in LIKE and GLOB answer false for a BLOB operand before they check NULL, as Chromium's SQLITE_LIKE_DOESNT_MATCH_BLOBS build does; it is off by default.
- Values: SQLite 3.53.4's REAL to TEXT and TEXT to REAL conversions everywhere, concat_ws keeping empty arguments, SQLITE_ENABLE_ICU's upper, lower, LIKE and REGEXP as a dialect option (icu_casemap 2.2), and SQLite version 3.53.4.
- ALTER TABLE RENAME COLUMN revalidates every view in the main and temp schemas, as SQLite does, so a view that references a missing table fails the rename with SQLITE_ERROR; a conformance regression test covers both the failure and the unaffected rename.
- ALTER TABLE RENAME COLUMN validates every trigger's column references against the post-rename schema, as SQLite's reparse does, so a trigger whose NEW/OLD or bare reference no longer resolves fails the rename even when the renamed table is unrelated; a conformance regression test covers the failure and the unaffected rename.
- avg keeps SQLite's plain floating accumulator rather than Turso's compensated sum, and a rollback saves every cursor's position (including an EOF table cursor's seek-past rowid) so other statements' scans continue; update_last_rowid is public so the adapter can restore the caller's rowid after its trigger-sequence introspection.
- Record byte lengths are read from SQLite record headers without loading cell contents. Rowid lookup rejects tables without an unshadowed intrinsic alias.
- UnixIO::with_open_deadline opens regular files without blocking and retries a conflicting file lease until a startup deadline; finish_open ends that policy after the caller's initial reads.
- Buffer pool arenas use anonymous mappings without the optional Linux MADV_HUGEPAGE hint.

The lane branches manganese/rollback-journal, manganese/sqlite-text, manganese/lane-wor, manganese/lane-rename and manganese/lane-text in the local clone hold the original commits that were cherry-picked onto the branch.
