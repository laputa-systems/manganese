use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use graviola::hashing::{Hash, Sha256};
use rustix::fs::{self as fs_sys, AtFlags, Mode, OFlags};
use sha1::{Digest, Sha1};

mod index;

use index::Record;

const INITIAL: u64 = 0xfcfb6d1ba7725c30;
const FINAL: u64 = 0xf4fa6f45970d41d8;
const SPARSE_MAGIC: u64 = 0xeb97bf016553676b;
const RECORD: usize = 24;
const SPARSE_RECORD: usize = 32;
const SPARSE_VERSION: u32 = 9;
const MAX_ENTRY_DATA: usize = 4 * 1024 * 1024;
const MAX_ENTRY_FILE: usize = MAX_ENTRY_DATA + RECORD * 3 + 32;
const MAX_CACHE_BYTES: u64 = 32 * 1024 * 1024;
const HIGH_WATERMARK: u64 = MAX_CACHE_BYTES - MAX_CACHE_BYTES / 20;
const LOW_WATERMARK: u64 = MAX_CACHE_BYTES - 2 * (MAX_CACHE_BYTES / 20);
const ESTIMATED_ENTRY_OVERHEAD: u64 = 512;
const PRIORITIZED_SECONDS: u64 = 24 * 60 * 60;
const PRIORITY_FACTOR: u64 = 10;
const MAX_INDEX_FILE: usize = 1_000_000 * 24;
const INDEX_DIRECTORY: &str = "index-dir";
const INDEX_FILE: &str = "the-real-index";
const PENDING_INDEX_FILE: &str = "temp-index";
const BACKEND_MARKER: &str = "index";
const BACKEND_VERSION: u32 = 9;
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Streams {
    pub metadata: Vec<u8>,
    pub body: Vec<u8>,
}

/// Bytes at one logical offset in a sparse response.
#[derive(Debug, PartialEq, Eq)]
pub struct SparseRange {
    /// Offset in the full response body.
    pub offset: u64,
    /// Consecutive bytes beginning at the offset.
    pub bytes: Vec<u8>,
}

/// Stream zero together with the ranges in a Simple Cache sparse file.
#[derive(Debug, PartialEq, Eq)]
pub struct SparseStreams {
    /// The response metadata.
    pub metadata: Vec<u8>,
    /// Non-overlapping ranges in logical offset order.
    pub ranges: Vec<SparseRange>,
}

/// Exclusive access to a Chromium Simple Cache directory through one instance.
/// Last use is kept in Chromium's index, which orders eviction for both browsers.
/// Reads, writes and removals publish it, and fail if they cannot, except in a
/// brokered directory that has been moved from its path, which keeps no index.
/// The cache directory path follows symlinks. The `index-dir` path component, the
/// index and entry reads reject symlinks. Each index operation holds `index-dir`
/// open, so replacing that component cannot redirect it. Removal acts on entry
/// links themselves.
/// A completed replacement is atomic but is not guaranteed durable across a crash.
#[derive(Debug)]
pub struct SimpleCache {
    directory: PathBuf,
    brokered: bool,
    operations: Mutex<()>,
}

