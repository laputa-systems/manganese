//! Chromium history and download records for the appliance profile.

mod schema;

use std::fmt;
use std::path::Path;
use std::time::Instant;

use sqlite::database::{Database, DatabaseOptions};
use sqlite::meta_table::MetaTable;
use sqlite::sql_value::SqlValue;
use url_parser::Url;

const VERSION: i32 = 70;
const LINK_TRANSITION: i64 = 805306368;

/// A top-level link visit, with its source document and frame origin.
#[derive(Debug)]
pub struct LinkVisit<'a> {
    /// The canonical URL that was visited.
    pub url: &'a str,
    /// The full URL of the referring top-level document.
    pub top_level_url: &'a str,
    /// The origin URL of the referring frame.
    pub frame_url: &'a str,
    /// The database ID of the referring visit.
    pub from_visit: i64,
    /// Microseconds since 1601-01-01 UTC, as used by Chromium.
    pub visit_time: i64,
}

/// The identity and timestamp of a history visit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Visit {
    /// The visit's database ID.
    pub id: i64,
    /// The referring visit's ID, or zero when absent.
    pub from_visit: i64,
    /// Microseconds since 1601-01-01 UTC.
    pub visit_time: i64,
}

/// The most recent interruption of a file that eventually completed.
#[derive(Debug, Clone, Copy)]
pub enum DownloadInterruption {
    None = 0,
    FileTooShort = 13,
    NetworkFailed = 20,
    ContentLengthMismatch = 38,
    Crash = 50,
}

/// A terminal download whose file has been published in the appliance share.
#[derive(Debug)]
pub struct CompletedDownload<'a> {
    pub guid: &'a str,
    pub path: &'a str,
    /// The original request URL followed by each redirect in order.
    pub urls: &'a [String],
    pub tab_url: &'a str,
    /// The media type the download was handled as.
    pub mime: &'a str,
    /// The media type its response headers declared, empty when they declared none.
    pub original_mime: &'a str,
    pub etag: &'a [u8],
    pub last_modified: &'a [u8],
    pub bytes: i64,
    /// Start time in microseconds since 1601-01-01 UTC.
    pub start_micros: i64,
    /// Completion time in the same clock as the start time.
    pub end_micros: i64,
    pub interruption: DownloadInterruption,
}

/// Why a download ended without publishing its file.
#[derive(Debug, Clone, Copy)]
pub enum DownloadStop {
    UserCanceled,
    /// No download policy kept the file, so it was never judged for danger.
    RefusedByPolicy,
    BrowserShutdown,
    BadServerContent,
}

/// A canceled or interrupted document download.
#[derive(Debug)]
pub struct StoppedDownload<'a> {
    pub guid: &'a str,
    pub target_path: &'a str,
    pub urls: &'a [String],
    pub tab_url: &'a str,
    /// The media type the download was handled as.
    pub mime: &'a str,
    /// The media type its response headers declared, empty when they declared none.
    pub original_mime: &'a str,
    pub etag: &'a [u8],
    pub last_modified: &'a [u8],
    pub total_bytes: i64,
    pub stop: DownloadStop,
    /// Start time in microseconds since 1601-01-01 UTC.
    pub start_micros: i64,
}

/// A failure opening or updating a retained Chromium History database.
#[derive(Debug)]
pub enum Error {
    Open,
    UnsupportedVersion(i32),
    InvalidUrl,
    InvalidVisit,
    InvalidDownload,
    MissingSource,
    CorruptRow,
    Statement(&'static str),
    Transaction,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Open => f.write_str("cannot open the history database"),
            Self::UnsupportedVersion(version) => write!(f, "unsupported history schema version {version}"),
            Self::InvalidUrl => f.write_str("history requires canonical HTTP URLs without credentials"),
            Self::InvalidDownload => f.write_str("invalid download history record"),
            Self::InvalidVisit => f.write_str("invalid history visit"),
            Self::MissingSource => f.write_str("the referring visit does not match the source frame"),
            Self::CorruptRow => f.write_str("the history database contains an invalid row"),
            Self::Statement(operation) => write!(f, "history database failed to {operation}"),
            Self::Transaction => f.write_str("history transaction failed"),
        }
    }
}

