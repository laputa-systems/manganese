use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::cookie::{CanonicalCookie, UniqueKey};
use crate::cookie_crypto::CookieCrypto;
use crate::cookie_crypto;
use sqlite::database::{Database, DatabaseOptions, StatementId};
use sqlite::meta_table::MetaTable;
use sqlite::sql_value::SqlValue;
use crate::stored_row::{RegistrableDomain, RowProblem, StoredRow};

pub const CURRENT_VERSION: i32 = 24;
pub const COMPATIBLE_VERSION: i32 = 24;
pub const COMMIT_INTERVAL: Duration = Duration::from_secs(30);
pub const COMMIT_BATCH_SIZE: usize = 512;

const PAGE_SIZE: u32 = 4096;

const CREATE_TABLE: &str = "CREATE TABLE cookies(creation_utc INTEGER NOT NULL,host_key TEXT NOT NULL,top_frame_site_key TEXT NOT NULL,name TEXT NOT NULL,value TEXT NOT NULL,encrypted_value BLOB NOT NULL,path TEXT NOT NULL,expires_utc INTEGER NOT NULL,is_secure INTEGER NOT NULL,is_httponly INTEGER NOT NULL,last_access_utc INTEGER NOT NULL,has_expires INTEGER NOT NULL,is_persistent INTEGER NOT NULL,priority INTEGER NOT NULL,samesite INTEGER NOT NULL,source_scheme INTEGER NOT NULL,source_port INTEGER NOT NULL,last_update_utc INTEGER NOT NULL,source_type INTEGER NOT NULL,has_cross_site_ancestor INTEGER NOT NULL);";
const CREATE_INDEX: &str = "CREATE UNIQUE INDEX cookies_unique_index ON cookies(host_key, top_frame_site_key, has_cross_site_ancestor, name, path, source_scheme, source_port)";
const SELECT_HOSTS: &[u8] = b"SELECT DISTINCT host_key FROM cookies";
const SELECT_ALL_FOR_HOST: &[u8] = b"SELECT creation_utc, host_key, top_frame_site_key, name, value, path, expires_utc, is_secure, is_httponly, last_access_utc, has_expires, is_persistent, priority, encrypted_value, samesite, source_scheme, source_port, last_update_utc, source_type, has_cross_site_ancestor FROM cookies WHERE host_key = ?";
const SELECT_PERSISTENT_FOR_HOST: &[u8] = b"SELECT creation_utc, host_key, top_frame_site_key, name, value, path, expires_utc, is_secure, is_httponly, last_access_utc, has_expires, is_persistent, priority, encrypted_value, samesite, source_scheme, source_port, last_update_utc, source_type, has_cross_site_ancestor FROM cookies WHERE host_key = ? AND is_persistent = 1";
const SELECT_ROWS: &[u8] = b"SELECT creation_utc, host_key, top_frame_site_key, name, value, path, expires_utc, is_secure, is_httponly, last_access_utc, has_expires, is_persistent, priority, encrypted_value, samesite, source_scheme, source_port, last_update_utc, source_type, has_cross_site_ancestor FROM cookies ORDER BY rowid";
const DELETE_HOST: &[u8] = b"DELETE FROM cookies WHERE host_key = ?";
const DELETE_TOP_FRAME_SITE_KEY: &[u8] = b"DELETE FROM cookies WHERE top_frame_site_key = ?";
const DELETE_SESSION: &str = "DELETE FROM cookies WHERE is_persistent != 1";
const INSERT: &[u8] = b"INSERT INTO cookies (creation_utc, host_key, top_frame_site_key, name, value, encrypted_value, path, expires_utc, is_secure, is_httponly, last_access_utc, has_expires, is_persistent, priority, samesite, source_scheme, source_port, last_update_utc, source_type, has_cross_site_ancestor) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)";
const UPDATE_ACCESS: &[u8] = b"UPDATE cookies SET last_access_utc=? WHERE name=? AND host_key=? AND top_frame_site_key=? AND path=? AND source_scheme=? AND source_port=? AND has_cross_site_ancestor=?";
const DELETE_COOKIE: &[u8] = b"DELETE FROM cookies WHERE name=? AND host_key=? AND top_frame_site_key=? AND path=? AND source_scheme=? AND source_port=? AND has_cross_site_ancestor=?";
const SELECT_FOR_V24: &[u8] = b"SELECT rowid, host_key, encrypted_value, value FROM cookies";
const UPDATE_FOR_V24: &[u8] = b"UPDATE cookies SET encrypted_value=?, value=? WHERE rowid=?";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionCookies {
    Discard,
    Restore,
}