impl SimpleCache {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self { directory: directory.into(), brokered: false, operations: Mutex::new(()) }
    }

    /// Uses an existing absolute directory pinned by a file broker. The broker
    /// must reject symlink traversal on open, rename and absolute unlink, including index-dir.
    /// The worker must exclude exec while setting close-on-exec on new staging files.
    ///
    /// # Errors
    /// Returns InvalidInput for a relative directory.
    pub fn brokered(directory: PathBuf) -> io::Result<Self> {
        if !directory.is_absolute() { return Err(ErrorKind::InvalidInput.into()); }
        Ok(Self { directory, brokered: true, operations: Mutex::new(()) })
    }

    fn ensure_directory(&self) -> io::Result<()> {
        if self.brokered { Ok(()) } else { fs::create_dir_all(&self.directory) }
    }

    /// Returns no entry when the file is absent, and InvalidData for a corrupt entry.
    ///
    /// # Errors
    /// Returns an I/O error if an existing entry cannot be opened, read or decoded.
    pub fn read(&self, key: &str) -> io::Result<Option<Streams>> {
        let _operation = self.begin_operation()?;
        let streams = self.read_dense(key)?;
        if streams.is_some() { self.record_use(entry_hash(key))?; }
        Ok(streams)
    }

    fn read_dense(&self, key: &str) -> io::Result<Option<Streams>> {
        read_file(&self.entry_path(key, "0"), self.brokered, MAX_ENTRY_FILE, |file, bytes| {
            let streams = decode(key.as_bytes(), bytes)?;
            let _ = file.set_times(fs::FileTimes::new().set_accessed(SystemTime::now()));
            Ok(streams)
        })
    }

    /// Reads a sparse file and its stream-zero metadata.
    ///
    /// # Errors
    /// Returns an I/O error if an existing stream is corrupt or exceeds the entry budget.
    pub fn read_sparse(&self, key: &str) -> io::Result<Option<SparseStreams>> {
        let _operation = self.begin_operation()?;
        let Some(streams) = self.read_dense(key)? else { return Ok(None); };
        self.record_use(entry_hash(key))?;
        read_file(&self.entry_path(key, "s"), self.brokered, MAX_ENTRY_FILE, |_, bytes| {
            if !streams.body.is_empty() || streams.metadata.len() + bytes.len() > MAX_ENTRY_FILE { return Err(invalid()); }
            let ranges = decode_sparse(key.as_bytes(), bytes)?;
            Ok(SparseStreams { metadata: streams.metadata, ranges })
        })
    }

    /// Replaces a complete entry and records it in Chromium's index.
    ///
    /// # Errors
    /// Returns an I/O error if the entry exceeds the budget or cannot be replaced.
    pub fn write(&self, key: &str, metadata: &[u8], body: &[u8]) -> io::Result<()> {
        let data_len = key.len().checked_add(metadata.len()).and_then(|size| size.checked_add(body.len())).ok_or_else(too_large)?;
        if data_len > MAX_ENTRY_DATA { return Err(too_large()); }
        let bytes = encode(key.as_bytes(), metadata, body)?;
        let _operation = self.begin_operation()?;
        self.ensure_directory()?;
        self.check_replacement(key)?;
        let target = entry_hash(key);
        let mut entries = self.survey()?;
        self.make_room(&mut entries, target, bytes.len() as u64)?;
        self.invalidate_index()?;
        for suffix in ["1", "s"] {
            remove_if_present(&self.entry_path(key, suffix))?;
        }
        self.stage(key, &bytes)?.publish(&self.entry_path(key, "0"))?;
        self.record_replacement(entries, target, bytes.len() as u64)
    }

    /// Replaces stream zero and the ordered, non-overlapping ranges of a sparse entry.
    /// Publishing stream zero last keeps a partial replacement from pairing new bytes
    /// with older response metadata. An interrupted replacement can lose the cache hit.
    ///
    /// # Errors
    /// Returns an I/O error if the ranges are invalid, the budget is exceeded, or either
    /// file cannot be replaced.
    pub fn write_sparse(&self, key: &str, metadata: &[u8], ranges: &[SparseRange]) -> io::Result<()> {
        let sparse = encode_sparse(key.as_bytes(), metadata.len(), ranges)?;
        let dense = encode(key.as_bytes(), metadata, &[])?;
        let _operation = self.begin_operation()?;
        self.ensure_directory()?;
        self.check_replacement(key)?;
        let target = entry_hash(key);
        let size = (sparse.len() + dense.len()) as u64;
        let mut entries = self.survey()?;
        self.make_room(&mut entries, target, size)?;
        let pending_sparse = self.stage(key, &sparse)?;
        let pending_metadata = self.stage(key, &dense)?;
        self.invalidate_index()?;
        let metadata_path = self.entry_path(key, "0");
        remove_if_present(&self.entry_path(key, "1"))?;
        remove_if_present(&metadata_path)?;
        pending_sparse.publish(&self.entry_path(key, "s"))?;
        pending_metadata.publish(&metadata_path)?;
        self.record_replacement(entries, target, size)
    }

    /// Removes an entry and its associated streams.
    ///
    /// # Errors
    /// Returns an I/O error if the entry cannot be removed.
    pub fn doom(&self, key: &str) -> io::Result<()> {
        let _operation = self.begin_operation()?;
        self.check_replacement(key)?;
        let mut entries = match self.survey() {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            entries => entries?,
        };
        let Some(doomed) = entries.remove(&entry_hash(key)) else { return Ok(()); };
        self.invalidate_index()?;
        for path in doomed.paths {
            remove_if_present(&path)?;
        }
        self.publish_index(&records(entries))
    }

    /// Removes entry files and invalidates the persisted index, preserving other files.
    ///
    /// # Errors
    /// Returns an I/O error if the index cannot be invalidated or an entry cannot be removed.
    pub fn clear(&self) -> io::Result<()> {
        let _operation = self.begin_operation()?;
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

    fn begin_operation(&self) -> io::Result<MutexGuard<'_, ()>> {
        self.operations.lock().map_err(|_| io::Error::other("Chromium Simple Cache operation panicked"))
    }

    fn check_replacement(&self, key: &str) -> io::Result<()> {
        read_file(&self.entry_path(key, "0"), self.brokered, MAX_ENTRY_FILE, |_, bytes| {
            if let Some(stored) = stored_key(bytes)
                && stored != key && filename(stored) == filename(key) {
                return Err(invalid());
            }
            Ok(())
        })?;
        Ok(())
    }

    fn survey(&self) -> io::Result<BTreeMap<u64, StoredEntry>> {
        let known = self.current_index()?.unwrap_or_default();
        let mut entries = BTreeMap::<u64, StoredEntry>::new();
        for entry in fs::read_dir(&self.directory)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.as_encoded_bytes();
            if name.starts_with(b"todelete_") {
                remove_if_present(&entry.path())?;
                continue;
            }
            if !is_entry_filename(name) {
                continue;
            }
            let info = fs::symlink_metadata(entry.path())?;
            if !info.is_file() { return Err(invalid()); }
            let hash = std::str::from_utf8(&name[..16]).expect("entry hashes are ASCII");
            let hash = u64::from_str_radix(hash, 16).expect("entry hashes are hexadecimal");
            let stored = entries.entry(hash).or_default();
            let accessed = info.accessed().or_else(|_| info.modified()).unwrap_or(UNIX_EPOCH);
            stored.record.last_used = stored.record.last_used.max(seconds_since_epoch(accessed));
            stored.record.size = stored.record.size.checked_add(info.len()).ok_or_else(storage_full)?;
            stored.paths.push(entry.path());
        }
        for (hash, stored) in &mut entries {
            stored.record.size = accounted_size(stored.record.size);
            if let Some(record) = known.get(hash) {
                stored.record.last_used = record.last_used;
                stored.record.hint = record.hint;
            }
        }
        Ok(entries)
    }

    fn make_room(&self, entries: &mut BTreeMap<u64, StoredEntry>, target: u64, new_size: u64) -> io::Result<()> {
        let others = entries.iter().filter(|(hash, _)| **hash != target);
        let mut size = others.clone().try_fold(accounted_size(new_size), |total, (_, entry)| {
            total.checked_add(entry.record.size)
        }).ok_or_else(storage_full)?;
        if size <= HIGH_WATERMARK { return Ok(()); }
        self.invalidate_index()?;
        let now = seconds_since_epoch(SystemTime::now());
        let mut oldest: Vec<_> = others.map(|(hash, entry)| (*hash, entry.record)).collect();
        oldest.sort_unstable_by_key(|(_, record)| (Reverse(eviction_score(now, record)), record.last_used));
        for (hash, record) in oldest {
            if size <= LOW_WATERMARK { break; }
            for path in entries.remove(&hash).into_iter().flat_map(|entry| entry.paths) {
                remove_if_present(&path)?;
            }
            size -= record.size;
        }
        Ok(())
    }

    fn record_use(&self, hash: u64) -> io::Result<()> {
        let mut records = match self.current_index()? {
            Some(records) if records.contains_key(&hash) => records,
            _ => records(self.survey()?),
        };
        if let Some(record) = records.get_mut(&hash) {
            record.last_used = seconds_since_epoch(SystemTime::now());
        }
        self.publish_index(&records)
    }

    fn record_replacement(&self, mut entries: BTreeMap<u64, StoredEntry>, target: u64, size: u64) -> io::Result<()> {
        let replaced = entries.entry(target).or_default();
        replaced.record = Record {
            last_used: seconds_since_epoch(SystemTime::now()),
            size: accounted_size(size),
            hint: replaced.record.hint & index::HIGH_PRIORITY,
        };
        self.publish_index(&records(entries))
    }

    fn current_index(&self) -> io::Result<Option<BTreeMap<u64, Record>>> {
        let decode = |_: &fs::File, bytes: &[u8]| Ok(index::decode(bytes));
        if self.brokered {
            let read = read_file(&self.index_path(INDEX_FILE), self.brokered, MAX_INDEX_FILE, decode);
            return self.unmodified_index(read, || self.directory_modified());
        }
        let Some(held) = IndexDirectory::open(&self.directory).map_err(reject_non_directory)? else { return Ok(None); };
        self.unmodified_index(held.read(decode), || modification_time(&held.cache))
    }

    fn unmodified_index(&self, read: io::Result<Option<Option<index::Index>>>,
        directory_modified: impl FnOnce() -> io::Result<i64>) -> io::Result<Option<BTreeMap<u64, Record>>> {
        let index = match read {
            Ok(index) => index.flatten(),
            Err(error) if error.kind() == ErrorKind::InvalidData || self.displaced(&error) => None,
            Err(error) => return Err(error),
        };
        let Some(index) = index else { return Ok(None); };
        Ok((directory_modified()? <= index.directory_modified).then_some(index.records))
    }

    fn publish_index(&self, records: &BTreeMap<u64, Record>) -> io::Result<()> {
        self.mark_backend()?;
        match self.replace_index(records) {
            Err(error) if self.displaced(&error) => Ok(()),
            result => result,
        }
    }

    /// The broker retains a moved cache directory for its own files but reaches
    /// inside index-dir by path, which then names another directory or nothing.
    fn displaced(&self, error: &io::Error) -> bool {
        self.brokered && (error.kind() == ErrorKind::NotFound || error.kind() == ErrorKind::StaleNetworkFileHandle)
    }

    fn replace_index(&self, records: &BTreeMap<u64, Record>) -> io::Result<()> {
        if !self.brokered {
            return IndexDirectory::create(&self.directory)?.publish(records);
        }
        match fs::create_dir(self.directory.join(INDEX_DIRECTORY)) {
            Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(error),
            _ => {}
        }
        let bytes = index::encode(records, self.directory_modified()?);
        let pending = self.index_path(PENDING_INDEX_FILE);
        remove_if_present(&pending)?;
        self.stage_at(pending, &bytes)?.publish(&self.index_path(INDEX_FILE))
    }

    /// Chromium creates this file in a directory that lacks it, which would leave
    /// an index written beforehand older than the directory.
    fn mark_backend(&self) -> io::Result<()> {
        let path = self.directory.join(BACKEND_MARKER);
        if read_file(&path, self.brokered, MAX_ENTRY_FILE, |_, _| Ok(()))?.is_some() {
            return Ok(());
        }
        let mut marker = [0; 24];
        marker[..8].copy_from_slice(&INITIAL.to_le_bytes());
        marker[8..12].copy_from_slice(&BACKEND_VERSION.to_le_bytes());
        self.stage(BACKEND_MARKER, &marker)?.publish(&path)
    }

    fn directory_modified(&self) -> io::Result<i64> {
        modification_time(&open_directory(&self.directory)?)
    }

    fn index_path(&self, name: &str) -> PathBuf {
        self.directory.join(INDEX_DIRECTORY).join(name)
    }

    fn entry_path(&self, key: &str, suffix: &str) -> PathBuf {
        self.directory.join(format!("{}_{}", filename(key), suffix))
    }

    fn stage(&self, key: &str, bytes: &[u8]) -> io::Result<PendingFile> {
        let path = self.directory.join(format!("todelete_{}_{}_{}", filename(key), std::process::id(), NEXT_TEMP.fetch_add(1, Ordering::Relaxed)));
        self.stage_at(path, bytes)
    }

    fn stage_at(&self, path: PathBuf, bytes: &[u8]) -> io::Result<PendingFile> {
        let mut file = if self.brokered {
            let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL;
            let fd = fs_sys::open(&path, flags, Mode::RUSR | Mode::WUSR)?;
            fs::File::from(fd)
        } else {
            fs::OpenOptions::new().write(true).create_new(true).open(&path)?
        };
        let pending = PendingFile(path);
        if self.brokered { rustix::io::fcntl_setfd(&file, rustix::io::FdFlags::CLOEXEC)?; }
        file.write_all(bytes)?;
        Ok(pending)
    }

    fn invalidate_index(&self) -> io::Result<()> {
        if self.brokered {
            return remove_if_present(&self.index_path(INDEX_FILE));
        }
        match IndexDirectory::open(&self.directory)? {
            Some(held) => held.remove(INDEX_FILE),
            None => Ok(()),
        }
    }
}