impl std::error::Error for Error {}

/// A Chromium History database, opened without migration or destructive recovery.
pub struct HistoryStore {
    db: Database,
}

impl fmt::Debug for HistoryStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HistoryStore").finish_non_exhaustive()
    }
}

impl Drop for HistoryStore {
    fn drop(&mut self) { self.db.close(); }
}

fn text(value: &str) -> SqlValue { SqlValue::Text(value.as_bytes().to_vec()) }
fn integer(value: i64) -> SqlValue { SqlValue::Integer(value) }

fn canonical(input: &str) -> bool {
    Url::parse(input).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https") && url.as_str() == input
            && url.username().is_empty() && url.password().is_none() && url.fragment().is_none()
    })
}

impl HistoryStore {
    /// Opens an existing version-70 History database.
    ///
    /// # Errors
    /// Returns an error if the database cannot open or its schema version is unsupported.
    pub fn open(path: &Path) -> Result<Self, Error> {
        if !path.is_file() { return Err(Error::Open); }
        Self::open_database(path, false, None)
    }

    /// Opens a version-70 profile, initializing the frozen schema in an empty database.
    ///
    /// # Errors
    /// Returns a database error or an unsupported-version error without migrating existing data.
    pub fn open_or_create(path: &Path) -> Result<Self, Error> {
        Self::open_database(path, true, None)
    }

    /// Opens or creates the History store and reads its download GUIDs under the browser's startup deadline.
    pub fn open_with_downloads_until(path: &Path, deadline: Instant) -> Result<(Self, Vec<String>), Error> {
        let mut store = Self::open_database(path, true, Some(deadline))?;
        let downloads = store.download_guids()?;
        store.db.finish_startup();
        Ok((store, downloads))
    }

    fn open_database(path: &Path, create: bool, deadline: Option<Instant>) -> Result<Self, Error> {
        let mut db = Database::new(DatabaseOptions {
            wal_mode: false, exclusive_locking: false, read_only: false, mmap_enabled: true,
            enable_triggers: false, enable_views: false, no_sync: false, page_size: 4096, cache_size: 0,
        });
        db.set_open_deadline(deadline);
        if !db.open(path) { db.close(); return Err(Error::Open); }
        let mut store = Self { db };
        if create && !MetaTable::does_table_exist(&mut store.db) {
            if !store.db.begin_transaction() { return Err(Error::Transaction); }
            let entries = store.query("SELECT name FROM sqlite_master LIMIT 1", &[], "check empty history")?;
            if !entries.is_empty() {
                store.db.rollback_transaction();
                return Err(Error::CorruptRow);
            }
            if !MetaTable::init(&mut store.db, VERSION, 16) || !store.db.execute(schema::CREATE_TABLES_AND_INDICES) {
                store.db.rollback_transaction();
                return Err(Error::Statement("initialize history schema"));
            }
            if !store.db.commit_transaction() { return Err(Error::Transaction); }
        }
        let version = MetaTable::version(&mut store.db);
        if version != VERSION { return Err(Error::UnsupportedVersion(version)); }
        let compatible = MetaTable::compatible_version(&mut store.db);
        if compatible <= 0 { return Err(Error::CorruptRow); }
        if compatible > VERSION { return Err(Error::UnsupportedVersion(compatible)); }
        Ok(store)
    }

    fn query(&mut self, sql: &'static str, params: &[SqlValue], operation: &'static str) -> Result<Vec<Vec<SqlValue>>, Error> {
        let id = self.db.unique_statement(sql.as_bytes());
        if !self.db.is_valid(id) { self.db.finalize(id); return Err(Error::Statement(operation)); }
        for (index, value) in params.iter().enumerate() { self.db.bind(id, index, value); }
        let mut rows = Vec::new();
        while self.db.step(id) { rows.push(self.db.row(id).to_vec()); }
        let success = self.db.succeeded(id);
        self.db.finalize(id);
        if success { Ok(rows) } else { Err(Error::Statement(operation)) }
    }