#[derive(Clone, Debug)]
pub struct StoreConfig {
    pub session_cookies: SessionCookies,
    pub crypto: Option<CookieCrypto>,
    pub registrable_domain: RegistrableDomain,
}

impl StoreConfig {
    /// A configuration that groups hosts by the URL library's registrable domains.
    pub fn new(session_cookies: SessionCookies, crypto: Option<CookieCrypto>) -> Self {
        Self { session_cookies, crypto, registrable_domain: manganese_url::private_domain_and_registry }
    }
}

#[derive(Debug)]
pub enum StoreError {
    Directory(io::Error),
    Open,
    MetaTable,
    TooNew { compatible_version: i32 },
    Migration { version: i32 },
    Recovery(io::Error),
    Schema,
    Statement(&'static str),
    Step(&'static str),
    Transaction,
    BootstrapLimit,
}

impl fmt::Display for StoreError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Directory(error) => write!(formatter, "cannot create the cookie database directory: {error}"),
            Self::Open => formatter.write_str("cannot open the cookie database"),
            Self::MetaTable => formatter.write_str("cannot initialize the cookie database meta table"),
            Self::TooNew { compatible_version } => {
                write!(formatter, "the cookie database needs version {compatible_version}, newer than {CURRENT_VERSION}")
            }
            Self::Migration { version } => write!(formatter, "cannot migrate the cookie database from version {version}"),
            Self::Recovery(error) => write!(formatter, "cannot delete an unsupported cookie database: {error}"),
            Self::Schema => formatter.write_str("cannot create the cookie database schema"),
            Self::Statement(sql) => write!(formatter, "cannot prepare {sql}"),
            Self::Step(sql) => write!(formatter, "cannot run {sql}"),
            Self::Transaction => formatter.write_str("the cookie database transaction failed"),
            Self::BootstrapLimit => formatter.write_str("the cookie profile exceeds its bootstrap limit"),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Directory(error) | Self::Recovery(error) => Some(error),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadProblem {
    Row(RowProblem),
    RecoveryFailed,
    SessionCleanupFailed,
}

impl fmt::Display for LoadProblem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Row(problem) => write!(formatter, "a cookie row did not load: {problem}"),
            Self::RecoveryFailed => formatter.write_str("cannot delete cookie rows that did not load"),
            Self::SessionCleanupFailed => formatter.write_str("cannot delete session cookies on open"),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Loaded {
    pub cookies: Vec<CanonicalCookie>,
    pub problems: Vec<LoadProblem>,
}

/// Limits for the stored rows admitted during cookie bootstrap.
#[derive(Clone, Copy, Debug)]
pub struct BootstrapLimits {
    /// Maximum number of stored rows, including session rows.
    pub max_rows: usize,
    /// Maximum sum of TEXT/BLOB byte lengths plus 256 bytes per stored row.
    pub max_bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommitProblem {
    Add,
    UpdateAccess,
    Delete,
}

impl fmt::Display for CommitProblem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Add => "cannot add a cookie",
            Self::UpdateAccess => "cannot update a cookie's last access time",
            Self::Delete => "cannot delete a cookie",
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommitReport {
    pub applied: usize,
    pub problems: Vec<CommitProblem>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Batch {
    Scheduled,
    Queued,
    Committed(CommitReport),
}

/// A canonical cookie mutation in a single ordered storage transaction.
#[derive(Clone, Copy)]
pub enum CookieMutation<'a> {
    /// Insert a canonical cookie.
    Add(&'a CanonicalCookie),
    /// Remove the row matching the canonical cookie's unique key.
    Delete(&'a CanonicalCookie),
    /// Update the last-access time of the matching cookie.
    UpdateAccess(&'a CanonicalCookie),
}

impl fmt::Debug for CookieMutation<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self { Self::Add(_) => "Add(..)", Self::Delete(_) => "Delete(..)", Self::UpdateAccess(_) => "UpdateAccess(..)" })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Operation {
    Add,
    UpdateAccess,
    Delete,
}

struct Pending {
    operation: Operation,
    cookie: CanonicalCookie,
}

pub struct CookieStore {
    path: PathBuf,
    config: StoreConfig,
    db: Database,
    open: bool,
    session_cleanup_failed: bool,
    hosts_to_load: BTreeMap<String, BTreeSet<Vec<u8>>>,
    pending: BTreeMap<UniqueKey, Vec<Pending>>,
    operations: usize,
}

impl fmt::Debug for CookieStore {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CookieStore")
            .field("path", &self.path)
            .field("open", &self.open)
            .field("operations", &self.operations)
            .finish_non_exhaustive()
    }
}

const fn options(exclusive_locking: bool) -> DatabaseOptions {
    DatabaseOptions {
        wal_mode: false,
        exclusive_locking,
        read_only: false,
        mmap_enabled: true,
        enable_triggers: false,
        enable_views: false,
        no_sync: false,
        page_size: PAGE_SIZE,
        cache_size: 0,
    }
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(path.as_os_str());
    name.push(suffix);
    PathBuf::from(name)
}

fn delete_database(path: &Path) -> io::Result<()> {
    for file in [sidecar(path, "-journal"), sidecar(path, "-wal"), path.to_path_buf()] {
        match fs::remove_file(&file) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn text_value(bytes: &[u8]) -> SqlValue {
    SqlValue::Text(bytes.to_vec())
}

fn read_row(row: &[SqlValue]) -> StoredRow {
    StoredRow {
        creation_utc: row[0].int64(),
        host_key: row[1].text(),
        top_frame_site_key: row[2].text(),
        name: row[3].text(),
        value: row[4].text(),
        path: row[5].text(),
        expires_utc: row[6].int64(),
        is_secure: row[7].int64(),
        is_httponly: row[8].int64(),
        last_access_utc: row[9].int64(),
        has_expires: row[10].int64(),
        is_persistent: row[11].int64(),
        priority: row[12].int64(),
        encrypted_value: row[13].text(),
        samesite: row[14].int64(),
        source_scheme: row[15].int64(),
        source_port: row[16].int64(),
        last_update_utc: row[17].int64(),
        source_type: row[18].int64(),
        has_cross_site_ancestor: row[19].int64(),
    }
}

fn cookie_key(host: &[u8], registrable_domain: RegistrableDomain) -> String {
    let host = String::from_utf8_lossy(host);
    let effective = registrable_domain(&host);
    let effective = if effective.is_empty() { host.into_owned() } else { effective.to_owned() };
    match effective.strip_prefix('.') {
        Some(stripped) => stripped.to_string(),
        None => effective,
    }
}

impl CookieStore {
    pub fn open(path: &Path, config: StoreConfig) -> Result<Self, StoreError> {
        Self::open_initialized(path, config, None)
    }

    /// Opens and reads the cookie store under the supplied startup deadline.
    pub fn open_and_load_until(path: &Path, config: StoreConfig, deadline: Instant) -> Result<(Self, Loaded), StoreError> {
        let mut store = Self::open_initialized(path, config, Some(deadline))?;
        let loaded = store.load()?;
        store.db.finish_startup();
        Ok((store, loaded))
    }

    fn open_initialized(path: &Path, config: StoreConfig, deadline: Option<Instant>) -> Result<Self, StoreError> {
        let mut store = Self::open_database(path, config, deadline)?;
        if let Err(error) = store.ensure_schema().and_then(|()| store.initialize()) {
            if deadline.is_none() { store.reset(); }
            return Err(error);
        }
        Ok(store)
    }

    fn open_database(path: &Path, config: StoreConfig, deadline: Option<Instant>) -> Result<Self, StoreError> {
        if let Some(directory) = path.parent() {
            fs::create_dir_all(directory).map_err(StoreError::Directory)?;
        }
        let mut db = Database::new(options(false));
        db.set_open_deadline(deadline);
        if !db.open(path) {
            db.close();
            return Err(StoreError::Open);
        }
        Ok(Self {
            path: path.to_path_buf(),
            config,
            db,
            open: true,
            session_cleanup_failed: false,
            hosts_to_load: BTreeMap::new(),
            pending: BTreeMap::new(),
            operations: 0,
        })
    }

    /// Opens and loads a profile in one transaction after bounding its stored rows.
    /// The byte limit counts 256 bytes per row plus every TEXT or BLOB cell,
    /// including encrypted and session values. Metadata is separately bounded by
    /// at least 128 rows and 64 KiB, or the supplied limits if they are larger.
    /// A rejected supported profile is not changed.
    ///
    /// # Errors
    /// Returns an error if the profile exceeds either limit or cannot be safely read or loaded.
    pub fn open_bounded(path: &Path, config: StoreConfig, limits: BootstrapLimits) -> Result<(Self, Loaded), StoreError> {
        Self::open_bounded_with_deadline(path, config, limits, None)
    }

    /// Opens and loads a profile with the same row and byte bounds as `open_bounded` and a startup deadline.
    pub fn open_bounded_with_deadline(path: &Path, config: StoreConfig, limits: BootstrapLimits,
        deadline: Option<Instant>) -> Result<(Self, Loaded), StoreError> {
        let mut store = Self::open_database(path, config, deadline)?;
        if !store.db.begin_transaction() { return Err(StoreError::Transaction); }
        let metadata_limits = BootstrapLimits { max_rows: limits.max_rows.max(128), max_bytes: limits.max_bytes.max(64 * 1024) };
        let legacy = (|| {
            if !MetaTable::does_table_exist(&mut store.db) { return Ok(false); }
            store.check_bootstrap_limit("meta", metadata_limits.max_rows, metadata_limits.max_bytes)?;
            Ok(MetaTable::version(&mut store.db) < 23 && MetaTable::compatible_version(&mut store.db) <= CURRENT_VERSION)
        })();
        let legacy = match legacy {
            Ok(legacy) => legacy,
            Err(error) => { store.db.rollback_all_transactions(); return Err(error); }
        };
        if legacy {
            if !store.db.commit_transaction() { return Err(StoreError::Transaction); }
            store.migrate()?;
            if !store.db.begin_transaction() { return Err(StoreError::Transaction); }
        }
        let result = (|| {
            if MetaTable::does_table_exist(&mut store.db) {
                store.check_bootstrap_limit("meta", metadata_limits.max_rows, metadata_limits.max_bytes)?;
                let version = MetaTable::version(&mut store.db);
                if version < 23 && MetaTable::compatible_version(&mut store.db) <= CURRENT_VERSION { return Err(StoreError::Migration { version }); }
            }
            if store.db.does_table_exist(b"cookies") { store.check_bootstrap_limit("cookies", limits.max_rows, limits.max_bytes)?; }
            store.migrate()?;
            if store.db.does_table_exist(b"cookies") { store.check_bootstrap_limit("cookies", limits.max_rows, limits.max_bytes)?; }
            store.create_schema()?;
            store.initialize()?;
            store.load()
        })();
        match result {
            Ok(loaded) if store.db.commit_transaction() => {
                store.db.finish_startup();
                Ok((store, loaded))
            }
            Ok(_) => { store.db.rollback_all_transactions(); Err(StoreError::Transaction) }
            Err(error) => { store.db.rollback_all_transactions(); Err(error) }
        }
    }

    fn check_bootstrap_limit(&mut self, table: &str, max_rows: usize, max_bytes: usize) -> Result<(), StoreError> {
        let alias = self.db.unshadowed_rowid_alias(table).map_err(|_| StoreError::Statement("unshadowed bootstrap rowid"))?;
        let sql = format!("SELECT {alias} FROM {table} NOT INDEXED");
        let select = self.db.unique_statement(sql.as_bytes());
        if !self.db.is_valid(select) { self.db.finalize(select); return Err(StoreError::Statement("SELECT rowid for bootstrap")); }
        let mut rows = 0_usize;
        let mut bytes = 0_usize;
        let result = (|| {
            while self.db.step(select) {
                rows = rows.checked_add(1).ok_or(StoreError::BootstrapLimit)?;
                bytes = bytes.checked_add(256).ok_or(StoreError::BootstrapLimit)?;
                if rows > max_rows || bytes > max_bytes { return Err(StoreError::BootstrapLimit); }
                let rowid = self.db.row(select)[0].int64();
                for length in self.db.record_byte_lengths(table, rowid).map_err(|_| StoreError::Step("bootstrap row lengths"))? {
                    let length = usize::try_from(length).map_err(|_| StoreError::BootstrapLimit)?;
                    bytes = bytes.checked_add(length).ok_or(StoreError::BootstrapLimit)?;
                    if bytes > max_bytes { return Err(StoreError::BootstrapLimit); }
                }
            }
            if self.db.succeeded(select) { Ok(()) } else { Err(StoreError::Step("SELECT rowid for bootstrap")) }
        })();
        self.db.finalize(select);
        result
    }

    fn reset(&mut self) {
        if self.db.is_open() {
            self.db.raze();
        }
        self.db.close();
        self.open = false;
    }

    fn ensure_schema(&mut self) -> Result<(), StoreError> {
        if MetaTable::does_table_exist(&mut self.db) {
            return self.migrate().and_then(|()| self.create_schema());
        }
        if !self.db.begin_transaction() { return Err(StoreError::Transaction); }
        let result = if MetaTable::init(&mut self.db, CURRENT_VERSION, COMPATIBLE_VERSION) {
            self.create_schema()
        } else {
            Err(StoreError::MetaTable)
        };
        if result.is_err() {
            self.db.rollback_transaction();
            return result;
        }
        self.db.commit_transaction().then_some(()).ok_or(StoreError::Transaction)
    }

    fn migrate(&mut self) -> Result<(), StoreError> {
        if !MetaTable::init(&mut self.db, CURRENT_VERSION, COMPATIBLE_VERSION) {
            return Err(StoreError::MetaTable);
        }
        let compatible_version = MetaTable::compatible_version(&mut self.db);
        if compatible_version > CURRENT_VERSION {
            return Err(StoreError::TooNew { compatible_version });
        }
        let version = MetaTable::version(&mut self.db);
        let migrated = self.migrate_schema(version).ok_or(StoreError::Migration { version })?;
        if migrated < CURRENT_VERSION {
            self.db.close();
            delete_database(&self.path).map_err(StoreError::Recovery)?;
            self.db = Database::new(options(true));
            if !(self.db.open(&self.path) && MetaTable::init(&mut self.db, CURRENT_VERSION, COMPATIBLE_VERSION)) {
                return Err(StoreError::Migration { version });
            }
        }
        Ok(())
    }

    fn migrate_schema(&mut self, version: i32) -> Option<i32> {
        if version != 23 {
            return Some(version);
        }
        if !self.db.begin_transaction() {
            return None;
        }
        let migrated = self.reencrypt_with_domain_hash()
            && MetaTable::set_version(&mut self.db, version + 1)
            && MetaTable::set_compatible_version(&mut self.db, (version + 1).min(COMPATIBLE_VERSION));
        if migrated && self.db.commit_transaction() {
            Some(version + 1)
        } else {
            self.db.rollback_transaction();
            None
        }
    }

    fn reencrypt_with_domain_hash(&mut self) -> bool {
        let Some(crypto) = self.config.crypto.clone() else { return true };
        let select = self.db.unique_statement(SELECT_FOR_V24);
        let update = self.db.unique_statement(UPDATE_FOR_V24);
        if !self.db.is_valid(select) || !self.db.is_valid(update) {
            self.db.finalize(select);
            self.db.finalize(update);
            return false;
        }
        let mut encrypted = BTreeMap::new();
        while self.db.step(select) {
            let row = self.db.row(select);
            let (rowid, domain, encrypted_value, value) = (row[0].int64(), row[1].text(), row[2].text(), row[3].text());
            let decrypted = if encrypted_value.is_empty() && !value.is_empty() {
                Some(value)
            } else {
                crypto.decrypt(&encrypted_value)
            };
            let Some(decrypted) = decrypted else { continue };
            let mut plaintext = cookie_crypto::domain_hash(&domain).to_vec();
            plaintext.extend_from_slice(&decrypted);
            encrypted.insert(rowid, crypto.encrypt(&plaintext));
        }
        self.db.finalize(select);
        let mut ok = true;
        for (rowid, value) in encrypted {
            self.db.reset(update, true);
            self.db.bind(update, 0, &SqlValue::Blob(value));
            self.db.bind(update, 1, &SqlValue::Text(Vec::new()));
            self.db.bind(update, 2, &SqlValue::Integer(rowid));
            if !self.db.run(update) {
                ok = false;
                break;
            }
        }
        self.db.finalize(update);
        ok
    }

    fn create_schema(&mut self) -> Result<(), StoreError> {
        if self.db.does_table_exist(b"cookies") || (self.db.execute(CREATE_TABLE) && self.db.execute(CREATE_INDEX)) {
            Ok(())
        } else {
            Err(StoreError::Schema)
        }
    }

    /// Loads every host's cookies again, for a consumer that lost what [`Self::load`] gave it.
    /// Session cookies are left in the database and, when the store discards them, not returned.
    ///
    /// # Errors
    /// Returns an error if the database cannot be read.
    pub fn reload(&mut self) -> Result<Loaded, StoreError> {
        self.queue_every_host()?;
        self.load()
    }

    fn initialize(&mut self) -> Result<(), StoreError> {
        self.queue_every_host()?;
        if self.config.session_cookies == SessionCookies::Discard {
            self.session_cleanup_failed = !self.db.execute(DELETE_SESSION);
        }
        Ok(())
    }

    fn queue_every_host(&mut self) -> Result<(), StoreError> {
        let select = self.db.unique_statement(SELECT_HOSTS);
        if !self.db.is_valid(select) {
            self.db.finalize(select);
            return Err(StoreError::Statement("SELECT DISTINCT host_key FROM cookies"));
        }
        let mut hosts = Vec::new();
        while self.db.step(select) {
            hosts.push(self.db.row(select)[0].text());
        }
        self.db.finalize(select);
        for host in hosts {
            let key = cookie_key(&host, self.config.registrable_domain);
            self.hosts_to_load.entry(key).or_default().insert(host);
        }
        Ok(())
    }

    pub fn load(&mut self) -> Result<Loaded, StoreError> {
        let mut loaded = Loaded::default();
        if std::mem::take(&mut self.session_cleanup_failed) {
            loaded.problems.push(LoadProblem::SessionCleanupFailed);
        }
        let groups = std::mem::take(&mut self.hosts_to_load);
        for hosts in groups.into_values() {
            self.load_hosts(&hosts, &mut loaded)?;
        }
        Ok(loaded)
    }

    fn load_hosts(&mut self, hosts: &BTreeSet<Vec<u8>>, loaded: &mut Loaded) -> Result<(), StoreError> {
        let sql = match self.config.session_cookies {
            SessionCookies::Restore => SELECT_ALL_FOR_HOST,
            SessionCookies::Discard => SELECT_PERSISTENT_FOR_HOST,
        };
        let select = self.db.unique_statement(sql);
        let delete = self.db.unique_statement(DELETE_HOST);
        if !self.db.is_valid(select) || !self.db.is_valid(delete) {
            self.db.finalize(select);
            self.db.finalize(delete);
            self.reset();
            return Err(StoreError::Statement("the cookie load statements"));
        }
        let mut cookies = Vec::new();
        let mut invalid_partitions = BTreeSet::new();
        let mut ok = true;
        for host in hosts {
            if !ok {
                break;
            }
            self.db.bind(select, 0, &text_value(host));
            while self.db.step(select) {
                let row = read_row(self.db.row(select));
                match row.to_cookie(self.config.crypto.as_ref(), self.config.registrable_domain) {
                    Ok(cookie) => cookies.push(cookie),
                    Err(RowProblem::InvalidPartitionKey) => {
                        invalid_partitions.insert(row.top_frame_site_key);
                    }
                    Err(problem) => {
                        loaded.problems.push(LoadProblem::Row(problem));
                        ok = false;
                    }
                }
            }
            self.db.reset(select, true);
        }
        self.db.finalize(select);
        self.delete_top_frame_site_keys(&invalid_partitions, loaded);
        if ok {
            loaded.cookies.extend(cookies);
        } else {
            for host in hosts {
                self.db.bind(delete, 0, &text_value(host));
                if !self.db.run(delete) {
                    loaded.problems.push(LoadProblem::RecoveryFailed);
                }
                self.db.reset(delete, true);
            }
        }
        self.db.finalize(delete);
        Ok(())
    }

    fn delete_top_frame_site_keys(&mut self, keys: &BTreeSet<Vec<u8>>, loaded: &mut Loaded) {
        if keys.is_empty() {
            return;
        }
        let delete = self.db.unique_statement(DELETE_TOP_FRAME_SITE_KEY);
        if self.db.is_valid(delete) {
            for key in keys {
                self.db.bind(delete, 0, &text_value(key));
                if !self.db.run(delete) {
                    loaded.problems.push(LoadProblem::RecoveryFailed);
                }
                self.db.reset(delete, true);
            }
        }
        self.db.finalize(delete);
    }

    pub fn add(&mut self, cookie: &CanonicalCookie) -> Result<Batch, StoreError> {
        self.batch(Operation::Add, cookie)
    }

    pub fn update_access_time(&mut self, cookie: &CanonicalCookie) -> Result<Batch, StoreError> {
        self.batch(Operation::UpdateAccess, cookie)
    }

    pub fn delete(&mut self, cookie: &CanonicalCookie) -> Result<Batch, StoreError> {
        self.batch(Operation::Delete, cookie)
    }

    /// Applies an ordered batch in one transaction, rolling it back if a statement fails.
    ///
    /// # Errors
    /// Returns an error if other operations are queued or the transaction cannot be applied.
    /// A failed transaction closes this store; reopen it before applying more mutations.
    pub fn apply_atomic(&mut self, mutations: &[CookieMutation<'_>]) -> Result<(), StoreError> {
        if !self.open { return Err(StoreError::Open); }
        if !self.pending.is_empty() { return Err(StoreError::Step("an atomic cookie batch while operations are queued")); }
        if mutations.is_empty() { return Ok(()); }
        let add = self.db.unique_statement(INSERT);
        let update = self.db.unique_statement(UPDATE_ACCESS);
        let delete = self.db.unique_statement(DELETE_COOKIE);
        let statements = [add, update, delete];
        let prepared = statements.iter().all(|id| self.db.is_valid(*id));
        if !prepared || !self.db.begin_transaction() {
            for id in statements { self.db.finalize(id); }
            return Err(if prepared { StoreError::Transaction } else { StoreError::Statement("the atomic cookie statements") });
        }
        let mut failed = false;
        for mutation in mutations {
            let (cookie, operation) = match mutation {
                CookieMutation::Add(cookie) => (*cookie, Operation::Add),
                CookieMutation::Delete(cookie) => (*cookie, Operation::Delete),
                CookieMutation::UpdateAccess(cookie) => (*cookie, Operation::UpdateAccess),
            };
            let row = StoredRow::from_cookie(cookie, self.config.crypto.as_ref());
            let statement = match operation {
                Operation::Add => { self.bind_insert(add, &row); add }
                Operation::Delete => { self.db.reset(delete, true); self.bind_unique_key(delete, 0, &row); delete }
                Operation::UpdateAccess => {
                    self.db.reset(update, true);
                    self.db.bind(update, 0, &SqlValue::Integer(row.last_access_utc));
                    self.bind_unique_key(update, 1, &row);
                    update
                }
            };
            if !self.db.run(statement) { failed = true; break; }
        }
        let committed = if failed { self.db.rollback_transaction(); false } else { self.db.commit_transaction() };
        for id in statements { self.db.finalize(id); }
        if committed { Ok(()) } else {
            self.db.close();
            self.open = false;
            Err(StoreError::Transaction)
        }
    }

    pub fn queued_operations(&self) -> usize {
        self.pending.values().map(Vec::len).sum()
    }

    fn batch(&mut self, operation: Operation, cookie: &CanonicalCookie) -> Result<Batch, StoreError> {
        if !self.open { return Err(StoreError::Open); }
        let queue = self.pending.entry(cookie.strictly_unique_key()).or_default();
        match operation {
            Operation::Delete => queue.clear(),
            Operation::UpdateAccess => {
                if queue.last().is_some_and(|pending| pending.operation == Operation::UpdateAccess) {
                    queue.pop();
                }
            }
            Operation::Add => {}
        }
        queue.push(Pending { operation, cookie: cookie.clone() });
        self.operations += 1;
        match self.operations {
            1 => Ok(Batch::Scheduled),
            COMMIT_BATCH_SIZE => self.commit().map(Batch::Committed),
            _ => Ok(Batch::Queued),
        }
    }

    pub fn flush(&mut self) -> Result<CommitReport, StoreError> {
        self.commit()
    }

    pub fn close(mut self) -> Result<CommitReport, StoreError> {
        let report = self.commit();
        self.db.close();
        self.open = false;
        report
    }

    fn commit(&mut self) -> Result<CommitReport, StoreError> {
        let pending = std::mem::take(&mut self.pending);
        self.operations = 0;
        let mut report = CommitReport::default();
        if !self.open || pending.is_empty() {
            return Ok(report);
        }
        let add = self.db.unique_statement(INSERT);
        let update = self.db.unique_statement(UPDATE_ACCESS);
        let delete = self.db.unique_statement(DELETE_COOKIE);
        let prepared = [add, update, delete].iter().all(|id| self.db.is_valid(*id));
        if !prepared || !self.db.begin_transaction() {
            for id in [add, update, delete] {
                self.db.finalize(id);
            }
            return Err(if prepared { StoreError::Transaction } else { StoreError::Statement("the cookie commit statements") });
        }
        for queue in pending.into_values() {
            for pending in queue {
                let row = StoredRow::from_cookie(&pending.cookie, self.config.crypto.as_ref());
                let (id, problem) = match pending.operation {
                    Operation::Add => {
                        self.bind_insert(add, &row);
                        (add, CommitProblem::Add)
                    }
                    Operation::UpdateAccess => {
                        self.db.reset(update, true);
                        self.db.bind(update, 0, &SqlValue::Integer(row.last_access_utc));
                        self.bind_unique_key(update, 1, &row);
                        (update, CommitProblem::UpdateAccess)
                    }
                    Operation::Delete => {
                        self.db.reset(delete, true);
                        self.bind_unique_key(delete, 0, &row);
                        (delete, CommitProblem::Delete)
                    }
                };
                if self.db.run(id) {
                    report.applied += 1;
                } else {
                    report.problems.push(problem);
                }
            }
        }
        let committed = self.db.commit_transaction();
        for id in [add, update, delete] {
            self.db.finalize(id);
        }
        if committed { Ok(report) } else { Err(StoreError::Transaction) }
    }

    fn bind_insert(&mut self, id: StatementId, row: &StoredRow) {
        self.db.reset(id, true);
        let values = [
            SqlValue::Integer(row.creation_utc),
            text_value(&row.host_key),
            text_value(&row.top_frame_site_key),
            text_value(&row.name),
            text_value(&row.value),
            SqlValue::Blob(row.encrypted_value.clone()),
            text_value(&row.path),
            SqlValue::Integer(row.expires_utc),
            SqlValue::Integer(row.is_secure),
            SqlValue::Integer(row.is_httponly),
            SqlValue::Integer(row.last_access_utc),
            SqlValue::Integer(row.has_expires),
            SqlValue::Integer(row.is_persistent),
            SqlValue::Integer(row.priority),
            SqlValue::Integer(row.samesite),
            SqlValue::Integer(row.source_scheme),
            SqlValue::Integer(row.source_port),
            SqlValue::Integer(row.last_update_utc),
            SqlValue::Integer(row.source_type),
            SqlValue::Integer(row.has_cross_site_ancestor),
        ];
        for (index, value) in values.iter().enumerate() {
            self.db.bind(id, index, value);
        }
    }

    fn bind_unique_key(&mut self, id: StatementId, first: usize, row: &StoredRow) {
        let values = [
            text_value(&row.name),
            text_value(&row.host_key),
            text_value(&row.top_frame_site_key),
            text_value(&row.path),
            SqlValue::Integer(row.source_scheme),
            SqlValue::Integer(row.source_port),
            SqlValue::Integer(row.has_cross_site_ancestor),
        ];
        for (offset, value) in values.iter().enumerate() {
            self.db.bind(id, first + offset, value);
        }
    }

    pub fn stored_rows(&mut self) -> Result<Vec<StoredRow>, StoreError> {
        let select = self.db.unique_statement(SELECT_ROWS);
        if !self.db.is_valid(select) {
            self.db.finalize(select);
            return Err(StoreError::Statement("SELECT ... FROM cookies ORDER BY rowid"));
        }
        let mut rows = Vec::new();
        while self.db.step(select) {
            rows.push(read_row(self.db.row(select)));
        }
        let complete = self.db.succeeded(select);
        self.db.finalize(select);
        if complete { Ok(rows) } else { Err(StoreError::Step("SELECT ... FROM cookies ORDER BY rowid")) }
    }

    pub fn insert_row(&mut self, row: &StoredRow) -> Result<(), StoreError> {
        let insert = self.db.unique_statement(INSERT);
        if !self.db.is_valid(insert) {
            self.db.finalize(insert);
            return Err(StoreError::Statement("INSERT INTO cookies"));
        }
        self.bind_insert(insert, row);
        let inserted = self.db.run(insert);
        self.db.finalize(insert);
        if inserted { Ok(()) } else { Err(StoreError::Step("INSERT INTO cookies")) }
    }
}

impl Drop for CookieStore {
    fn drop(&mut self) {
        if self.open {
            let _best_effort_commit_on_drop = self.commit();
            self.db.close();
        }
    }
}
