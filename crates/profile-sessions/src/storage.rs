use std::io;
use std::path::Path;

use leveldb::engine::{DB, LdbIterator, ReadOptions, WriteBatch};
use leveldb::{ChromiumOptions, open_db};

fn database_error(error: leveldb::engine::Status) -> io::Error { io::Error::other(error.to_string()) }
fn invalid() -> io::Error { io::Error::new(io::ErrorKind::InvalidData, "invalid Chromium session storage") }
fn options() -> ReadOptions { ReadOptions { verify_checksums: true, fill_cache: true } }
fn metadata_key(namespace: &str, origin: &str) -> Vec<u8> { format!("namespace-{namespace}-{origin}/").into_bytes() }
fn map_prefix(id: u64) -> Vec<u8> { format!("map-{id}-").into_bytes() }
fn encode_name(name: &[u16]) -> Vec<u8> { String::from_utf16_lossy(name).into_bytes() }
fn encode_value(value: &[u16]) -> Vec<u8> { value.iter().flat_map(|unit| unit.to_le_bytes()).collect() }
fn decode_value(value: &[u8]) -> io::Result<Vec<u16>> {
    if value.len() % 2 != 0 { return Err(invalid()); }
    Ok(value.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect())
}

/// A profile's Chromium session-storage database.
pub struct SessionStorage { db: DB }

impl SessionStorage {
    /// Opens the profile database, creating it when necessary.
    ///
    /// # Errors
    /// Returns an error for incompatible metadata or an unavailable database.
    pub fn open(profile: &Path) -> io::Result<Self> {
        let path = profile.join("Default/Session Storage");
        std::fs::create_dir_all(path.parent().ok_or_else(invalid)?)?;
        let config = ChromiumOptions { create_if_missing: true, ..ChromiumOptions::default() };
        let mut db = open_db(&path, &config).map_err(database_error)?;
        match db.get_with_options(b"version", options()).map_err(database_error)? {
            Some(value) if value.as_ref() == b"1" => {}
            Some(_) => return Err(invalid()),
            None => {
                let mut iter = db.new_iter_with_options(options()).map_err(database_error)?;
                iter.seek_to_first();
                if iter.valid() { return Err(invalid()); }
                iter.status().map_err(database_error)?;
                drop(iter);
                let mut batch = WriteBatch::default();
                batch.put(b"version", b"1");
                db.write(batch, true).map_err(database_error)?;
            }
        }
        Ok(Self { db })
    }

    fn entries_with_prefix(&mut self, prefix: &[u8]) -> io::Result<Vec<(Vec<u8>, Vec<u8>)>> {
        let mut iter = self.db.new_iter_with_options(options()).map_err(database_error)?;
        iter.seek(prefix);
        let mut entries = Vec::new();
        while iter.valid() {
            let (key, value) = iter.current().ok_or_else(invalid)?;
            if !key.starts_with(prefix) { break; }
            entries.push((key.to_vec(), value.to_vec()));
            iter.advance();
        }
        iter.status().map_err(database_error)?;
        Ok(entries)
    }

    fn map_id(&mut self, namespace: &str, origin: &str) -> io::Result<Option<u64>> {
        if !crate::valid_namespace(namespace) { return Err(invalid()); }
        self.db.get_with_options(&metadata_key(namespace, origin), options()).map_err(database_error)?
            .map(|value| std::str::from_utf8(&value).map_err(|_| invalid())?.parse().map_err(|_| invalid())).transpose()
    }

    /// Returns the stored UTF-16 names and values for one namespace and origin.
    ///
    /// # Errors
    /// Rejects malformed map IDs and string encodings.
    pub fn entries(&mut self, namespace: &str, origin: &str) -> io::Result<Vec<(Vec<u16>, Vec<u16>)>> {
        let Some(id) = self.map_id(namespace, origin)? else { return Ok(Vec::new()); };
        let prefix = map_prefix(id);
        self.entries_with_prefix(&prefix)?.into_iter().map(|(key, value)| {
            let name = std::str::from_utf8(&key[prefix.len()..]).map_err(|_| invalid())?.encode_utf16().collect();
            Ok((name, decode_value(&value)?))
        }).collect()
    }