    fn execute(&mut self, sql: &'static str, params: &[SqlValue], operation: &'static str) -> Result<(), Error> {
        let id = self.db.unique_statement(sql.as_bytes());
        if !self.db.is_valid(id) { self.db.finalize(id); return Err(Error::Statement(operation)); }
        for (index, value) in params.iter().enumerate() { self.db.bind(id, index, value); }
        let success = self.db.run(id);
        self.db.finalize(id);
        if success { Ok(()) } else { Err(Error::Statement(operation)) }
    }

    /// Returns the terminal download IDs that can be addressed after browser restart.
    pub fn download_guids(&mut self) -> Result<Vec<String>, Error> {
        self.query("SELECT guid FROM downloads WHERE id>0 AND id<=4294967295 AND guid!='' AND state IN (1,2,4) AND EXISTS(SELECT 1 FROM downloads_url_chains WHERE downloads_url_chains.id=downloads.id AND chain_index=0)", &[], "read download GUIDs")?
            .into_iter().map(|row| match row.into_iter().next() {
                Some(SqlValue::Text(bytes)) => String::from_utf8(bytes).map_err(|_| Error::CorruptRow),
                _ => Err(Error::CorruptRow),
            }).collect()
    }

    /// Stores a completed file and its redirect chain in one transaction.
    ///
    /// # Errors
    /// Returns an error for missing fields, invalid times, or a database failure.
    pub fn record_download(&mut self, item: &CompletedDownload<'_>) -> Result<(), Error> {
        if item.guid.is_empty() || item.path.is_empty() || item.urls.is_empty() || item.bytes < 0 ||
            item.start_micros <= 0 || item.end_micros < item.start_micros { return Err(Error::InvalidDownload); }
        if !self.db.begin_transaction() { return Err(Error::Transaction); }
        let result = self.insert_download(item);
        if let Err(error) = result {
            self.db.rollback_transaction();
            return Err(error);
        }
        self.db.commit_transaction().then_some(()).ok_or(Error::Transaction)
    }

    /// Stores a stopped document download and its redirect chain atomically.
    ///
    /// # Errors
    /// Returns an error for a missing GUID or URL chain, invalid bytes or time, or a database failure.
    pub fn record_stopped_download(&mut self, item: &StoppedDownload<'_>) -> Result<(), Error> {
        if item.guid.is_empty() || item.urls.is_empty() || item.total_bytes < 0 || item.start_micros <= 0 { return Err(Error::InvalidDownload); }
        // Chromium's history values: state, interrupt reason and danger type.
        let (state, reason, danger) = match item.stop {
            DownloadStop::UserCanceled => (2, 40, 4),
            DownloadStop::RefusedByPolicy => (2, 40, 0),
            DownloadStop::BrowserShutdown => (2, 41, 4),
            DownloadStop::BadServerContent => (4, 33, 4),
        };
        if !self.db.begin_transaction() { return Err(Error::Transaction); }
        let result = self.execute("INSERT INTO downloads(guid,current_path,target_path,start_time,received_bytes,total_bytes,state,danger_type,interrupt_reason,hash,end_time,opened,last_access_time,transient,referrer,site_url,embedder_download_data,tab_url,tab_referrer_url,http_method,by_ext_id,by_ext_name,by_web_app_id,etag,last_modified,mime_type,original_mime_type) VALUES(?1,'',?2,?3,0,?4,?5,?13,?6,X'',0,0,0,0,'','',?7,?8,'','','','','',?9,?10,?11,?12)",
            &[text(item.guid), text(item.target_path), integer(item.start_micros), integer(item.total_bytes), integer(state), integer(reason),
              SqlValue::Text(vec![10, 8, 10, 0, 18, 0, 24, 0, 32, 0]), text(item.tab_url), SqlValue::Text(item.etag.to_vec()),
              SqlValue::Text(item.last_modified.to_vec()), text(item.mime), text(item.original_mime), integer(danger)], "insert stopped download")
            .and_then(|()| self.insert_download_urls(item.urls));
        if let Err(error) = result {
            self.db.rollback_transaction();
            return Err(error);
        }
        if !self.db.commit_transaction() {
            self.db.rollback_transaction();
            return Err(Error::Transaction);
        }
        Ok(())
    }

