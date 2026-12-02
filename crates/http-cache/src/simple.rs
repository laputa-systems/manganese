use std::fs;
use std::io::{self, ErrorKind, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::path::{Path, PathBuf};
use sha1::{Digest, Sha1};
use sha2::Sha256;

const INITIAL: u64 = 0xfcfb6d1ba7725c30;
const FINAL: u64 = 0xf4fa6f45970d41d8;
const RECORD: usize = 24;
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Streams {
    pub metadata: Vec<u8>,
    pub body: Vec<u8>,
}

/// Access to a Chromium Simple Cache directory while no other process has it open.
/// Directory and read paths follow symlinks; replacements replace the final link.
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
    pub fn read(&self, key: &str) -> io::Result<Option<Streams>> {
        let bytes = match fs::read(self.entry_path(key, "0")) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        decode(key.as_bytes(), &bytes).map(Some)
    }

    /// Replaces a complete entry and invalidates Chromium's persisted index.
    pub fn write(&self, key: &str, metadata: &[u8], body: &[u8]) -> io::Result<()> {
        let bytes = encode(key.as_bytes(), metadata, body)?;
        fs::create_dir_all(&self.directory)?;
        self.read(key)?;
        self.invalidate_index()?;
        for suffix in ["1", "s"] {
            remove_if_present(&self.entry_path(key, suffix))?;
        }
        let path = self.entry_path(key, "0");
        let temp = self.directory.join(format!("todelete_{}_{}_{}", filename(key), std::process::id(), NEXT_TEMP.fetch_add(1, Ordering::Relaxed)));
        let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&temp)?;
        let result = file.write_all(&bytes).and_then(|()| fs::rename(&temp, path));
        if result.is_err() { remove_if_present(&temp)?; }
        result
    }

    /// Removes an entry and its associated streams; corrupt entries return InvalidData.
    pub fn doom(&self, key: &str) -> io::Result<()> {
        self.read(key)?;
        self.invalidate_index()?;
        for suffix in ["0", "1", "s"] {
            remove_if_present(&self.entry_path(key, suffix))?;
        }
        Ok(())
    }

    /// Removes entry files and invalidates the persisted index, preserving other files.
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
            if name.len() == 18 && name[..16].iter().all(u8::is_ascii_hexdigit)
                && name[16] == b'_' && matches!(name[17], b'0' | b'1' | b's') {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }

    fn entry_path(&self, key: &str, suffix: &str) -> PathBuf {
        self.directory.join(format!("{}_{}", filename(key), suffix))
    }

    fn invalidate_index(&self) -> io::Result<()> {
        remove_if_present(&self.directory.join("index-dir/the-real-index"))
    }
}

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
    out.extend_from_slice(&Sha256::digest(key));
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
    if hash_len != 0 && bytes[meta_end..end] != Sha256::digest(key)[..] { return Err(invalid()); }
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
}