struct IndexDirectory {
    cache: fs::File,
    index: fs::File,
}

impl IndexDirectory {
    fn open(cache: &Path) -> io::Result<Option<Self>> {
        let opened = open_directory(cache).and_then(Self::open_within);
        match opened {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            opened => opened.map(Some),
        }
    }

    fn create(cache: &Path) -> io::Result<Self> {
        let cache = open_directory(cache)?;
        match fs_sys::mkdirat(&cache, INDEX_DIRECTORY, Mode::RWXU | Mode::RWXG | Mode::RWXO) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
        Self::open_within(cache).map_err(reject_non_directory)
    }

    fn open_within(cache: fs::File) -> io::Result<Self> {
        let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let index = fs::File::from(fs_sys::openat(&cache, INDEX_DIRECTORY, flags, Mode::empty())?);
        Ok(Self { cache, index })
    }

    fn read<T>(&self, decode: impl FnOnce(&fs::File, &[u8]) -> io::Result<T>) -> io::Result<Option<T>> {
        let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOFOLLOW;
        read_opened(fs_sys::openat(&self.index, INDEX_FILE, flags, Mode::empty()), MAX_INDEX_FILE, decode)
    }

    fn publish(&self, records: &BTreeMap<u64, Record>) -> io::Result<()> {
        let bytes = index::encode(records, modification_time(&self.cache)?);
        self.remove(PENDING_INDEX_FILE)?;
        let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
        let mode = Mode::RUSR | Mode::WUSR | Mode::RGRP | Mode::WGRP | Mode::ROTH | Mode::WOTH;
        let mut pending = fs::File::from(fs_sys::openat(&self.index, PENDING_INDEX_FILE, flags, mode)?);
        let published = pending.write_all(&bytes).and_then(|()| {
            fs_sys::renameat(&self.index, PENDING_INDEX_FILE, &self.index, INDEX_FILE).map_err(io::Error::from)
        });
        if published.is_err() { let _ = self.remove(PENDING_INDEX_FILE); }
        published
    }