    fn insert_download(&mut self, item: &CompletedDownload<'_>) -> Result<(), Error> {
        self.execute("INSERT INTO downloads(guid,current_path,target_path,start_time,received_bytes,total_bytes,state,danger_type,interrupt_reason,hash,end_time,opened,last_access_time,transient,referrer,site_url,embedder_download_data,tab_url,tab_referrer_url,http_method,by_ext_id,by_ext_name,by_web_app_id,etag,last_modified,mime_type,original_mime_type) VALUES(?1,?2,?2,?3,?4,?4,1,4,?5,X'',?6,0,0,0,'','','',?7,'','','','','',?8,?9,?10,?11)",
            &[text(item.guid), text(item.path), integer(item.start_micros), integer(item.bytes), integer(item.interruption as i64),
              integer(item.end_micros), text(item.tab_url), SqlValue::Text(item.etag.to_vec()), SqlValue::Text(item.last_modified.to_vec()), text(item.mime), text(item.original_mime)], "insert download")?;
        self.insert_download_urls(item.urls)
    }

    fn insert_download_urls(&mut self, urls: &[String]) -> Result<(), Error> {
        let id = self.db.last_insert_row_id();
        for (index, url) in urls.iter().enumerate() {
            self.execute("INSERT INTO downloads_url_chains(id,chain_index,url) VALUES(?,?,?)",
                &[integer(id), integer(index as i64), text(url)], "insert download URL")?;
        }
        Ok(())
    }

    /// Returns the most recent recorded visit to a canonical URL.
    ///
    /// # Errors
    /// Returns an error for an invalid URL or a database failure.
    pub fn latest_visit(&mut self, url: &str) -> Result<Option<Visit>, Error> {
        if !canonical(url) { return Err(Error::InvalidUrl); }
        let rows = self.query("SELECT visits.id,visits.from_visit,visits.visit_time FROM visits JOIN urls ON visits.url=urls.id WHERE urls.url=? ORDER BY visits.visit_time DESC,visits.id DESC LIMIT 1", &[text(url)], "read visits")?;
        match rows.first().map(Vec::as_slice) {
            None => Ok(None),
            Some([SqlValue::Integer(id), SqlValue::Integer(from_visit), SqlValue::Integer(visit_time)]) => Ok(Some(Visit { id: *id, from_visit: *from_visit, visit_time: *visit_time })),
            _ => Err(Error::CorruptRow),
        }
    }

    /// Checks the exact persisted visited-link row for a URL and its original source URLs.
    ///
    /// # Errors
    /// Returns an error for an invalid URL, a duplicate partition, or a database failure.
    pub fn has_stored_visited_link(&mut self, url: &str, top_level_url: &str, frame_url: &str) -> Result<bool, Error> {
        if ![url, top_level_url, frame_url].into_iter().all(canonical) { return Err(Error::InvalidUrl); }
        let rows = self.query("SELECT visited_links.id FROM visited_links JOIN urls ON visited_links.link_url_id=urls.id WHERE urls.url=? AND visited_links.top_level_url=? AND visited_links.frame_url=? AND visited_links.visit_count>0 LIMIT 2", &[text(url), text(top_level_url), text(frame_url)], "read visited links")?;
        if rows.len() > 1 { return Err(Error::CorruptRow); }
        Ok(!rows.is_empty())
    }

