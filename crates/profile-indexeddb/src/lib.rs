//! A reader and writer for the LevelDB backing store Chromium keeps for one origin's IndexedDB
//! databases, `Default/IndexedDB/<origin>.indexeddb.leveldb`.
//!
//! The store opens a profile the browser wrote, reads its database, object store and index
//! metadata and its records and index rows in the browser's order, and changes records in
//! transactions that commit as one synchronous LevelDB write batch, so the browser reopens the
//! result unchanged. It does not create, rename or delete databases, object stores or indexes,
//! and it declines records with blobs, files or handles. [`Value`] lists the value shapes it
//! reads and writes.
//!
//! ```no_run
//! use std::path::Path;
//!
//! use profile_indexeddb::{BackingStore, Key, Value};
//!
//! # fn main() -> Result<(), profile_indexeddb::StoreError> {
//! let path = Path::new("Default/IndexedDB/https_example.test_0.indexeddb.leveldb");
//! let mut store = BackingStore::open(path, "https_example.test_0@1")?;
//! let Some(database) = store.database("notes")? else { return Ok(()) };
//! let mut transaction = store.transaction(&database);
//! transaction.put("items", Some(Key::String("greeting".into())), &Value::String("hello".into()))?;
//! transaction.commit()?;
//! store.close()?;
//! # Ok(())
//! # }
//! ```

mod backing_store;
pub mod coding;
mod comparator;
mod key;
mod scopes;
mod value;
#[cfg(test)]
mod tests;

#[doc(inline)]
pub use backing_store::{
    BackingStore, ConstraintError, Corruption, DataError, DataFormatVersion, DatabaseMetadata, IndexEntry, IndexMetadata, NO_VERSION,
    ObjectStoreMetadata, Record, StoreError, Transaction, leveldb_options,
};
#[doc(inline)]
pub use comparator::{COMPARATOR_NAME, IdbComparator, compare_encoded_keys, compare_index_keys, compare_keys};
#[doc(inline)]
pub use key::{Key, KeyError, KeyPath};
#[doc(inline)]
pub use value::{BLINK_WIRE_FORMAT_VERSION, V8_WIRE_FORMAT_VERSION, Value, ValueError};