    fn remove(&self, name: &str) -> io::Result<()> {
        match fs_sys::unlinkat(&self.index, name, AtFlags::empty()) {
            Ok(()) | Err(rustix::io::Errno::NOENT) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

fn reject_non_directory(error: io::Error) -> io::Error {
    if error.kind() == ErrorKind::NotADirectory { invalid() } else { error }
}

fn open_directory(path: &Path) -> io::Result<fs::File> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    Ok(fs::File::from(fs_sys::open(path, flags, Mode::empty())?))
}

fn modification_time(directory: &fs::File) -> io::Result<i64> {
    let info = directory.metadata()?;
    Ok(index::chromium_time(info.mtime(), info.mtime_nsec()))
}

struct PendingFile(PathBuf);

impl PendingFile {
    fn publish(self, target: &Path) -> io::Result<()> { fs::rename(&self.0, target) }
}

impl Drop for PendingFile {
    fn drop(&mut self) { let _ = fs::remove_file(&self.0); }
}

#[derive(Default)]
struct StoredEntry {
    record: Record,
    paths: Vec<PathBuf>,
}

fn records(entries: BTreeMap<u64, StoredEntry>) -> BTreeMap<u64, Record> {
    entries.into_iter().map(|(hash, entry)| (hash, entry.record)).collect()
}

fn eviction_score(now: u64, record: &Record) -> u64 {
    let age = now.saturating_sub(record.last_used);
    let score = age.saturating_mul(record.size.saturating_add(ESTIMATED_ENTRY_OVERHEAD));
    if age < PRIORITIZED_SECONDS && record.hint & index::HIGH_PRIORITY != 0 { score / PRIORITY_FACTOR } else { score }
}

fn accounted_size(bytes: u64) -> u64 {
    bytes.div_ceil(256).saturating_mul(256)
}

fn seconds_since_epoch(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

fn read_file<T>(path: &Path, brokered: bool, limit: usize,
    decode: impl FnOnce(&fs::File, &[u8]) -> io::Result<T>) -> io::Result<Option<T>> {
    let mut flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC;
    if !brokered { flags |= OFlags::NOFOLLOW; }
    read_opened(fs_sys::open(path, flags, Mode::empty()), limit, decode)
}

fn read_opened<T>(opened: rustix::io::Result<rustix::fd::OwnedFd>, limit: usize,
    decode: impl FnOnce(&fs::File, &[u8]) -> io::Result<T>) -> io::Result<Option<T>> {
    let file = match opened.map(fs::File::from).map_err(io::Error::from) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let info = file.metadata()?;
    if !info.is_file() || info.len() > limit as u64 { return Err(invalid()); }
    let mut bytes = Vec::new();
    (&file).take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit { return Err(invalid()); }
    decode(&file, &bytes).map(Some)
}

fn stored_key(bytes: &[u8]) -> Option<&str> {
    if magic(bytes, 0).ok()? != INITIAL || word(bytes, 8).ok()? != 5 { return None; }
    let length = word(bytes, 12).ok()? as usize;
    let key = bytes.get(RECORD..RECORD.checked_add(length)?)?;
    std::str::from_utf8(key).ok()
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

fn entry_hash(key: &str) -> u64 {
    let digest = Sha1::digest(key.as_bytes());
    u64::from_le_bytes(digest[..8].try_into().unwrap())
}

fn filename(key: &str) -> String { format!("{:016x}", entry_hash(key)) }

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

fn encode_sparse(key: &[u8], metadata_length: usize, ranges: &[SparseRange]) -> io::Result<Vec<u8>> {
    if ranges.is_empty() { return Err(invalid()); }
    let mut size = key.len().checked_add(metadata_length).and_then(|size| size.checked_add(RECORD)).ok_or_else(too_large)?;
    let mut end = 0;
    for range in ranges {
        if range.offset < end || range.bytes.is_empty() { return Err(invalid()); }
        end = sparse_end(range.offset, range.bytes.len())?;
        size = size.checked_add(SPARSE_RECORD).and_then(|size| size.checked_add(range.bytes.len())).ok_or_else(too_large)?;
        if size > MAX_ENTRY_DATA { return Err(too_large()); }
    }
    let mut out = Vec::with_capacity(size - metadata_length);
    out.extend_from_slice(&INITIAL.to_le_bytes());
    out.extend_from_slice(&SPARSE_VERSION.to_le_bytes());
    out.extend_from_slice(&u32::try_from(key.len()).map_err(|_| too_large())?.to_le_bytes());
    out.extend_from_slice(&persistent_hash(key).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(key);
    for range in ranges {
        out.extend_from_slice(&SPARSE_MAGIC.to_le_bytes());
        out.extend_from_slice(&range.offset.to_le_bytes());
        out.extend_from_slice(&(range.bytes.len() as u64).to_le_bytes());
        out.extend_from_slice(&crc32fast::hash(&range.bytes).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&range.bytes);
    }
    Ok(out)
}

fn decode_sparse(key: &[u8], bytes: &[u8]) -> io::Result<Vec<SparseRange>> {
    if magic(bytes, 0)? != INITIAL || word(bytes, 8)? != SPARSE_VERSION || word(bytes, 12)? as usize != key.len()
        || word(bytes, 16)? != persistent_hash(key) || bytes.get(RECORD..RECORD + key.len()) != Some(key) { return Err(invalid()); }
    let mut at = RECORD + key.len();
    let mut ranges = Vec::new();
    while at < bytes.len() {
        if magic(bytes, at)? != SPARSE_MAGIC { return Err(invalid()); }
        let offset = magic(bytes, at + 8)?;
        let length = usize::try_from(magic(bytes, at + 16)?).map_err(|_| invalid())?;
        sparse_end(offset, length)?;
        let crc = word(bytes, at + 24)?;
        let start = at + SPARSE_RECORD;
        at = start.checked_add(length).ok_or_else(invalid)?;
        let data = bytes.get(start..at).ok_or_else(invalid)?;
        if data.is_empty() || (crc != 0 && crc32fast::hash(data) != crc) { return Err(invalid()); }
        ranges.push(SparseRange { offset, bytes: data.to_vec() });
    }
    if ranges.is_empty() { return Err(invalid()); }
    ranges.sort_unstable_by_key(|range| range.offset);
    if ranges.windows(2).any(|pair| pair[0].offset + pair[0].bytes.len() as u64 > pair[1].offset) { return Err(invalid()); }
    Ok(ranges)
}

fn sparse_end(offset: u64, length: usize) -> io::Result<u64> {
    offset.checked_add(length as u64).filter(|end| i64::try_from(*end).is_ok()).ok_or_else(invalid)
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

    fn entry_files(directory: &Path) -> usize {
        fs::read_dir(directory).unwrap()
            .filter(|entry| is_entry_filename(entry.as_ref().unwrap().file_name().as_encoded_bytes()))
            .count()
    }

    fn recorded(directory: &Path) -> index::Index {
        index::decode(&fs::read(directory.join("index-dir/the-real-index")).unwrap()).unwrap()
    }

    fn aged_record(age: u64, size: u64, hint: u8) -> Record {
        Record { last_used: seconds_since_epoch(SystemTime::now()) - age, size, hint }
    }

    #[test]
    fn evicts_by_the_recorded_last_use_over_the_file_access_time() {
        let directory = directory();
        let cache = SimpleCache::new(&directory);
        fs::create_dir_all(&directory).unwrap();
        let size = HIGH_WATERMARK / 2 - 512;
        let records = BTreeMap::from([(1, aged_record(100, size, 0)), (2, aged_record(50, size, 0))]);
        for (hash, access_age) in [(1u64, 0), (2, 1000)] {
            let file = fs::File::create(directory.join(format!("{hash:016x}_0"))).unwrap();
            file.set_len(size).unwrap();
            file.set_times(fs::FileTimes::new().set_accessed(SystemTime::now() - std::time::Duration::from_secs(access_age))).unwrap();
        }
        cache.publish_index(&records).unwrap();
        cache.write("new", b"", &vec![0; 2048]).unwrap();
        assert!(!directory.join("0000000000000001_0").exists());
        assert!(directory.join("0000000000000002_0").exists());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_read_records_the_use_and_keeps_the_hint() {
        let directory = directory();
        let cache = SimpleCache::new(&directory);
        cache.write("first", b"", b"first").unwrap();
        cache.write("second", b"", b"second").unwrap();
        cache.publish_index(&BTreeMap::from([
            (entry_hash("first"), aged_record(100, 256, index::HIGH_PRIORITY)),
            (entry_hash("second"), aged_record(50, 256, 0)),
        ])).unwrap();
        let before = seconds_since_epoch(SystemTime::now());
        SimpleCache::new(&directory).read("first").unwrap().unwrap();
        let index = recorded(&directory);
        let first = index.records[&entry_hash("first")];
        assert!(first.last_used >= before);
        assert_eq!(first.hint, index::HIGH_PRIORITY);
        assert!(index.records[&entry_hash("second")].last_used < before);
        assert!(index.directory_modified >= cache.directory_modified().unwrap());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_recently_used_high_priority_entry_outlasts_a_newer_ordinary_one() {
        let now = seconds_since_epoch(SystemTime::now());
        let document = aged_record(100, 4096, index::HIGH_PRIORITY);
        let resource = aged_record(50, 4096, 0);
        assert!(eviction_score(now, &document) < eviction_score(now, &resource));
        let stale_document = aged_record(PRIORITIZED_SECONDS, 4096, index::HIGH_PRIORITY);
        assert!(eviction_score(now, &stale_document) > eviction_score(now, &resource));
    }

    #[test]
    fn an_index_older_than_the_directory_is_not_trusted() {
        let directory = directory();
        let cache = SimpleCache::new(&directory);
        cache.write("key", b"", b"body").unwrap();
        let records = recorded(&directory).records;
        fs::write(directory.join("index-dir/the-real-index"), index::encode(&records, 0)).unwrap();
        assert_eq!(cache.current_index().unwrap(), None);
        cache.publish_index(&records).unwrap();
        assert_eq!(cache.current_index().unwrap(), Some(records));
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn reads_and_rewrites_a_frozen_chromium_index() {
        let bytes = include_bytes!("../tests/fixtures/chromium-simple-index");
        let index = index::decode(bytes).unwrap();
        assert_eq!(index.records.len(), 1);
        let record = index.records[&0x74e3feb59aea8f5d];
        assert_eq!((record.size, record.hint), (768, index::HIGH_PRIORITY));
        assert!(record.last_used > 1_700_000_000);
        let rewritten = index::encode(&index.records, index.directory_modified);
        assert_eq!(index::decode(&rewritten).unwrap(), index);
        assert_eq!(rewritten.len(), bytes.len());
        for damaged in [&bytes[..bytes.len() - 1], &[bytes.as_slice(), b"x"].concat()] {
            assert_eq!(index::decode(damaged), None);
        }
        let mut flipped = bytes.to_vec();
        flipped[40] ^= 1;
        assert_eq!(index::decode(&flipped), None);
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
    fn reads_frozen_headers_for_a_sparse_document() {
        let key = b"1/0/_dk_http://forms.test http://forms.test http://forms.test/entity";
        let bytes = include_bytes!("../tests/fixtures/chromium-sparse-metadata");
        let streams = decode(key, bytes).unwrap();
        assert!(streams.body.is_empty());
        assert!(crate::chromium_metadata::decode(&streams.metadata).is_none());
        let cached = crate::chromium_metadata::decode_sparse(&streams.metadata).unwrap();
        assert_eq!(cached.headers().response_code(), 206);
        assert_eq!(cached.headers().content_length(), Some(262144));
        assert_eq!(cached.headers().normalized_header(b"content-range"), Some(b"bytes 0-65535/262144".to_vec()));
        let replacement = crate::chromium_metadata::encode_sparse(&cached).unwrap();
        assert_eq!(crate::chromium_metadata::decode_sparse(&replacement).unwrap().headers().content_length(), Some(262144));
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
        assert!(recorded(&directory).records.contains_key(&entry_hash(key)));
        assert_eq!(SimpleCache::new(&directory).read(key).unwrap(), Some(Streams { metadata: b"headers".to_vec(), body: b"body\0bytes".to_vec() }));
        cache.doom(key).unwrap();
        assert_eq!(cache.read(key).unwrap(), None);
        assert!(recorded(&directory).records.is_empty());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn sparse_ranges_are_read_in_logical_order_and_replaced_as_a_pair() {
        let directory = directory();
        let cache = SimpleCache::new(&directory);
        let key = "1/0/http://example.test/sparse";
        let ranges = vec![SparseRange { offset: 0, bytes: b"first".to_vec() }, SparseRange { offset: 100, bytes: b"second".to_vec() }];
        cache.write_sparse(key, b"headers", &ranges).unwrap();
        let file = cache.entry_path(key, "s");
        let bytes = fs::read(&file).unwrap();
        let records = RECORD + key.len();
        let next = records + SPARSE_RECORD + ranges[0].bytes.len();
        let reordered = [&bytes[..records], &bytes[next..], &bytes[records..next]].concat();
        fs::write(&file, reordered).unwrap();
        assert_eq!(cache.read_sparse(key).unwrap(), Some(SparseStreams { metadata: b"headers".to_vec(), ranges }));

        fs::remove_file(cache.entry_path(key, "0")).unwrap();
        assert!(cache.read_sparse(key).unwrap().is_none());
        cache.write(key, b"new headers", b"complete").unwrap();
        assert!(!file.exists());
        assert_eq!(cache.read(key).unwrap().unwrap().body, b"complete");
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn sparse_range_corruption_cannot_supply_response_bytes() {
        let key = b"1/0/http://example.test/sparse";
        let ranges = [SparseRange { offset: 10, bytes: b"body".to_vec() }];
        let mut bytes = encode_sparse(key, 30, &ranges).unwrap();
        assert_eq!(&bytes[8..12], &9u32.to_le_bytes());
        assert!(decode_sparse(key, &bytes[..bytes.len() - 1]).is_err());
        assert!(decode_sparse(b"different", &bytes).is_err());
        *bytes.last_mut().unwrap() ^= 1;
        assert!(decode_sparse(key, &bytes).is_err());
    }

    #[test]
    fn rejects_corruption_and_reopens_the_replacement() {
        let directory = directory();
        let cache = SimpleCache::new(&directory);
        let key = "1/0/http://example.test/";
        cache.write(key, b"headers", b"body").unwrap();
        let path = cache.entry_path(key, "0");
        let mut bytes = fs::read(&path).unwrap();
        bytes[RECORD + key.len()] ^= 1;
        fs::write(&path, &bytes).unwrap();
        assert_eq!(cache.read(key).unwrap_err().kind(), ErrorKind::InvalidData);
        cache.write(key, b"new", b"replacement").unwrap();
        assert_eq!(cache.read(key).unwrap().unwrap(), Streams { metadata: b"new".to_vec(), body: b"replacement".to_vec() });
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
    fn evicts_old_entries_to_the_low_watermark_as_a_group() {
        let directory = directory();
        let cache = SimpleCache::new(&directory);
        fs::create_dir_all(&directory).unwrap();
        cache.write("old", b"headers", b"old body").unwrap();
        cache.write("recent", b"headers", b"recent body").unwrap();
        let old_time = SystemTime::now() - std::time::Duration::from_secs(100);
        for suffix in ["0", "1", "s"] {
            let path = cache.entry_path("old", suffix);
            let file = fs::OpenOptions::new().write(true).create(true).truncate(false).open(path).unwrap();
            if suffix == "1" { file.set_len(HIGH_WATERMARK).unwrap(); }
            file.set_times(fs::FileTimes::new().set_accessed(old_time)).unwrap();
        }
        fs::write(directory.join("unrelated"), b"keep").unwrap();
        fs::remove_file(directory.join("index-dir/the-real-index")).unwrap();
        SimpleCache::new(&directory).write("new", b"headers", b"body").unwrap();
        assert_eq!(cache.read("old").unwrap(), None);
        assert!(!cache.entry_path("old", "1").exists());
        assert!(!cache.entry_path("old", "s").exists());
        assert_eq!(cache.read("recent").unwrap().unwrap().body, b"recent body");
        assert_eq!(cache.read("new").unwrap().unwrap().body, b"body");
        assert_eq!(fs::read(directory.join("unrelated")).unwrap(), b"keep");
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn small_entries_count_as_whole_blocks_against_the_byte_limit() {
        let directory = directory();
        let cache = SimpleCache::new(&directory);
        fs::create_dir_all(&directory).unwrap();
        let large = directory.join("ffffffffffffffff_0");
        let file = fs::File::create(&large).unwrap();
        file.set_len(HIGH_WATERMARK - 8192).unwrap();
        file.set_times(fs::FileTimes::new().set_accessed(SystemTime::now() - std::time::Duration::from_secs(100))).unwrap();
        for index in 0..40 { fs::write(directory.join(format!("{index:016x}_0")), b"x").unwrap(); }
        cache.write("new", b"", b"body").unwrap();
        assert!(!large.exists());
        assert_eq!(entry_files(&directory), 41);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn replacement_counts_only_the_new_entry_size() {
        let directory = directory();
        let cache = SimpleCache::new(&directory);
        cache.write("key", b"headers", b"body").unwrap();
        let entry_size = accounted_size(fs::metadata(cache.entry_path("key", "0")).unwrap().len());
        let other = directory.join("0000000000000001_0");
        fs::File::create(&other).unwrap().set_len((HIGH_WATERMARK - entry_size) / 256 * 256).unwrap();
        cache.write("key", b"headers", b"data").unwrap();
        assert_eq!(cache.read("key").unwrap().unwrap().body, b"data");
        assert!(other.exists());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn reclaims_interrupted_temporary_files_before_checking_capacity() {
        let directory = directory();
        let cache = SimpleCache::new(&directory);
        fs::create_dir_all(&directory).unwrap();
        let old_temp = directory.join("todelete_0123456789abcdef_1_0");
        fs::File::create(&old_temp).unwrap().set_len(32 * 1024 * 1024).unwrap();
        cache.write("new", b"headers", b"body").unwrap();
        assert!(!old_temp.exists());
        assert_eq!(cache.read("new").unwrap().unwrap().body, b"body");
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn keeps_every_entry_under_the_byte_limit_and_refuses_oversized_streams() {
        let directory = directory();
        let cache = SimpleCache::new(&directory);
        fs::create_dir_all(&directory).unwrap();
        for index in 0..2000 { fs::write(directory.join(format!("{index:016x}_0")), b"x").unwrap(); }
        cache.write("new", b"", b"body").unwrap();
        assert_eq!(entry_files(&directory), 2001);
        assert_eq!(cache.read("new").unwrap().unwrap().body, b"body");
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
    fn replacing_the_index_directory_after_it_is_opened_cannot_redirect_an_operation() {
        let root = directory();
        let profile_cache = root.join("Cache_Data");
        let other = root.join("other");
        fs::create_dir_all(&profile_cache).unwrap();
        fs::create_dir(&other).unwrap();
        let own = BTreeMap::from([(1, aged_record(10, 256, 0))]);
        let planted = index::encode(&BTreeMap::from([(2, aged_record(10, 256, 0))]), i64::MAX);
        fs::write(other.join(INDEX_FILE), &planted).unwrap();
        fs::write(other.join(PENDING_INDEX_FILE), b"keep").unwrap();
        let cache = SimpleCache::new(&profile_cache);
        cache.publish_index(&own).unwrap();

        let held = IndexDirectory::open(&profile_cache).unwrap().unwrap();
        let moved = root.join("moved");
        fs::rename(profile_cache.join(INDEX_DIRECTORY), &moved).unwrap();
        std::os::unix::fs::symlink(&other, profile_cache.join(INDEX_DIRECTORY)).unwrap();

        assert_eq!(held.read(|_, bytes| Ok(index::decode(bytes))).unwrap().flatten().unwrap().records, own);
        held.publish(&BTreeMap::from([(3, aged_record(10, 256, 0))])).unwrap();
        assert_eq!(index::decode(&fs::read(moved.join(INDEX_FILE)).unwrap()).unwrap().records.keys().collect::<Vec<_>>(), [&3]);
        held.remove(INDEX_FILE).unwrap();
        assert!(!moved.join(INDEX_FILE).exists());
        assert_eq!(fs::read(other.join(INDEX_FILE)).unwrap(), planted);
        assert_eq!(fs::read(other.join(PENDING_INDEX_FILE)).unwrap(), b"keep");

        assert_eq!(cache.current_index().unwrap_err().kind(), ErrorKind::InvalidData);
        assert_eq!(cache.publish_index(&own).unwrap_err().kind(), ErrorKind::InvalidData);
        fs::remove_dir_all(root).unwrap();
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
        assert!(cache.write("one", b"metadata", b"body").is_err());
        assert_eq!(fs::read(other.join("the-real-index")).unwrap(), b"keep");
        assert_eq!(fs::read_dir(&other).unwrap().count(), 1);
        fs::remove_dir_all(root).unwrap();
    }
}