    /// Records a top-level link visit and its visited-link partition atomically.
    /// The source visit must name `top_level_url` and `frame_url` must be its origin.
    /// New-tab-page segment accounting is excluded.
    ///
    /// # Errors
    /// Returns an error for invalid inputs, an incompatible row, or a transaction failure.
    pub fn record_link_visit(&mut self, visit: LinkVisit<'_>) -> Result<Visit, Error> {
        if ![visit.url, visit.top_level_url, visit.frame_url].into_iter().all(canonical) { return Err(Error::InvalidUrl); }
        let source = Url::parse(visit.top_level_url).map_err(|_| Error::InvalidUrl)?;
        let frame_origin = format!("{}/", source.origin().ascii_serialization());
        if frame_origin != visit.frame_url || visit.from_visit <= 0 || visit.visit_time <= 0 { return Err(Error::InvalidVisit); }
        if !self.db.begin_transaction() { return Err(Error::Transaction); }
        let result = self.record_in_transaction(&visit);
        match result {
            Ok(result) if self.db.commit_transaction() => Ok(result),
            Ok(_) => Err(Error::Transaction),
            Err(error) => { self.db.rollback_transaction(); Err(error) }
        }
    }

    fn record_in_transaction(&mut self, visit: &LinkVisit<'_>) -> Result<Visit, Error> {
        let source = self.query("SELECT visits.id FROM visits JOIN urls ON visits.url=urls.id WHERE visits.id=? AND urls.url=?", &[integer(visit.from_visit), text(visit.top_level_url)], "read referring visit")?;
        if source.is_empty() { return Err(Error::MissingSource); }
        let rows = self.query("SELECT id FROM urls WHERE url=? LIMIT 2", &[text(visit.url)], "read URL")?;
        let url_id = match rows.as_slice() {
            [] => {
                self.execute("INSERT INTO urls(url,title,visit_count,typed_count,last_visit_time,hidden) VALUES(?,'',1,0,?,0)", &[text(visit.url), integer(visit.visit_time)], "insert URL")?;
                self.db.last_insert_row_id()
            }
            [row] => match row.as_slice() {
                [SqlValue::Integer(id)] => {
                    self.execute("UPDATE urls SET visit_count=visit_count+1,last_visit_time=MAX(last_visit_time,?),hidden=0 WHERE id=?", &[integer(visit.visit_time), integer(*id)], "update URL")?;
                    *id
                }
                _ => return Err(Error::CorruptRow),
            },
            _ => return Err(Error::CorruptRow),
        };
        let params = [integer(url_id), text(visit.top_level_url), text(visit.frame_url)];
        let rows = self.query("SELECT id FROM visited_links WHERE link_url_id=? AND top_level_url=? AND frame_url=? LIMIT 2", &params, "read visited link")?;
        let partition_id = match rows.as_slice() {
            [] => { self.execute("INSERT INTO visited_links(link_url_id,top_level_url,frame_url,visit_count) VALUES(?,?,?,1)", &params, "insert visited link")?; self.db.last_insert_row_id() }
            [row] => match row.as_slice() {
                [SqlValue::Integer(id)] => { self.execute("UPDATE visited_links SET visit_count=visit_count+1 WHERE id=?", &[integer(*id)], "update visited link")?; *id }
                _ => return Err(Error::CorruptRow),
            },
            _ => return Err(Error::CorruptRow),
        };
        self.execute("INSERT INTO visits(url,visit_time,from_visit,external_referrer_url,transition,segment_id,visit_duration,incremented_omnibox_typed_score,opener_visit,originator_cache_guid,originator_visit_id,originator_from_visit,originator_opener_visit,is_known_to_sync,consider_for_ntp_most_visited,visited_link_id,app_id) VALUES(?,?,?,'',?,0,0,0,0,'',0,0,0,0,0,?,'')", &[integer(url_id), integer(visit.visit_time), integer(visit.from_visit), integer(LINK_TRANSITION), integer(partition_id)], "insert visit")?;
        Ok(Visit { id: self.db.last_insert_row_id(), from_visit: visit.from_visit, visit_time: visit.visit_time })
    }
}