    /// Applies one mutation atomically, isolating namespaces that share a map.
    /// Unpaired surrogates in names become replacement characters, as in Chromium.
    ///
    /// # Errors
    /// Returns an error if the existing database cannot be decoded or updated.
    pub fn set(&mut self, namespace: &str, origin: &str, name: &[u16], value: Option<&[u16]>) -> io::Result<()> {
        let metadata = metadata_key(namespace, origin);
        let existing = self.map_id(namespace, origin)?;
        if existing.is_none() && value.is_none() { return Ok(()); }
        let references = self.entries_with_prefix(b"namespace-")?;
        let shared = existing.is_some_and(|id| references.iter().filter(|(_, value)| value.as_slice() == id.to_string().as_bytes()).count() > 1);
        let mut batch = WriteBatch::default();
        let id = if let Some(id) = existing.filter(|_| !shared) { id } else {
            let mut next = 0_u64;
            for (_, value) in &references {
                let id: u64 = std::str::from_utf8(value).map_err(|_| invalid())?.parse().map_err(|_| invalid())?;
                next = next.max(id.checked_add(1).ok_or_else(invalid)?);
            }
            for (key, _) in self.entries_with_prefix(b"map-")? {
                let suffix = key.strip_prefix(b"map-").ok_or_else(invalid)?;
                let end = suffix.iter().position(|byte| *byte == b'-').ok_or_else(invalid)?;
                let id: u64 = std::str::from_utf8(&suffix[..end]).map_err(|_| invalid())?.parse().map_err(|_| invalid())?;
                next = next.max(id.checked_add(1).ok_or_else(invalid)?);
            }
            batch.put(&metadata, next.to_string().as_bytes());
            if let Some(old) = existing {
                let old_prefix = map_prefix(old);
                let new_prefix = map_prefix(next);
                for (key, value) in self.entries_with_prefix(&old_prefix)? {
                    let mut destination = new_prefix.clone();
                    destination.extend_from_slice(&key[old_prefix.len()..]);
                    batch.put(&destination, &value);
                }
            }
            next
        };
        let mut key = map_prefix(id);
        key.extend_from_slice(&encode_name(name));
        if let Some(value) = value { batch.put(&key, &encode_value(value)); } else { batch.delete(&key); }
        self.db.write(batch, true).map_err(database_error)
    }

    /// Removes all storage belonging to a closed tab.
    ///
    /// # Errors
    /// Returns an error if namespace metadata or its maps cannot be updated.
    pub fn delete_namespace(&mut self, namespace: &str) -> io::Result<()> {
        if !crate::valid_namespace(namespace) { return Err(invalid()); }
        let prefix = format!("namespace-{namespace}-");
        let selected = self.entries_with_prefix(prefix.as_bytes())?;
        let all = self.entries_with_prefix(b"namespace-")?;
        let mut batch = WriteBatch::default();
        for (key, value) in &selected {
            batch.delete(key);
            if all.iter().any(|(other, other_value)| !other.starts_with(prefix.as_bytes()) && other_value == value) { continue; }
            let id: u64 = std::str::from_utf8(value).map_err(|_| invalid())?.parse().map_err(|_| invalid())?;
            for (key, _) in self.entries_with_prefix(&map_prefix(id))? { batch.delete(&key); }
        }
        self.db.write(batch, true).map_err(database_error)
    }

    /// Removes all values in an area.
    ///
    /// # Errors
    /// Returns an error if the area cannot be read or updated.
    pub fn clear(&mut self, namespace: &str, origin: &str) -> io::Result<()> {
        let Some(id) = self.map_id(namespace, origin)? else { return Ok(()); };
        let references = self.entries_with_prefix(b"namespace-")?;
        let shared = references.iter().filter(|(_, value)| value.as_slice() == id.to_string().as_bytes()).count() > 1;
        let mut batch = WriteBatch::default();
        batch.delete(&metadata_key(namespace, origin));
        if !shared {
            for (key, _) in self.entries_with_prefix(&map_prefix(id))? { batch.delete(&key); }
        }
        self.db.write(batch, true).map_err(database_error)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_maps_fork_on_write_and_clear_without_changing_the_other_namespace() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
            .join(format!("session-storage-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let first = "11111111_1111_4111_8111_111111111111";
        let second = "22222222_2222_4222_8222_222222222222";
        let origin = "https://example.test";
        let name: Vec<u16> = "key".encode_utf16().collect();
        let value: Vec<u16> = "value".encode_utf16().collect();
        let replacement = vec![0xdfff];
        let mut storage = SessionStorage::open(&root).unwrap();
        storage.set(first, origin, &name, Some(&value)).unwrap();
        let mut batch = WriteBatch::default();
        batch.put(&metadata_key(second, origin), b"0");
        storage.db.write(batch, true).unwrap();
        storage.set(first, origin, &name, Some(&replacement)).unwrap();
        assert_eq!(storage.entries(first, origin).unwrap(), vec![(name.clone(), replacement)]);
        assert_eq!(storage.entries(second, origin).unwrap(), vec![(name.clone(), value.clone())]);
        storage.clear(first, origin).unwrap();
        assert!(storage.entries(first, origin).unwrap().is_empty());
        assert_eq!(storage.entries(second, origin).unwrap(), vec![(name, value)]);
        drop(storage);
        std::fs::remove_dir_all(root).unwrap();
    }
}
