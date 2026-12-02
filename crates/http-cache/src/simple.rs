use std::collections::BTreeSet;
use std::fs;
use std::io::{self, ErrorKind, Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::path::{Path, PathBuf};
use graviola::hashing::{Hash, Sha256};
use rustix::fs::{self as fs_sys, AtFlags, Mode, OFlags};
use sha1::{Digest, Sha1};

const INITIAL: u64 = 0xfcfb6d1ba7725c30;
const FINAL: u64 = 0xf4fa6f45970d41d8;
const RECORD: usize = 24;
const MAX_ENTRY_DATA: usize = 4 * 1024 * 1024;
const MAX_ENTRY_FILE: usize = MAX_ENTRY_DATA + RECORD * 3 + 32;
const MAX_CACHE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_CACHE_ENTRIES: usize = 256;
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Streams {
    pub metadata: Vec<u8>,
    pub body: Vec<u8>,
}

/// Access to a Chromium Simple Cache directory while no other process has it open.
/// The cache directory path follows symlinks. The `index-dir` path component and entry
/// reads reject symlinks. Removal acts on entry links themselves.
/// A completed replacement is atomic but is not guaranteed durable across a crash.
#[derive(Debug)]
pub struct SimpleCache {
    directory: PathBuf,
}

impl SimpleCache {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self { directory: directory.into() }
    }

    /// Returns no entry when the file is absent, and InvalidData for a corrupt entry.
    ///
    /// # Errors
    /// Returns an I/O error if an existing entry cannot be opened, read or decoded.
    pub fn read(&self, key: &str) -> io::Result<Option<Streams>> {
        let file = match fs_sys::open(self.entry_path(key, "0"), OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty()).map(fs::File::from).map_err(io::Error::from) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let info = file.metadata()?;
        if !info.is_file() || info.len() > MAX_ENTRY_FILE as u64 { return Err(invalid()); }
        let mut bytes = Vec::new();
        file.take(MAX_ENTRY_FILE as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > MAX_ENTRY_FILE { return Err(invalid()); }
        decode(key.as_bytes(), &bytes).map(Some)
    }

    /// Replaces a complete entry and invalidates Chromium's persisted index.
    ///
    /// # Errors
    /// Returns StorageFull when recognized entries exceed the persistent budget.
    /// Returns an I/O error if the entry is too large, corrupt or cannot be replaced.
    pub fn write(&self, key: &str, metadata: &[u8], body: &[u8]) -> io::Result<()> {
        let data_len = key.len().checked_add(metadata.len()).and_then(|size| size.checked_add(body.len())).ok_or_else(too_large)?;
        if data_len > MAX_ENTRY_DATA { return Err(too_large()); }
        let bytes = encode(key.as_bytes(), metadata, body)?;
        fs::create_dir_all(&self.directory)?;
        self.read(key)?;
        self.check_capacity(key, bytes.len())?;
        self.invalidate_index()?;
        for suffix in ["1", "s"] {
            remove_if_present(&self.entry_path(key, suffix))?;
        }
        let path = self.entry_path(key, "0");
        let temp = self.directory.join(format!("todelete_{}_{}_{}", filename(key), std::process::id(), NEXT_TEMP.fetch_add(1, Ordering::Relaxed)));
        let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&temp)?;
        let result = file.write_all(&bytes).and_then(|()| fs::rename(&temp, path));
        if result.is_err() { let _ = fs::remove_file(&temp); }
        result
    }

    /// Removes an entry and its associated streams.
    ///
    /// # Errors
    /// Returns InvalidData for a corrupt entry and an I/O error if removal fails.
    pub fn doom(&self, key: &str) -> io::Result<()> {
        self.read(key)?;
        self.invalidate_index()?;
        for suffix in ["0", "1", "s"] {
            remove_if_present(&self.entry_path(key, suffix))?;
        }
        Ok(())
    }

    /// Removes entry files and invalidates the persisted index, preserving other files.
    ///
    /// # Errors
    /// Returns an I/O error if the index cannot be invalidated or an entry cannot be removed.
    pub fn clear(&self) -> io::Result<()> {
        self.invalidate_index()?;
        let entries = match fs::read_dir(&self.directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.as_encoded_bytes();
            if is_entry_filename(name) {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }

    fn check_capacity(&self, key: &str, new_size: usize) -> io::Result<()> {
        let target = filename(key);
        let mut hashes = BTreeSet::new();
        let mut size = new_size as u64;
        for entry in fs::read_dir(&self.directory)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.as_encoded_bytes();
            if !is_entry_filename(name) {
                if name.starts_with(b"todelete_") {
                    let info = fs::symlink_metadata(entry.path())?;
                    if !info.is_file() { return Err(invalid()); }
                    size = size.checked_add(info.len()).ok_or_else(storage_full)?;
                }
                continue;
            }
            let info = fs::symlink_metadata(entry.path())?;
            if !info.is_file() { return Err(invalid()); }
            let hash = name[..16].to_ascii_lowercase();
            hashes.insert(hash);
            if &name[..16] != target.as_bytes() {
                size = size.checked_add(info.len()).ok_or_else(storage_full)?;
            }
        }
        hashes.insert(target.into_bytes());
        if size > MAX_CACHE_BYTES || hashes.len() > MAX_CACHE_ENTRIES { return Err(storage_full()); }
        Ok(())
    }

    fn entry_path(&self, key: &str, suffix: &str) -> PathBuf {
        self.directory.join(format!("{}_{}", filename(key), suffix))
    }

    fn invalidate_index(&self) -> io::Result<()> {
        let directory = match fs_sys::open(self.directory.join("index-dir"),
            OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty()) {
            Ok(directory) => directory,
            Err(rustix::io::Errno::NOENT) => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        match fs_sys::unlinkat(&directory, "the-real-index", AtFlags::empty()) {
            Ok(()) | Err(rustix::io::Errno::NOENT) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

fn is_entry_filename(name: &[u8]) -> bool {
    name.len() == 18 && name[..16].iter().all(u8::is_ascii_hexdigit)
        && name[16] == b'_' && matches!(name[17], b'0' | b'1' | b's')
}

fn storage_full() -> io::Error { io::Error::new(ErrorKind::StorageFull, "Chromium Simple Cache capacity exceeded") }
fn too_large() -> io::Error { io::Error::new(ErrorKind::InvalidInput, "Chromium Simple Cache entry is too large") }

fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn filename(key: &str) -> String {
    let digest = Sha1::digest(key.as_bytes());
    let hash = u64::from_le_bytes(digest[..8].try_into().unwrap());
    format!("{hash:016x}")
}

fn invalid() -> io::Error { io::Error::new(ErrorKind::InvalidData, "invalid Chromium Simple Cache entry") }

fn encode(key: &[u8], metadata: &[u8], body: &[u8]) -> io::Result<Vec<u8>> {
    let key_len = u32::try_from(key.len()).map_err(|_| invalid())?;
    let meta_len = i32::try_from(metadata.len()).map_err(|_| invalid())? as u32;
    if key.len() > i32::MAX as usize { return Err(invalid()); }
    let mut out = Vec::new();
    out.extend_from_slice(&INITIAL.to_le_bytes());
    out.extend_from_slice(&5u32.to_le_bytes());
    out.extend_from_slice(&key_len.to_le_bytes());
    out.extend_from_slice(&persistent_hash(key).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(key);
    out.extend_from_slice(body);
    footer(&mut out, 1, crc32fast::hash(body), 0);
    out.extend_from_slice(metadata);
    out.extend_from_slice(Sha256::hash(key).as_ref());
    footer(&mut out, 3, crc32fast::hash(metadata), meta_len);
    Ok(out)
}

fn footer(out: &mut Vec<u8>, flags: u32, crc: u32, size: u32) {
    out.extend_from_slice(&FINAL.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
}

fn word(bytes: &[u8], start: usize) -> io::Result<u32> {
    Ok(u32::from_le_bytes(bytes.get(start..start + 4).ok_or_else(invalid)?.try_into().unwrap()))
}
fn magic(bytes: &[u8], start: usize) -> io::Result<u64> {
    Ok(u64::from_le_bytes(bytes.get(start..start + 8).ok_or_else(invalid)?.try_into().unwrap()))
}

fn decode(key: &[u8], bytes: &[u8]) -> io::Result<Streams> {
    if bytes.len() < RECORD * 3 + key.len() || magic(bytes, 0)? != INITIAL
        || word(bytes, 8)? != 5 || word(bytes, 12)? as usize != key.len()
        || word(bytes, 16)? != persistent_hash(key) || &bytes[RECORD..RECORD + key.len()] != key {
        return Err(invalid());
    }
    let end = bytes.len() - RECORD;
    if magic(bytes, end)? != FINAL { return Err(invalid()); }
    let flags = word(bytes, end + 8)?;
    let meta_len = word(bytes, end + 16)? as usize;
    if meta_len > i32::MAX as usize { return Err(invalid()); }
    let hash_len = if flags & 2 != 0 { 32 } else { 0 };
    let meta_end = end.checked_sub(hash_len).ok_or_else(invalid)?;
    let meta_start = meta_end.checked_sub(meta_len).ok_or_else(invalid)?;
    let body_end = meta_start.checked_sub(RECORD).ok_or_else(invalid)?;
    let body_start = RECORD + key.len();
    if body_end < body_start || magic(bytes, body_end)? != FINAL { return Err(invalid()); }
    if hash_len != 0 && &bytes[meta_end..end] != Sha256::hash(key).as_ref() { return Err(invalid()); }
    let body = &bytes[body_start..body_end];
    let metadata = &bytes[meta_start..meta_end];
    if flags & 1 != 0 && word(bytes, end + 12)? != crc32fast::hash(metadata) { return Err(invalid()); }
    if word(bytes, body_end + 8)? & 1 != 0 && word(bytes, body_end + 12)? != crc32fast::hash(body) { return Err(invalid()); }
    Ok(Streams { metadata: metadata.to_vec(), body: body.to_vec() })
}

fn persistent_hash(data: &[u8]) -> u32 {
    if data.is_empty() { return 0; }
    let mut hash = data.len() as u32;
    let mut chunks = data.chunks_exact(4);
    for chunk in &mut chunks {
        hash = hash.wrapping_add(u16::from_le_bytes([chunk[0], chunk[1]]) as u32);
        let tmp = ((u16::from_le_bytes([chunk[2], chunk[3]]) as u32) << 11) ^ hash;
        hash = (hash << 16) ^ tmp;
        hash = hash.wrapping_add(hash >> 11);
    }
    let rem = chunks.remainder();
    match rem.len() {
        3 => { hash = hash.wrapping_add(u16::from_le_bytes([rem[0], rem[1]]) as u32); hash ^= hash << 16; hash ^= (rem[2] as i8 as i32 as u32) << 18; hash = hash.wrapping_add(hash >> 11); }
        2 => { hash = hash.wrapping_add(u16::from_le_bytes([rem[0], rem[1]]) as u32); hash ^= hash << 11; hash = hash.wrapping_add(hash >> 17); }
        1 => { hash = hash.wrapping_add(rem[0] as i8 as i32 as u32); hash ^= hash << 10; hash = hash.wrapping_add(hash >> 1); }
        _ => {}
    }
    hash ^= hash << 3;
    hash = hash.wrapping_add(hash >> 5);
    hash ^= hash << 4;
    hash = hash.wrapping_add(hash >> 17);
    hash ^= hash << 25;
    hash.wrapping_add(hash >> 6)
}

#[cfg(test)]
mod tests {
    use super::*;
    static NEXT: AtomicU64 = AtomicU64::new(0);

    fn directory() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp").join(format!("simple-cache-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)))
    }

    #[test]
    fn reads_a_frozen_chromium_document_entry() {
        let key = "1/0/_dk_http://forms.test http://forms.test http://forms.test/manganese-cache";
        let bytes = include_bytes!("../tests/fixtures/chromium-simple-entry");
        assert_eq!(filename(key), "74e3feb59aea8f5d");
        let streams = decode(key.as_bytes(), bytes).unwrap();
        assert_eq!(streams.body, b"Manganese native cache fixture");
        assert_eq!(streams.metadata.len(), 256);
        assert_eq!(decode(key.as_bytes(), &encode(key.as_bytes(), &streams.metadata, &streams.body).unwrap()).unwrap(), streams);
    }

    #[test]
    fn writes_reopens_and_removes_complete_streams() {
        let directory = directory();
        let cache = SimpleCache::new(&directory);
        let key = "1/0/https://example.com/";
        assert_eq!(cache.read(key).unwrap(), None);
        fs::create_dir_all(directory.join("index-dir")).unwrap();
        fs::write(directory.join("index-dir/the-real-index"), b"old index").unwrap();
        cache.write(key, b"headers", b"body\0bytes").unwrap();
        assert!(!directory.join("index-dir/the-real-index").exists());
        assert_eq!(SimpleCache::new(&directory).read(key).unwrap(), Some(Streams { metadata: b"headers".to_vec(), body: b"body\0bytes".to_vec() }));
        cache.doom(key).unwrap();
        assert_eq!(cache.read(key).unwrap(), None);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn rejects_corruption_and_does_not_replace_it() {
        let directory = directory();
        let cache = SimpleCache::new(&directory);
        let key = "1/0/http://example.test/";
        cache.write(key, b"headers", b"body").unwrap();
        let path = cache.entry_path(key, "0");
        let mut bytes = fs::read(&path).unwrap();
        bytes[RECORD + key.len()] ^= 1;
        fs::write(&path, &bytes).unwrap();
        assert_eq!(cache.read(key).unwrap_err().kind(), ErrorKind::InvalidData);
        assert_eq!(cache.write(key, b"new", b"body").unwrap_err().kind(), ErrorKind::InvalidData);
        assert_eq!(fs::read(path).unwrap(), bytes);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn rejects_oversized_and_special_entry_files() {
        use std::os::unix::fs::symlink;
        let directory = directory();
        let cache = SimpleCache::new(&directory);
        fs::create_dir_all(&directory).unwrap();
        let path = cache.entry_path("key", "0");
        symlink("missing", &path).unwrap();
        assert!(cache.read("key").is_err());
        fs::remove_file(&path).unwrap();
        rustix::fs::mkfifoat(rustix::fs::CWD, &path, rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR).unwrap();
        assert!(cache.read("key").is_err());
        fs::remove_file(&path).unwrap();
        fs::File::create(&path).unwrap().set_len(5 * 1024 * 1024).unwrap();
        assert!(cache.read("key").is_err());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn refuses_new_writes_at_persisted_capacity_without_evicting() {
        let directory = directory();
        let cache = SimpleCache::new(&directory);
        fs::create_dir_all(&directory).unwrap();
        let existing = directory.join("0000000000000001_0");
        fs::File::create(&existing).unwrap().set_len(32 * 1024 * 1024).unwrap();
        fs::write(directory.join("unrelated"), b"keep").unwrap();
        assert_eq!(cache.write("new", b"headers", b"body").unwrap_err().kind(), ErrorKind::StorageFull);
        assert_eq!(fs::metadata(existing).unwrap().len(), 32 * 1024 * 1024);
        assert_eq!(fs::read(directory.join("unrelated")).unwrap(), b"keep");
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn replacement_counts_only_the_new_entry_size() {
        let directory = directory();
        let cache = SimpleCache::new(&directory);
        cache.write("key", b"headers", b"body").unwrap();
        let entry_size = fs::metadata(cache.entry_path("key", "0")).unwrap().len();
        fs::File::create(directory.join("0000000000000001_0")).unwrap().set_len(32 * 1024 * 1024 - entry_size).unwrap();
        cache.write("key", b"headers", b"data").unwrap();
        assert_eq!(cache.read("key").unwrap().unwrap().body, b"data");
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn counts_interrupted_temporary_files_against_the_budget() {
        let directory = directory();
        let cache = SimpleCache::new(&directory);
        fs::create_dir_all(&directory).unwrap();
        let old_temp = directory.join("todelete_0123456789abcdef_1_0");
        fs::File::create(&old_temp).unwrap().set_len(32 * 1024 * 1024).unwrap();
        assert_eq!(cache.write("new", b"headers", b"body").unwrap_err().kind(), ErrorKind::StorageFull);
        assert!(old_temp.exists());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn refuses_writes_over_the_entry_count_or_stream_limit() {
        let directory = directory();
        let cache = SimpleCache::new(&directory);
        fs::create_dir_all(&directory).unwrap();
        for index in 0..256 { fs::write(directory.join(format!("{index:016x}_0")), b"").unwrap(); }
        assert_eq!(cache.write("new", b"", b"body").unwrap_err().kind(), ErrorKind::StorageFull);
        cache.clear().unwrap();
        assert_eq!(cache.write("new", b"", &vec![0; 4 * 1024 * 1024]).unwrap_err().kind(), ErrorKind::InvalidInput);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn clear_removes_cache_files_without_removing_other_files() {
        let directory = directory();
        let cache = SimpleCache::new(&directory);
        cache.write("one", b"a", b"b").unwrap();
        cache.write("two", b"c", b"d").unwrap();
        fs::write(directory.join("unrelated"), b"keep").unwrap();
        cache.clear().unwrap();
        assert_eq!(cache.read("one").unwrap(), None);
        assert_eq!(cache.read("two").unwrap(), None);
        assert_eq!(fs::read(directory.join("unrelated")).unwrap(), b"keep");
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn index_invalidation_does_not_follow_a_link_out_of_the_cache() {
        let root = directory();
        let profile_cache = root.join("Cache_Data");
        let other = root.join("other");
        fs::create_dir_all(&profile_cache).unwrap();
        fs::create_dir(&other).unwrap();
        fs::write(other.join("the-real-index"), b"keep").unwrap();
        std::os::unix::fs::symlink(&other, profile_cache.join("index-dir")).unwrap();
        let cache = SimpleCache::new(&profile_cache);
        assert!(cache.clear().is_err());
        assert_eq!(fs::read(other.join("the-real-index")).unwrap(), b"keep");
        fs::remove_dir_all(root).unwrap();
    }
}
