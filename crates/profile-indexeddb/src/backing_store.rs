use std::cmp::Ordering;
use std::collections::HashMap;
use std::fmt;
use std::path::Path;

use leveldb::engine::{DB, LdbIterator, ReadOptions, Status, WriteBatch};
use leveldb::{ChromiumOptions, Comparator, Compression};

use crate::coding;
use crate::coding::{DatabaseMetadataType, IndexMetadataType, ObjectStoreMetadataType};
use crate::comparator;
use crate::comparator::IdbComparator;
use crate::key;
use crate::key::{Key, KeyError, KeyPath, KeyPathError};
use crate::scopes;
use crate::value::{BLINK_WIRE_FORMAT_VERSION, V8_WIRE_FORMAT_VERSION, Value, ValueError};

pub const NO_VERSION: i64 = -1;
const DEFAULT_VERSION: i64 = 0;
const BLOB_NUMBER_GENERATOR_INITIAL_NUMBER: i64 = 2;
const KEY_GENERATOR_INITIAL_NUMBER: i64 = 1;
const MAX_UNDO_BATCH_KEYS: usize = 1024;
const MAX_UNDO_BATCH_KEY_BYTES: usize = 1 << 20;
const MAX_GENERATOR_VALUE: i64 = 9_007_199_254_740_992;

/// The serialization versions a backing store's values may use, as `DataVersionKey` records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DataFormatVersion {
    pub v8: u32,
    pub blink: u32,
}

impl DataFormatVersion {
    pub const CURRENT: DataFormatVersion = DataFormatVersion { v8: V8_WIRE_FORMAT_VERSION, blink: BLINK_WIRE_FORMAT_VERSION };

    pub fn encode(self) -> i64 {
        (i64::from(self.v8) << 32) | i64::from(self.blink)
    }

    pub fn decode(encoded: i64) -> Option<DataFormatVersion> {
        (encoded >= 0).then_some(DataFormatVersion { v8: (encoded >> 32) as u32, blink: encoded as u32 })
    }

    pub fn is_at_least(self, other: DataFormatVersion) -> bool {
        self.v8 >= other.v8 && self.blink >= other.blink
    }
}

