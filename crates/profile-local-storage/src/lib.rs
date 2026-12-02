mod key_order;
#[doc(inline)]
pub use key_order::KeyOrder;

use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use leveldb::engine::{DB, LdbIterator, ReadOptions, WriteBatch};
use leveldb::ChromiumOptions;

#[derive(Debug)]
pub enum Error {
    Database(leveldb::engine::Status),
    Io(std::io::Error),
    InvalidOrigin,
    InvalidVersion,
    InvalidString,
    DuplicateKey,
    Clock,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Database(error) => Some(error),
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}
impl From<leveldb::engine::Status> for Error {
    fn from(error: leveldb::engine::Status) -> Self { Self::Database(error) }
}
impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self { Self::Io(error) }
}

type Result<T> = std::result::Result<T, Error>;

/// A canonical HTTP or HTTPS first-party origin; partitioned and opaque keys are unsupported.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct StorageKey(String);

impl StorageKey {
    pub fn first_party_origin(origin: &str) -> Result<Self> {
        let url = url::Url::parse(origin).map_err(|_| Error::InvalidOrigin)?;
        let serialized = url.origin().ascii_serialization();
        if !matches!(url.scheme(), "http" | "https") || serialized != origin {
            return Err(Error::InvalidOrigin);
        }
        Ok(Self(serialized))
    }

    fn prefix(&self) -> Vec<u8> {
        let mut prefix = Vec::from(b"_".as_slice());
        prefix.extend_from_slice(self.0.as_bytes());
        prefix.push(0);
        prefix
    }

    fn metadata_key(&self, prefix: &[u8]) -> Vec<u8> {
        let mut key = prefix.to_vec();
        key.extend_from_slice(self.0.as_bytes());
        key
    }
}

/// JavaScript string code units, including unpaired surrogates.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DomString(pub Vec<u16>);

impl From<&str> for DomString {
    fn from(value: &str) -> Self { Self(value.encode_utf16().collect()) }
}

fn encode(value: &DomString) -> Vec<u8> {
    if value.0.iter().all(|unit| *unit <= 0xff) {
        let mut encoded = vec![1];
        encoded.extend(value.0.iter().map(|unit| *unit as u8));
        encoded
    } else {
        let mut encoded = vec![0];
        for unit in &value.0 { encoded.extend_from_slice(&unit.to_le_bytes()); }
        encoded
    }
}

fn decode(value: &[u8]) -> Result<DomString> {
    match value.split_first() {
        Some((1, rest)) => Ok(DomString(rest.iter().map(|byte| u16::from(*byte)).collect())),
        Some((0, rest)) if rest.len() % 2 == 0 => Ok(DomString(rest.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect())),
        _ => Err(Error::InvalidString),
    }
}

/// A change applied within one synchronous storage transaction.
pub enum Change<'a> {
    Set { name: &'a DomString, value: &'a DomString },
    Remove { name: &'a DomString },
}

/// Exclusive owner of the profile database. Each mutation commits synchronously and atomically.
pub struct ProfileStorage { db: DB }

impl ProfileStorage {
    pub fn open(profile: &Path) -> Result<Self> {
        let path = profile.join("Default/Local Storage/leveldb");
        fs::create_dir_all(path.parent().expect("a LevelDB parent"))?;
        let options = ChromiumOptions { create_if_missing: true, ..ChromiumOptions::default() };
        Self::from_database(leveldb::open_db(&path, &options)?)
    }

    /// Starts an independent store for an ephemeral browser profile.
    ///
    /// # Errors
    /// Returns a database error if the in-memory engine cannot initialize.
    pub fn in_memory() -> Result<Self> {
        Self::from_database(DB::open("local-storage", leveldb::engine::in_memory())?)
    }

    fn from_database(mut db: DB) -> Result<Self> {
        match db.get_with_options(b"VERSION", ReadOptions { verify_checksums: true, fill_cache: true })? {
            Some(version) if version.as_ref() != b"1" => return Err(Error::InvalidVersion),
            None => {
                let mut iter = db.new_iter_with_options(ReadOptions { verify_checksums: true, fill_cache: true })?;
                iter.seek_to_first();
                if iter.valid() { return Err(Error::InvalidVersion); }
                iter.status()?;
                drop(iter);
                let mut batch = WriteBatch::default();
                batch.put(b"VERSION", b"1");
                db.write(batch, true)?;
            }
            _ => {}
        }
        Ok(Self { db })
    }