/// The LevelDB options Chromium opens an IndexedDB backing store with.
pub fn leveldb_options() -> ChromiumOptions {
    ChromiumOptions {
        paranoid_checks: true,
        reuse_logs: true,
        compression: Compression::Snappy,
        bloom_filter: true,
        create_if_missing: false,
        error_if_exists: false,
        write_buffer_size: 4 << 20,
        max_open_files: 80,
        comparator: Comparator::Custom(|| Box::new(IdbComparator)),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Corruption {
    ScopesMetadata,
    ScopeMetadata,
    ScopeUndo,
    SchemaVersion,
    DataVersion,
    DatabaseName,
    DatabaseMetadata,
    ObjectStoreMetadata,
    IndexMetadata,
    RecordKey,
    RecordValue,
    IndexRow,
    KeyGenerator,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DataError {
    KeyRequired,
    KeyProvidedForInlineStore,
    NoKeyAtKeyPath,
    InvalidKey,
    InlineKeyGenerationUnsupported,
    MultiEntryArrayKeyPath,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConstraintError {
    KeyExists,
    UniqueIndex(String),
    KeyGeneratorExhausted,
}

#[derive(Debug)]
pub enum StoreError {
    Engine(Status),
    MissingSchemaVersion,
    UnsupportedSchema(i64),
    MissingDataVersion,
    FutureDataFormat(DataFormatVersion),
    UnsupportedScopesVersion(i64),
    UncommittedScope(i64),
    Corrupt(Corruption),
    Key(KeyError),
    Value(ValueError),
    ExternalObjects,
    NoSuchObjectStore(String),
    NoSuchIndex(String),
    Data(DataError),
    Constraint(ConstraintError),
}

impl fmt::Display for StoreError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::Engine(status) => write!(formatter, "LevelDB: {status}"),
            StoreError::MissingSchemaVersion => formatter.write_str("the backing store has no schema version"),
            StoreError::UnsupportedSchema(version) => write!(formatter, "schema version {version} is not supported"),
            StoreError::MissingDataVersion => formatter.write_str("the backing store has no data format version"),
            StoreError::FutureDataFormat(version) => write!(formatter, "the data format {version:?} is newer than this store writes"),
            StoreError::UnsupportedScopesVersion(version) => write!(formatter, "scopes metadata version {version} is not supported"),
            StoreError::UncommittedScope(scope) => write!(formatter, "scope {scope} did not commit and must be reverted first"),
            StoreError::Corrupt(what) => write!(formatter, "corrupt {what:?}"),
            StoreError::Key(error) => write!(formatter, "stored key: {error}"),
            StoreError::Value(error) => write!(formatter, "value: {error}"),
            StoreError::ExternalObjects => formatter.write_str("the record holds blobs, files or handles, which this store declines"),
            StoreError::NoSuchObjectStore(name) => write!(formatter, "no object store {name:?}"),
            StoreError::NoSuchIndex(name) => write!(formatter, "no index {name:?}"),
            StoreError::Data(error) => write!(formatter, "data error: {error:?}"),
            StoreError::Constraint(error) => write!(formatter, "constraint error: {error:?}"),
        }
    }
}

impl std::error::Error for StoreError {}

#[derive(Clone, Debug, PartialEq)]
pub struct IndexMetadata {
    pub id: i64,
    pub name: String,
    pub key_path: KeyPath,
    pub unique: bool,
    pub multi_entry: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ObjectStoreMetadata {
    pub id: i64,
    pub name: String,
    pub key_path: KeyPath,
    pub auto_increment: bool,
    pub max_index_id: i64,
    pub indexes: Vec<IndexMetadata>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DatabaseMetadata {
    pub id: i64,
    pub name: String,
    pub version: i64,
    pub max_object_store_id: i64,
    pub object_stores: Vec<ObjectStoreMetadata>,
}

impl DatabaseMetadata {
    /// # Errors
    ///
    /// Fails when the database has no object store with that name.
    pub fn object_store(&self, name: &str) -> Result<&ObjectStoreMetadata, StoreError> {
        self.object_stores.iter().find(|store| store.name == name).ok_or_else(|| StoreError::NoSuchObjectStore(name.to_string()))
    }
}

impl ObjectStoreMetadata {
    /// # Errors
    ///
    /// Fails when the object store has no index with that name.
    pub fn index(&self, name: &str) -> Result<&IndexMetadata, StoreError> {
        self.indexes.iter().find(|index| index.name == name).ok_or_else(|| StoreError::NoSuchIndex(name.to_string()))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub key: Key,
    pub value: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub struct IndexEntry {
    pub key: Key,
    pub primary_key: Key,
}

type Entries = Vec<(Vec<u8>, Vec<u8>)>;

fn read_options() -> ReadOptions {
    ReadOptions { verify_checksums: true, fill_cache: true }
}

fn int_value(value: i64) -> Vec<u8> {
    let mut encoded = Vec::new();
    coding::encode_int(value, &mut encoded);
    encoded
}

fn decode_int_value(value: &[u8], corruption: Corruption) -> Result<i64, StoreError> {
    let mut slice = value;
    coding::decode_int(&mut slice).ok_or(StoreError::Corrupt(corruption))
}

fn decode_var_int_value(value: &[u8], corruption: Corruption) -> Result<i64, StoreError> {
    let mut slice = value;
    match coding::decode_var_int(&mut slice) {
        Some(decoded) if slice.is_empty() => Ok(decoded),
        _ => Err(StoreError::Corrupt(corruption)),
    }
}

fn decode_string_value(value: &[u8], corruption: Corruption) -> Result<String, StoreError> {
    let mut slice = value;
    coding::decode_string(&mut slice).and_then(|units| coding::decode_utf16(&units)).ok_or(StoreError::Corrupt(corruption))
}

fn decode_bool_value(value: &[u8], corruption: Corruption) -> Result<bool, StoreError> {
    let mut slice = value;
    match coding::decode_bool(&mut slice) {
        Some(decoded) if slice.is_empty() => Ok(decoded),
        _ => Err(StoreError::Corrupt(corruption)),
    }
}

fn split_version(row: &[u8], corruption: Corruption) -> Result<(i64, &[u8]), StoreError> {
    let mut slice = row;
    let version = coding::decode_var_int(&mut slice).ok_or(StoreError::Corrupt(corruption))?;
    Ok((version, slice))
}

/// One origin's IndexedDB backing store: `<origin>.indexeddb.leveldb` in a profile's
/// `IndexedDB` directory.
pub struct BackingStore {
    db: DB,
    origin_identifier: String,
}

impl fmt::Debug for BackingStore {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("BackingStore").field("origin_identifier", &self.origin_identifier).finish_non_exhaustive()
    }
}

impl BackingStore {
    /// Opens an existing backing store the way Chromium's `BackingStore::OpenAndVerify` does for
    /// the stores this crate supports. `origin_identifier` is the storage identifier Chromium
    /// keys database names by, such as `https_example.test_0@1`.
    ///
    /// # Errors
    ///
    /// Fails when LevelDB cannot open the database, when the schema is not version 5, when the
    /// values use a newer data format than this crate writes, and when scope metadata or undo operations are invalid.
    pub fn open(path: &Path, origin_identifier: &str) -> Result<BackingStore, StoreError> {
        let db = leveldb::open_db(path, &leveldb_options()).map_err(StoreError::Engine)?;
        let mut store = BackingStore { db, origin_identifier: origin_identifier.to_string() };
        store.initialize_scopes()?;
        store.initialize_schema()?;
        Ok(store)
    }

    fn get(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>, StoreError> {
        let value = self.db.get_with_options(key, read_options()).map_err(StoreError::Engine)?;
        Ok(value.map(|bytes| bytes.to_vec()))
    }

    fn get_int(&mut self, key: &[u8], corruption: Corruption) -> Result<Option<i64>, StoreError> {
        self.get(key)?.map(|value| decode_int_value(&value, corruption)).transpose()
    }

    fn get_var_int(&mut self, key: &[u8], corruption: Corruption) -> Result<Option<i64>, StoreError> {
        self.get(key)?.map(|value| decode_var_int_value(&value, corruption)).transpose()
    }

    fn scan(&mut self, start: &[u8], stop: &[u8]) -> Result<Entries, StoreError> {
        let mut iter = self.db.new_iter_with_options(read_options()).map_err(StoreError::Engine)?;
        iter.seek(start);
        let mut entries = Vec::new();
        while iter.valid() {
            let (key, value) = iter.current().expect("a valid iterator has an entry");
            if comparator::compare_keys(&key, stop) != Ordering::Less {
                break;
            }
            entries.push((key.to_vec(), value.to_vec()));
            iter.advance();
        }
        iter.status().map_err(StoreError::Engine)?;
        Ok(entries)
    }

    fn scan_prefix(&mut self, prefix: &[u8]) -> Result<Entries, StoreError> {
        let mut iter = self.db.new_iter_with_options(read_options()).map_err(StoreError::Engine)?;
        iter.seek(prefix);
        let mut entries = Vec::new();
        while iter.valid() {
            let (key, value) = iter.current().expect("a valid iterator has an entry");
            if !key.starts_with(prefix) {
                break;
            }
            entries.push((key.to_vec(), value.to_vec()));
            iter.advance();
        }
        iter.status().map_err(StoreError::Engine)?;
        Ok(entries)
    }

    fn initialize_scopes(&mut self) -> Result<(), StoreError> {
        let metadata_key = scopes::metadata_key();
        match self.get(&metadata_key)? {
            None => {
                let mut batch = WriteBatch::default();
                batch.put(&metadata_key, &scopes::encode_metadata(scopes::SUPPORTED_VERSION));
                self.db.write(batch, false).map_err(StoreError::Engine)?;
            }
            Some(value) => {
                let version = scopes::decode_metadata_version(&value).ok_or(StoreError::Corrupt(Corruption::ScopesMetadata))?;
                if version != scopes::SUPPORTED_VERSION {
                    return Err(StoreError::UnsupportedScopesVersion(version));
                }
            }
        }
        for (key, value) in self.scan_prefix(&scopes::scope_metadata_prefix())? {
            let scope = scopes::decode_scope_number(&key).ok_or(StoreError::Corrupt(Corruption::ScopeMetadata))?;
            if scopes::scope_holds_locks(&value).ok_or(StoreError::Corrupt(Corruption::ScopeMetadata))? {
                self.revert_scope(scope, &key)?;
            }
        }
        Ok(())
    }

    fn revert_scope(&mut self, scope: i64, metadata_key: &[u8]) -> Result<(), StoreError> {
        let prefix = scopes::undo_prefix(scope);
        let task_prefix = scopes::tasks_prefix(scope);
        let mut cleanup_prefix = task_prefix.clone();
        cleanup_prefix.push(1);
        let mut iter = self.db.new_iter_with_options(read_options()).map_err(StoreError::Engine)?;
        iter.seek(&task_prefix);
        while iter.valid() {
            let (key, value) = iter.current().expect("a valid iterator has an entry");
            if !key.starts_with(&task_prefix) { break; }
            if scopes::valid_task_key(&key, &prefix) {
                let task = scopes::decode_undo(&value).ok_or(StoreError::Corrupt(Corruption::ScopeUndo))?;
                if let scopes::UndoTask::DeleteRange(begin, end) = &task {
                    let scope_key = coding::scopes_prefix();
                    if comparator::compare_keys(begin, end) != Ordering::Less
                        || (comparator::compare_keys(begin, &scope_key) != Ordering::Greater
                            && comparator::compare_keys(&scope_key, end) == Ordering::Less) {
                        return Err(StoreError::Corrupt(Corruption::ScopeUndo));
                    }
                }
            } else if !scopes::valid_task_key(&key, &cleanup_prefix) {
                return Err(StoreError::Corrupt(Corruption::ScopeUndo));
            }
            iter.advance();
        }
        iter.status().map_err(StoreError::Engine)?;
        drop(iter);

        let mut iter = self.db.new_iter_with_options(read_options()).map_err(StoreError::Engine)?;
        iter.seek(&prefix);
        while iter.valid() {
            let (key, value) = iter.current().expect("a valid iterator has an entry");
            if !key.starts_with(&prefix) { break; }
            let task = scopes::decode_undo(&value).ok_or(StoreError::Corrupt(Corruption::ScopeUndo))?;
            let mut batch = WriteBatch::default();
            match task {
                scopes::UndoTask::Put(key, value) => batch.put(&key, &value),
                scopes::UndoTask::Delete(key) => batch.delete(&key),
                scopes::UndoTask::DeleteRange(begin, end) => self.delete_undo_range(&begin, &end)?,
            }
            batch.delete(&key);
            self.db.write(batch, true).map_err(StoreError::Engine)?;
            iter.advance();
        }
        iter.status().map_err(StoreError::Engine)?;
        drop(iter);
        self.delete_scope_tasks(&task_prefix)?;
        let mut batch = WriteBatch::default();
        batch.delete(metadata_key);
        self.db.write(batch, true).map_err(StoreError::Engine)
    }

    fn delete_undo_range(&mut self, begin: &[u8], end: &[u8]) -> Result<(), StoreError> {
        self.delete_scope_keys(begin, |key| comparator::compare_keys(key, end) == Ordering::Less)
    }

    fn delete_scope_tasks(&mut self, prefix: &[u8]) -> Result<(), StoreError> {
        self.delete_scope_keys(prefix, |key| key.starts_with(prefix))
    }

    fn delete_scope_keys(&mut self, begin: &[u8], includes: impl Fn(&[u8]) -> bool) -> Result<(), StoreError> {
        loop {
            let mut iter = self.db.new_iter_with_options(read_options()).map_err(StoreError::Engine)?;
            iter.seek(begin);
            let mut batch = WriteBatch::default();
            let mut count = 0;
            let mut bytes = 0;
            while iter.valid() {
                let (key, _) = iter.current().expect("a valid iterator has an entry");
                if !includes(&key) { break; }
                if count > 0 && (count == MAX_UNDO_BATCH_KEYS || key.len() > MAX_UNDO_BATCH_KEY_BYTES.saturating_sub(bytes)) { break; }
                batch.delete(&key);
                count += 1;
                bytes += key.len();
                iter.advance();
            }
            iter.status().map_err(StoreError::Engine)?;
            drop(iter);
            if count == 0 { return Ok(()); }
            self.db.write(batch, true).map_err(StoreError::Engine)?;
        }
    }

    fn initialize_schema(&mut self) -> Result<(), StoreError> {
        let schema = self.get_int(&coding::schema_version_key(), Corruption::SchemaVersion)?.ok_or(StoreError::MissingSchemaVersion)?;
        if schema != coding::LATEST_SCHEMA_VERSION {
            return Err(StoreError::UnsupportedSchema(schema));
        }
        let raw = self.get_int(&coding::data_version_key(), Corruption::DataVersion)?.ok_or(StoreError::MissingDataVersion)?;
        let stored = DataFormatVersion::decode(raw).ok_or(StoreError::Corrupt(Corruption::DataVersion))?;
        if !DataFormatVersion::CURRENT.is_at_least(stored) {
            return Err(StoreError::FutureDataFormat(stored));
        }
        if stored != DataFormatVersion::CURRENT {
            let mut batch = WriteBatch::default();
            batch.put(&coding::data_version_key(), &int_value(DataFormatVersion::CURRENT.encode()));
            self.db.write(batch, true).map_err(StoreError::Engine)?;
        }
        Ok(())
    }

    /// The names of the origin's databases that have completed their first version change.
    ///
    /// # Errors
    ///
    /// Fails on a LevelDB read error.
    pub fn database_names(&mut self) -> Result<Vec<String>, StoreError> {
        let start = coding::database_name_key(&self.origin_identifier, "");
        let stop = coding::database_name_stop_key(&self.origin_identifier);
        let mut names = Vec::new();
        for (key, value) in self.scan(&start, &stop)? {
            let Some((_, name)) = coding::decode_database_name_key(&key) else { continue };
            let Ok(database_id) = decode_int_value(&value, Corruption::DatabaseName) else { continue };
            if !coding::is_valid_database_id(database_id) {
                continue;
            }
            let version_key = coding::database_metadata_key(database_id, DatabaseMetadataType::UserVersion);
            let Some(version_value) = self.get(&version_key)? else { continue };
            let Ok(version) = decode_var_int_value(&version_value, Corruption::DatabaseMetadata) else { continue };
            if version != DEFAULT_VERSION {
                names.push(coding::decode_utf16(&name).ok_or(StoreError::Corrupt(Corruption::DatabaseName))?);
            }
        }
        Ok(names)
    }

    /// Reads a database's metadata, its object stores and their indexes.
    ///
    /// # Errors
    ///
    /// Fails on a LevelDB read error and when the metadata does not decode.
    pub fn database(&mut self, name: &str) -> Result<Option<DatabaseMetadata>, StoreError> {
        let name_key = coding::database_name_key(&self.origin_identifier, name);
        let Some(id) = self.get_int(&name_key, Corruption::DatabaseName)? else { return Ok(None) };
        if !coding::is_valid_database_id(id) {
            return Err(StoreError::Corrupt(Corruption::DatabaseName));
        }
        let version = self
            .get_var_int(&coding::database_metadata_key(id, DatabaseMetadataType::UserVersion), Corruption::DatabaseMetadata)?
            .ok_or(StoreError::Corrupt(Corruption::DatabaseMetadata))?;
        let version = if version == DEFAULT_VERSION { NO_VERSION } else { version };
        let max_object_store_id =
            self.get_int(&coding::database_metadata_key(id, DatabaseMetadataType::MaxObjectStoreId), Corruption::DatabaseMetadata)?.unwrap_or(0);
        if max_object_store_id < 0 {
            return Err(StoreError::Corrupt(Corruption::DatabaseMetadata));
        }
        let blob_number_key = coding::database_metadata_key(id, DatabaseMetadataType::BlobKeyGeneratorCurrentNumber);
        if self.get_var_int(&blob_number_key, Corruption::DatabaseMetadata)?.is_some_and(|number| number < BLOB_NUMBER_GENERATOR_INITIAL_NUMBER) {
            return Err(StoreError::Corrupt(Corruption::DatabaseMetadata));
        }
        let object_stores = self.read_object_stores(id)?;
        Ok(Some(DatabaseMetadata { id, name: name.to_string(), version, max_object_store_id, object_stores }))
    }

    fn read_object_stores(&mut self, database_id: i64) -> Result<Vec<ObjectStoreMetadata>, StoreError> {
        let start = coding::object_store_metadata_key(database_id, 1, 0);
        let stop = coding::object_store_metadata_key(database_id, i64::MAX, u8::MAX);
        let entries = self.scan(&start, &stop)?;
        let metadata_key = |position: usize| entries.get(position).and_then(|(key, _)| coding::decode_object_store_metadata_key(key));
        let mut stores = Vec::new();
        let mut position = 0;
        while position < entries.len() {
            let Some((id, ObjectStoreMetadataType::NAME_BYTE)) = metadata_key(position) else {
                position += 1;
                continue;
            };
            let is_next = |position: usize, expected: ObjectStoreMetadataType| metadata_key(position) == Some((id, expected as u8));
            let name = decode_string_value(&entries[position].1, Corruption::ObjectStoreMetadata)?;
            let sequence = [
                ObjectStoreMetadataType::KeyPath,
                ObjectStoreMetadataType::AutoIncrement,
                ObjectStoreMetadataType::Evictable,
                ObjectStoreMetadataType::LastVersion,
                ObjectStoreMetadataType::MaxIndexId,
            ];
            if !sequence.iter().enumerate().all(|(offset, expected)| is_next(position + 1 + offset, *expected)) {
                break;
            }
            let mut key_path_bytes = entries[position + 1].1.as_slice();
            let mut key_path = coding::decode_key_path(&mut key_path_bytes).ok_or(StoreError::Corrupt(Corruption::ObjectStoreMetadata))?;
            let auto_increment = decode_bool_value(&entries[position + 2].1, Corruption::ObjectStoreMetadata)?;
            let max_index_id = decode_int_value(&entries[position + 5].1, Corruption::ObjectStoreMetadata)?;
            position += 6;
            if is_next(position, ObjectStoreMetadataType::HasKeyPath) {
                let mut slice = entries[position].1.as_slice();
                let has_key_path = coding::decode_bool(&mut slice).ok_or(StoreError::Corrupt(Corruption::ObjectStoreMetadata))?;
                if !has_key_path && matches!(&key_path, KeyPath::String(path) if !path.is_empty()) {
                    break;
                }
                if !has_key_path {
                    key_path = KeyPath::None;
                }
                position += 1;
            }
            if is_next(position, ObjectStoreMetadataType::KeyGeneratorCurrentNumber) {
                let number = decode_int_value(&entries[position].1, Corruption::ObjectStoreMetadata)?;
                if number < KEY_GENERATOR_INITIAL_NUMBER {
                    return Err(StoreError::Corrupt(Corruption::KeyGenerator));
                }
                position += 1;
            }
            let indexes = self.read_indexes(database_id, id)?;
            stores.push(ObjectStoreMetadata { id, name, key_path, auto_increment, max_index_id, indexes });
        }
        Ok(stores)
    }

    fn read_indexes(&mut self, database_id: i64, object_store_id: i64) -> Result<Vec<IndexMetadata>, StoreError> {
        let start = coding::index_metadata_key(database_id, object_store_id, 0, 0);
        let stop = coding::index_metadata_key(database_id, object_store_id + 1, 0, 0);
        let entries = self.scan(&start, &stop)?;
        let metadata_key = |position: usize| entries.get(position).and_then(|(key, _)| coding::decode_index_metadata_key(key));
        let mut indexes = Vec::new();
        let mut position = 0;
        while position < entries.len() {
            let Some((_, id, IndexMetadataType::NAME_BYTE)) = metadata_key(position) else {
                position += 1;
                continue;
            };
            let is_next = |position: usize, expected: IndexMetadataType| metadata_key(position).is_some_and(|(_, index, kind)| index == id && kind == expected as u8);
            let name = decode_string_value(&entries[position].1, Corruption::IndexMetadata)?;
            if !is_next(position + 1, IndexMetadataType::Unique) || !is_next(position + 2, IndexMetadataType::KeyPath) {
                break;
            }
            let unique = decode_bool_value(&entries[position + 1].1, Corruption::IndexMetadata)?;
            let mut key_path_bytes = entries[position + 2].1.as_slice();
            let key_path = coding::decode_key_path(&mut key_path_bytes).ok_or(StoreError::Corrupt(Corruption::IndexMetadata))?;
            position += 3;
            let mut multi_entry = false;
            if is_next(position, IndexMetadataType::MultiEntry) {
                multi_entry = decode_bool_value(&entries[position].1, Corruption::IndexMetadata)?;
                position += 1;
            }
            indexes.push(IndexMetadata { id, name, key_path, unique, multi_entry });
        }
        Ok(indexes)
    }

    fn decode_record(&mut self, database_id: i64, object_store_id: i64, encoded_key: &[u8], row: &[u8]) -> Result<Value, StoreError> {
        if self.get(&coding::blob_entry_key(database_id, object_store_id, encoded_key))?.is_some() {
            return Err(StoreError::ExternalObjects);
        }
        let (_, bits) = split_version(row, Corruption::RecordValue)?;
        Value::decode(bits).map_err(StoreError::Value)
    }

    /// Reads an object store's records in key order, as a cursor over the whole store does.
    ///
    /// # Errors
    ///
    /// Fails on a LevelDB read error, on keys and values that do not decode, and on records that
    /// hold external objects.
    pub fn records(&mut self, database: &DatabaseMetadata, store: &str) -> Result<Vec<Record>, StoreError> {
        let store = database.object_store(store)?;
        let start = coding::object_store_data_key(database.id, store.id, &coding::min_encoded_key());
        let stop = coding::object_store_data_key(database.id, store.id, &coding::max_encoded_key());
        let mut records = Vec::new();
        for (key, row) in self.scan(&start, &stop)? {
            let (_, encoded_key) =
                coding::decode_record_key(&key, coding::OBJECT_STORE_DATA_INDEX_ID).ok_or(StoreError::Corrupt(Corruption::RecordKey))?;
            let user_key = Key::decode_exact(encoded_key).map_err(StoreError::Key)?;
            let value = self.decode_record(database.id, store.id, encoded_key, &row)?;
            records.push(Record { key: user_key, value });
        }
        Ok(records)
    }

    /// Reads an index's live entries in index order, skipping the stale rows an overwrite or a
    /// delete leaves behind, as an index key cursor does.
    ///
    /// # Errors
    ///
    /// Fails on a LevelDB read error and on index rows that do not decode.
    pub fn index_entries(&mut self, database: &DatabaseMetadata, store: &str, index: &str) -> Result<Vec<IndexEntry>, StoreError> {
        let store = database.object_store(store)?;
        let index = store.index(index)?;
        let (min, max) = (coding::min_encoded_key(), coding::max_encoded_key());
        let start = coding::index_data_key(database.id, store.id, index.id, &min, &min, 0);
        let stop = coding::index_data_key(database.id, store.id, index.id, &max, &max, i64::MAX);
        let mut entries = Vec::new();
        for (key, row) in self.scan(&start, &stop)? {
            let decoded = coding::decode_index_data_key(&key).ok_or(StoreError::Corrupt(Corruption::IndexRow))?;
            let index_key = Key::decode_exact(decoded.encoded_user_key).map_err(StoreError::Key)?;
            let (version, mut encoded_primary_key) = split_version(&row, Corruption::IndexRow)?;
            let primary_bytes = encoded_primary_key;
            let primary_key = Key::decode(&mut encoded_primary_key).map_err(StoreError::Key)?;
            if !encoded_primary_key.is_empty() {
                return Err(StoreError::Corrupt(Corruption::IndexRow));
            }
            let Some(data) = self.get(&coding::object_store_data_key(database.id, store.id, primary_bytes))? else { continue };
            let (data_version, _) = split_version(&data, Corruption::RecordValue)?;
            if data_version == version {
                entries.push(IndexEntry { key: index_key, primary_key });
            }
        }
        Ok(entries)
    }

    /// Starts a read-write transaction over one database. Its writes reach LevelDB as one
    /// synchronous write batch when [`Transaction::commit`] runs; dropping it aborts.
    pub fn transaction<'store>(&'store mut self, database: &DatabaseMetadata) -> Transaction<'store> {
        Transaction { store: self, database: database.clone(), writes: Vec::new(), pending: HashMap::new() }
    }

    /// Runs the compactions LevelDB has scheduled.
    pub fn flush(&mut self) {
        self.db.flush_background_work();
    }

    /// Compacts the whole database into sorted tables, as Chromium's compaction task does.
    ///
    /// # Errors
    ///
    /// Fails when LevelDB cannot write the tables.
    pub fn compact(&mut self) -> Result<(), StoreError> {
        self.db.compact_key_range(None, None).map_err(StoreError::Engine)
    }

    /// # Errors
    ///
    /// Fails when LevelDB cannot close the database cleanly.
    pub fn close(mut self) -> Result<(), StoreError> {
        self.db.flush_background_work();
        self.db.close().map_err(StoreError::Engine)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PutMode {
    Overwrite,
    AddOnly,
}

/// A read-write IndexedDB transaction whose reads see its own uncommitted writes.
pub struct Transaction<'store> {
    store: &'store mut BackingStore,
    database: DatabaseMetadata,
    writes: Vec<(Vec<u8>, Option<Vec<u8>>)>,
    pending: HashMap<Vec<u8>, Option<Vec<u8>>>,
}

impl fmt::Debug for Transaction<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Transaction").field("database", &self.database.name).field("writes", &self.writes.len()).finish_non_exhaustive()
    }
}

impl Transaction<'_> {
    fn read(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>, StoreError> {
        match self.pending.get(key) {
            Some(value) => Ok(value.clone()),
            None => self.store.get(key),
        }
    }

    fn write(&mut self, key: Vec<u8>, value: Option<Vec<u8>>) {
        self.pending.insert(key.clone(), value.clone());
        self.writes.push((key, value));
    }

    fn read_int(&mut self, key: &[u8], corruption: Corruption) -> Result<Option<i64>, StoreError> {
        self.read(key)?.map(|value| decode_int_value(&value, corruption)).transpose()
    }

    /// # Errors
    ///
    /// Fails as [`BackingStore::records`] does for one record.
    pub fn get(&mut self, store: &str, key: &Key) -> Result<Option<Value>, StoreError> {
        let store_id = self.database.object_store(store)?.id;
        let encoded_key = key.encode();
        let Some(row) = self.read(&coding::object_store_data_key(self.database.id, store_id, &encoded_key))? else { return Ok(None) };
        if self.read(&coding::blob_entry_key(self.database.id, store_id, &encoded_key))?.is_some() {
            return Err(StoreError::ExternalObjects);
        }
        let (_, bits) = split_version(&row, Corruption::RecordValue)?;
        Value::decode(bits).map(Some).map_err(StoreError::Value)
    }

    /// Stores a record, replacing any record with the same key, as `IDBObjectStore.put` does.
    /// `key` is the out-of-line key; it must be `None` for a store with a key path, and may be
    /// `None` for a store with a key generator.
    ///
    /// # Errors
    ///
    /// Fails with [`StoreError::Data`] when no valid key results, with [`StoreError::Constraint`]
    /// when a unique index already maps an index key to another record or the key generator is
    /// exhausted, and with [`StoreError::ExternalObjects`] when it would replace a record that
    /// holds blobs.
    pub fn put(&mut self, store: &str, key: Option<Key>, value: &Value) -> Result<Key, StoreError> {
        self.store_record(store, key, value, PutMode::Overwrite)
    }

    /// Stores a record that must not exist yet, as `IDBObjectStore.add` does.
    ///
    /// # Errors
    ///
    /// As [`Transaction::put`], and [`ConstraintError::KeyExists`] when the key is taken.
    pub fn add(&mut self, store: &str, key: Option<Key>, value: &Value) -> Result<Key, StoreError> {
        self.store_record(store, key, value, PutMode::AddOnly)
    }

    /// Deletes the record with `key`, leaving its index rows to go stale as Chromium does.
    /// Returns whether a record existed.
    ///
    /// # Errors
    ///
    /// Fails on a LevelDB read error and for a record that holds external objects.
    pub fn delete(&mut self, store: &str, key: &Key) -> Result<bool, StoreError> {
        let store_id = self.database.object_store(store)?.id;
        let encoded_key = key.encode();
        let data_key = coding::object_store_data_key(self.database.id, store_id, &encoded_key);
        if self.read(&data_key)?.is_none() {
            return Ok(false);
        }
        if self.read(&coding::blob_entry_key(self.database.id, store_id, &encoded_key))?.is_some() {
            return Err(StoreError::ExternalObjects);
        }
        self.write(data_key, None);
        self.write(coding::exists_entry_key(self.database.id, store_id, &encoded_key), None);
        Ok(true)
    }

    /// Writes every change as one synchronous LevelDB write batch.
    ///
    /// # Errors
    ///
    /// Fails when LevelDB cannot write the batch; nothing is then committed.
    pub fn commit(self) -> Result<(), StoreError> {
        if self.writes.is_empty() {
            return Ok(());
        }
        let mut batch = WriteBatch::default();
        for (key, value) in &self.writes {
            match value {
                Some(value) => batch.put(key, value),
                None => batch.delete(key),
            }
        }
        self.store.db.write(batch, true).map_err(StoreError::Engine)
    }

    fn primary_key(&mut self, store: &ObjectStoreMetadata, key: Option<Key>, value: &Value) -> Result<(Key, bool), StoreError> {
        match (&store.key_path, key) {
            (KeyPath::None, Some(key)) => Ok((key, false)),
            (KeyPath::None, None) if store.auto_increment => Ok((self.generate_key(store.id)?, true)),
            (KeyPath::None, None) => Err(StoreError::Data(DataError::KeyRequired)),
            (_, Some(_)) => Err(StoreError::Data(DataError::KeyProvidedForInlineStore)),
            (key_path, None) => match key::key_from_key_path(value, key_path) {
                Some(key) => Ok((key, false)),
                None if store.auto_increment => Err(StoreError::Data(DataError::InlineKeyGenerationUnsupported)),
                None => Err(StoreError::Data(DataError::NoKeyAtKeyPath)),
            },
        }
    }

    fn store_record(&mut self, store_name: &str, key: Option<Key>, value: &Value, mode: PutMode) -> Result<Key, StoreError> {
        let store = self.database.object_store(store_name)?.clone();
        let database_id = self.database.id;
        let (key, generated) = self.primary_key(&store, key, value)?;
        if !is_valid_key(&key) {
            return Err(StoreError::Data(DataError::InvalidKey));
        }
        let encoded_key = key.encode();
        let data_key = coding::object_store_data_key(database_id, store.id, &encoded_key);
        let existing = self.read(&data_key)?;
        if mode == PutMode::AddOnly && existing.is_some() {
            return Err(StoreError::Constraint(ConstraintError::KeyExists));
        }
        if self.read(&coding::blob_entry_key(database_id, store.id, &encoded_key))?.is_some() {
            return Err(StoreError::ExternalObjects);
        }
        let mut index_rows = Vec::new();
        for index in &store.indexes {
            let keys = key::index_keys(value, &index.key_path, index.multi_entry).map_err(|error| match error {
                KeyPathError::ArrayPathUnsupported => StoreError::Data(DataError::MultiEntryArrayKeyPath),
            })?;
            for index_key in keys {
                if !is_valid_key(&index_key) {
                    continue;
                }
                let encoded_index_key = index_key.encode();
                if index.unique && !self.unique_key_allowed(store.id, index.id, &encoded_index_key, &key)? {
                    return Err(StoreError::Constraint(ConstraintError::UniqueIndex(index.name.clone())));
                }
                index_rows.push((index.id, encoded_index_key));
            }
        }
        let bits = value.encode().map_err(StoreError::Value)?;
        let version = self.new_version_number(store.id)?;
        let mut row = Vec::new();
        coding::encode_var_int(version, &mut row);
        row.extend_from_slice(&bits);
        self.write(data_key, Some(row));
        self.write(coding::exists_entry_key(database_id, store.id, &encoded_key), Some(int_value(version)));
        for (index_id, encoded_index_key) in index_rows {
            let mut index_value = Vec::new();
            coding::encode_var_int(version, &mut index_value);
            index_value.extend_from_slice(&encoded_key);
            self.write(coding::index_data_key(database_id, store.id, index_id, &encoded_index_key, &encoded_key, 0), Some(index_value));
        }
        if let (true, Key::Number(number)) = (store.auto_increment, &key) {
            let new_max = 1i64.saturating_add(number.min(MAX_GENERATOR_VALUE as f64).floor() as i64);
            self.maybe_update_key_generator(store.id, new_max, generated)?;
        }
        Ok(key)
    }

    fn new_version_number(&mut self, store_id: i64) -> Result<i64, StoreError> {
        let key = coding::object_store_metadata_key(self.database.id, store_id, ObjectStoreMetadataType::LastVersion as u8);
        let last = self.read_int(&key, Corruption::ObjectStoreMetadata)?.unwrap_or(0);
        if last < 0 {
            return Err(StoreError::Corrupt(Corruption::ObjectStoreMetadata));
        }
        let version = last + 1;
        self.write(key, Some(int_value(version)));
        Ok(version)
    }

    fn key_generator_current_number(&mut self, store_id: i64) -> Result<i64, StoreError> {
        let key = coding::object_store_metadata_key(self.database.id, store_id, ObjectStoreMetadataType::KeyGeneratorCurrentNumber as u8);
        if let Some(value) = self.read(&key)?.filter(|value| !value.is_empty()) {
            return decode_int_value(&value, Corruption::KeyGenerator);
        }
        let start = coding::object_store_data_key(self.database.id, store_id, &coding::min_encoded_key());
        let stop = coding::object_store_data_key(self.database.id, store_id, &coding::max_encoded_key());
        let mut data_keys = Vec::new();
        for (key, _) in self.store.scan(&start, &stop)? {
            if !matches!(self.pending.get(&key), Some(None)) {
                data_keys.push(key);
            }
        }
        for (key, value) in &self.pending {
            let in_range = comparator::compare_keys(key, &start) == Ordering::Greater && comparator::compare_keys(key, &stop) == Ordering::Less;
            if value.is_some() && in_range {
                data_keys.push(key.clone());
            }
        }
        let mut max_numeric_key = 0i64;
        for data_key in data_keys {
            let (_, encoded_key) =
                coding::decode_record_key(&data_key, coding::OBJECT_STORE_DATA_INDEX_ID).ok_or(StoreError::Corrupt(Corruption::RecordKey))?;
            if let Ok(Key::Number(number)) = Key::decode_exact(encoded_key) {
                max_numeric_key = max_numeric_key.max(number as i64);
            }
        }
        Ok(max_numeric_key + 1)
    }

    fn generate_key(&mut self, store_id: i64) -> Result<Key, StoreError> {
        let current = self.key_generator_current_number(store_id)?;
        if !(0..=MAX_GENERATOR_VALUE).contains(&current) {
            return Err(StoreError::Constraint(ConstraintError::KeyGeneratorExhausted));
        }
        Ok(Key::Number(current as f64))
    }

    fn maybe_update_key_generator(&mut self, store_id: i64, new_number: i64, generated: bool) -> Result<(), StoreError> {
        if !generated && new_number <= self.key_generator_current_number(store_id)? {
            return Ok(());
        }
        let key = coding::object_store_metadata_key(self.database.id, store_id, ObjectStoreMetadataType::KeyGeneratorCurrentNumber as u8);
        self.write(key, Some(int_value(new_number)));
        Ok(())
    }

    fn unique_key_allowed(&mut self, store_id: i64, index_id: i64, encoded_index_key: &[u8], primary_key: &Key) -> Result<bool, StoreError> {
        let database_id = self.database.id;
        let seek = coding::index_data_key(database_id, store_id, index_id, encoded_index_key, &coding::min_encoded_key(), 0);
        let stop = coding::index_data_key(database_id, store_id, index_id, encoded_index_key, &coding::max_encoded_key(), i64::MAX);
        let mut candidates: Entries = self.store.scan(&seek, &stop)?;
        candidates.retain(|(key, _)| !self.pending.contains_key(key));
        for (key, value) in &self.pending {
            let in_range = comparator::compare_keys(key, &seek) != Ordering::Less && comparator::compare_keys(key, &stop) == Ordering::Less;
            if let (Some(value), true) = (value, in_range) {
                candidates.push((key.clone(), value.clone()));
            }
        }
        candidates.sort_by(|(a, _), (b, _)| comparator::compare_keys(a, b));
        for (key, value) in candidates {
            if comparator::compare_index_keys(&key, &seek) != Ordering::Equal {
                continue;
            }
            let (version, encoded_primary_key) = split_version(&value, Corruption::IndexRow)?;
            if encoded_primary_key.is_empty() {
                return Err(StoreError::Corrupt(Corruption::IndexRow));
            }
            let exists_key = coding::exists_entry_key(database_id, store_id, encoded_primary_key);
            let exists = match self.read(&exists_key)? {
                Some(stored) => decode_int_value(&stored, Corruption::IndexRow)? == version,
                None => false,
            };
            if !exists {
                self.write(key, None);
                continue;
            }
            let found = Key::decode_exact(encoded_primary_key).map_err(StoreError::Key)?;
            return Ok(found.compare(primary_key) == Ordering::Equal);
        }
        Ok(true)
    }
}

fn is_valid_key(key: &Key) -> bool {
    match key {
        Key::Number(number) | Key::Date(number) => !number.is_nan(),
        Key::String(_) | Key::Binary(_) => true,
        Key::Array(items) => items.iter().all(is_valid_key),
    }
}