    fn rows(&mut self, area: &StorageKey) -> Result<Vec<(Vec<u8>, DomString, DomString, usize)>> {
        let prefix = area.prefix();
        let mut iter = self.db.new_iter_with_options(ReadOptions { verify_checksums: true, fill_cache: true })?;
        let mut rows = Vec::new();
        let mut names = BTreeSet::new();
        iter.seek(&prefix);
        while iter.valid() {
            let (key, value) = iter.current().expect("valid iterator");
            let Some(name) = key.strip_prefix(prefix.as_slice()) else { break };
            let name = decode(name)?;
            if !names.insert(name.clone()) { return Err(Error::DuplicateKey); }
            rows.push((key.to_vec(), name, decode(&value)?, key.len() - prefix.len() + value.len()));
            iter.advance();
        }
        iter.status()?;
        Ok(rows)
    }

    pub fn entries(&mut self, area: &StorageKey) -> Result<Vec<(DomString, DomString)>> {
        Ok(self.rows(area)?.into_iter().map(|(_, name, value, _)| (name, value)).collect())
    }

    pub fn get(&mut self, area: &StorageKey, name: &DomString) -> Result<Option<DomString>> {
        Ok(self.rows(area)?.into_iter().find_map(|(_, key, value, _)| (key == *name).then_some(value)))
    }

    pub fn set(&mut self, area: &StorageKey, name: &DomString, value: &DomString) -> Result<()> {
        self.apply(area, &[Change::Set { name, value }])
    }

    pub fn remove(&mut self, area: &StorageKey, name: &DomString) -> Result<()> {
        self.apply(area, &[Change::Remove { name }])
    }

    pub fn apply(&mut self, area: &StorageKey, changes: &[Change<'_>]) -> Result<()> {
        let rows = self.rows(area)?;
        let mut items: std::collections::BTreeMap<DomString, (Vec<u8>, usize)> = rows.into_iter()
            .map(|(key, name, _, size)| (name, (key, size))).collect();
        let mut batch = WriteBatch::default();
        let mut changed = false;
        for change in changes {
            let name = match change { Change::Set { name, .. } | Change::Remove { name } => *name };
            if let Some((key, _)) = items.remove(name) { batch.delete(&key); changed = true; }
            if let Change::Set { value, .. } = change {
                let encoded_name = encode(name);
                let encoded_value = encode(value);
                let size = encoded_name.len() + encoded_value.len();
                let mut key = area.prefix();
                key.extend_from_slice(&encoded_name);
                batch.put(&key, &encoded_value);
                items.insert(name.clone(), (key, size));
                changed = true;
            }
        }
        if changed {
            let size = items.values().map(|(_, size)| *size).sum();
            self.commit(area, (!items.is_empty()).then_some(size), batch)?;
        }
        Ok(())
    }

    pub fn clear(&mut self, area: &StorageKey) -> Result<()> {
        let rows = self.rows(area)?;
        if rows.is_empty() { return Ok(()); }
        let mut batch = WriteBatch::default();
        for (key, _, _, _) in rows { batch.delete(&key); }
        self.commit(area, None, batch)
    }

    fn commit(&mut self, area: &StorageKey, size: Option<usize>, mut batch: WriteBatch) -> Result<()> {
        let key = area.metadata_key(b"META:");
        if let Some(size) = size {
            let time = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|_| Error::Clock)?.as_micros();
            let time = u64::try_from(time).map_err(|_| Error::Clock)?.checked_add(11_644_473_600_000_000).ok_or(Error::Clock)?;
            let mut metadata = vec![8];
            varint(time, &mut metadata);
            metadata.push(16);
            varint(size as u64, &mut metadata);
            batch.put(&key, &metadata);
        } else {
            batch.delete(&key);
            batch.delete(&area.metadata_key(b"METAACCESS:"));
        }
        self.db.write(batch, true)?;
        Ok(())
    }

    pub fn close(mut self) -> Result<()> { self.db.close()?; Ok(()) }
}

fn varint(mut value: u64, out: &mut Vec<u8>) {
    while value >= 128 { out.push((value as u8) | 128); value >>= 7; }
    out.push(value as u8);
}
