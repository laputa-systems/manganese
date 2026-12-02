use std::fmt;
use std::io::Read;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use leveldb::engine::{DB, LdbIterator, ReadOptions, WriteBatch};
use leveldb::ChromiumOptions;

const PREFIX: &[u8] = b"21_download,";

#[derive(Debug)]
pub enum Error {
    Database(leveldb::engine::Status),
    Malformed,
    Unsupported,
    InvalidGuid,
    Conflict,
    BootstrapNeedsMigration,
    MetadataInconsistent,
    Clock,
    Io(std::io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result { write!(formatter, "{self:?}") }
}
impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self { Self::Database(error) => Some(error), Self::Io(error) => Some(error), _ => None }
    }
}
impl From<leveldb::engine::Status> for Error {
    fn from(error: leveldb::engine::Status) -> Self { Self::Database(error) }
}
impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self { Self::Io(error) }
}

type Result<T> = std::result::Result<T, Error>;

/// The native resume fields in a retained download entry. Paths retain Linux byte strings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkpoint {
    pub guid: String,
    pub url_chain: Vec<String>,
    pub etag: String,
    pub last_modified: String,
    pub total_bytes: i64,
    pub received_bytes: i64,
    pub state: i32,
    pub interrupt_reason: i32,
    pub current_path: PathBuf,
    pub target_path: PathBuf,
}

/// A checkpoint with the native fields that this owner does not interpret retained intact.
#[derive(Debug)]
pub struct DownloadRecord {
    pub checkpoint: Checkpoint,
    original: Option<Vec<u8>>,
    navigation_ukm_id: Option<u64>,
    navigation_started_ms: Option<u64>,
}

impl DownloadRecord {
    /// Creates a navigation checkpoint with a fresh nonzero Chromium UKM identifier.
    pub fn new(checkpoint: Checkpoint) -> Result<Self> {
        validate_checkpoint(&checkpoint)?;
        let elapsed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(|_| Error::Clock)?;
        let started = u64::try_from(elapsed.as_millis()).map_err(|_| Error::Clock)?.checked_add(11_644_473_600_000).ok_or(Error::Clock)?;
        let mut random = std::fs::File::open("/dev/urandom")?;
        let mut bytes = [0; 8];
        for _ in 0..4 {
            random.read_exact(&mut bytes)?;
            let id = u64::from_ne_bytes(bytes);
            if id != 0 { return Ok(Self { checkpoint, original: None, navigation_ukm_id: Some(id), navigation_started_ms: Some(started) }); }
        }
        Err(Error::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, "random source returned zero UKM identifiers")))
    }

    fn decode(key_guid: &str, bytes: &[u8]) -> Result<Self> {
        let root = Message::parse(bytes)?;
        let info = Message::parse(root.one_bytes(1)?.ok_or(Error::Malformed)?)?;
        let guid = text(info.one_bytes(1)?.unwrap_or_default())?;
        valid_guid(&guid)?;
        if guid != key_guid { return Err(Error::InvalidGuid); }
        let progress = Message::parse(info.one_bytes(4)?.ok_or(Error::Malformed)?)?;
        let checkpoint = Checkpoint {
            guid,
            url_chain: progress.bytes(1)?.into_iter().map(text).collect::<Result<_>>()?,
            etag: text(progress.one_bytes(8)?.unwrap_or_default())?,
            last_modified: text(progress.one_bytes(9)?.unwrap_or_default())?,
            total_bytes: progress.one_int(10)?.unwrap_or_default() as i64,
            current_path: decode_path(progress.one_bytes(13)?)?,
            target_path: decode_path(progress.one_bytes(14)?)?,
            received_bytes: progress.one_int(15)?.unwrap_or_default() as i64,
            state: progress.one_int(21)?.unwrap_or_default() as i32,
            interrupt_reason: progress.one_int(23)?.unwrap_or_default() as i32,
        };
        validate_checkpoint(&checkpoint)?;
        Ok(Self { checkpoint, original: Some(bytes.to_vec()), navigation_ukm_id: None, navigation_started_ms: None })
    }

    fn encode(&self) -> Result<Vec<u8>> {
        validate_checkpoint(&self.checkpoint)?;
        let (mut root, mut info, mut progress, before) = if let Some(original) = &self.original {
            let old = Self::decode(&self.checkpoint.guid, original)?;
            if old.checkpoint == self.checkpoint { return Ok(original.clone()); }
            let root = Message::parse(original)?;
            let info = Message::parse(root.one_bytes(1)?.ok_or(Error::Malformed)?)?;
            let progress = Message::parse(info.one_bytes(4)?.ok_or(Error::Malformed)?)?;
            (root, info, progress, Some(old.checkpoint))
        } else { (Message::default(), Message::default(), Message::default(), None) };
        let c = &self.checkpoint;
        if before.as_ref().is_none_or(|old| old.url_chain != c.url_chain) {
            progress.replace(1, c.url_chain.iter().map(|url| field_bytes(1, url.as_bytes())).collect());
        }
        if before.as_ref().is_none_or(|old| old.etag != c.etag) { progress.replace(8, vec![field_bytes(8, c.etag.as_bytes())]); }
        if before.as_ref().is_none_or(|old| old.last_modified != c.last_modified) { progress.replace(9, vec![field_bytes(9, c.last_modified.as_bytes())]); }
        if before.as_ref().is_none_or(|old| old.total_bytes != c.total_bytes) { progress.replace(10, vec![field_int(10, c.total_bytes as u64)]); }
        if before.as_ref().is_none_or(|old| old.current_path != c.current_path) { progress.replace(13, vec![field_bytes(13, &encode_path(&c.current_path)?)]); }
        if before.as_ref().is_none_or(|old| old.target_path != c.target_path) { progress.replace(14, vec![field_bytes(14, &encode_path(&c.target_path)?)]); }
        if before.as_ref().is_none_or(|old| old.received_bytes != c.received_bytes) { progress.replace(15, vec![field_int(15, c.received_bytes as u64)]); }
        if before.as_ref().is_none_or(|old| old.state != c.state) { progress.replace(21, vec![field_int(21, c.state as i64 as u64)]); }
        if before.as_ref().is_none_or(|old| old.interrupt_reason != c.interrupt_reason) { progress.replace(23, vec![field_int(23, c.interrupt_reason as i64 as u64)]); }
        if before.is_none() {
            progress.replace(16, vec![field_int(16, self.navigation_started_ms.ok_or(Error::Malformed)?)]);
            progress.replace(17, vec![field_int(17, u64::MAX)]);
            info.replace(1, vec![field_bytes(1, c.guid.as_bytes())]);
            let ukm = Message(vec![field_int(1, 1), field_int(2, self.navigation_ukm_id.ok_or(Error::Malformed)?)]);
            info.replace(3, vec![field_bytes(3, &ukm.encode())]);
        }
        info.replace(4, vec![field_bytes(4, &progress.encode())]);
        root.replace(1, vec![field_bytes(1, &info.encode())]);
        Ok(root.encode())
    }
}

/// Exclusive synchronous owner of the download namespace in an existing shared ProtoDB.
pub struct DownloadStore { db: DB }

impl fmt::Debug for DownloadStore {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("DownloadStore").finish_non_exhaustive()
    }
}

impl DownloadStore {
    pub fn open(profile: &Path) -> Result<Self> {
        validate_bootstrap(profile)?;
        let options = ChromiumOptions { reuse_logs: false, write_buffer_size: 64 << 10, ..ChromiumOptions::default() };
        Ok(Self { db: leveldb::open_db(&profile.join("Default/shared_proto_db"), &options)? })
    }

    /// Opens the shared database or creates it if no legacy unique LevelDB needs migration.
    /// A later Chromium startup initializes the shared ProtoDB metadata database.
    pub fn open_or_create(profile: &Path) -> Result<Self> {
        let directory = profile.join("Default");
        let database = directory.join("shared_proto_db");
        if database.try_exists()? { return Self::open(profile); }
        std::fs::create_dir_all(&directory)?;
        if has_legacy_database(&directory)? { return Err(Error::BootstrapNeedsMigration); }
        match std::fs::create_dir(&database) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => return Err(Error::Conflict),
            Err(error) => return Err(error.into()),
        }
        let options = ChromiumOptions { create_if_missing: true, error_if_exists: true, reuse_logs: false, write_buffer_size: 64 << 10, ..ChromiumOptions::default() };
        Ok(Self { db: leveldb::open_db(&database, &options)? })
    }

    pub fn get(&mut self, guid: &str) -> Result<Option<DownloadRecord>> {
        let key = db_key(guid)?;
        self.db.get_with_options(&key, read_options())?.map(|value| DownloadRecord::decode(guid, &value)).transpose()
    }

    pub fn records(&mut self) -> Result<Vec<DownloadRecord>> {
        let mut iter = self.db.new_iter_with_options(read_options())?;
        let mut records = Vec::new();
        iter.seek(PREFIX);
        while iter.valid() {
            let (key, value) = iter.current().expect("valid iterator");
            let Some(guid) = key.strip_prefix(PREFIX) else { break };
            let guid = std::str::from_utf8(guid).map_err(|_| Error::InvalidGuid)?;
            records.push(DownloadRecord::decode(guid, &value)?);
            iter.advance();
        }
        iter.status()?;
        Ok(records)
    }

    /// Synchronously writes one checkpoint, rejecting stale snapshots and existing new GUIDs.
    pub fn put(&mut self, record: &mut DownloadRecord) -> Result<()> {
        let key = db_key(&record.checkpoint.guid)?;
        let current = self.db.get_with_options(&key, read_options())?;
        if current.as_ref().map(|value| value.as_ref()) != record.original.as_deref() { return Err(Error::Conflict); }
        let value = record.encode()?;
        let mut batch = WriteBatch::default();
        batch.put(&key, &value);
        self.db.write(batch, true)?;
        record.original = Some(value);
        Ok(())
    }

    /// Synchronously deletes a valid entry; malformed entries are never removed.
    pub fn remove(&mut self, guid: &str) -> Result<()> {
        let key = db_key(guid)?;
        let Some(value) = self.db.get_with_options(&key, read_options())? else { return Ok(()) };
        DownloadRecord::decode(guid, &value)?;
        let mut batch = WriteBatch::default();
        batch.delete(&key);
        self.db.write(batch, true)?;
        Ok(())
    }

    pub fn close(mut self) -> Result<()> { self.db.close()?; Ok(()) }
}

fn has_legacy_database(directory: &Path) -> Result<bool> {
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.as_encoded_bytes();
        if name == b"CURRENT" || name.starts_with(b"MANIFEST-") || legacy_leveldb_file(name) { return Ok(true); }
    }
    Ok(false)
}

fn validate_bootstrap(profile: &Path) -> Result<()> {
    let directory = profile.join("Default");
    let legacy = has_legacy_database(&directory)?;
    let metadata = directory.join("shared_proto_db/metadata");
    if !metadata.try_exists()? {
        return if legacy { Err(Error::BootstrapNeedsMigration) } else { Ok(()) };
    }
    let mut db = leveldb::open_db(&metadata, &ChromiumOptions::default())?;
    let global = db.get_with_options(b"__global", read_options())?;
    let client = db.get_with_options(b"21_", read_options())?;
    db.close()?;
    let global = global.as_deref().map(Message::parse).transpose()?;
    let client = client.as_deref().map(Message::parse).transpose()?;
    let corruptions = global.as_ref().map(|value| value.one_int(1)).transpose()?.flatten().unwrap_or(0);
    let failures = global.as_ref().map(|value| value.one_int(4)).transpose()?.flatten().unwrap_or(0);
    let client_corruptions = client.as_ref().map(|value| value.one_int(1)).transpose()?.flatten().unwrap_or(0);
    let migration = client.as_ref().map(|value| value.one_int(3)).transpose()?.flatten().unwrap_or(0);
    if failures >= 5 || (client.is_some() && global.is_none()) || (client.is_some() && corruptions != client_corruptions) {
        return Err(Error::MetadataInconsistent);
    }
    if !matches!(migration, 0 | 1) || (migration == 0 && legacy) {
        return Err(Error::BootstrapNeedsMigration);
    }
    Ok(())
}

fn legacy_leveldb_file(name: &[u8]) -> bool {
    let Some((digits, extension)) = name.split_once(|byte| *byte == b'.') else { return false };
    !digits.is_empty() && digits.iter().all(u8::is_ascii_digit) && matches!(extension, b"log" | b"ldb" | b"sst" | b"dbtmp")
}
fn read_options() -> ReadOptions { ReadOptions { verify_checksums: true, fill_cache: true } }
fn validate_checkpoint(checkpoint: &Checkpoint) -> Result<()> {
    valid_guid(&checkpoint.guid)?;
    if !(0..=3).contains(&checkpoint.state) { return Err(Error::Unsupported); }
    if checkpoint.current_path.as_os_str().as_bytes().contains(&0) || checkpoint.target_path.as_os_str().as_bytes().contains(&0) { return Err(Error::Malformed); }
    Ok(())
}
fn valid_guid(guid: &str) -> Result<()> {
    if guid.is_empty() || guid.as_bytes().contains(&0) { Err(Error::InvalidGuid) } else { Ok(()) }
}
fn db_key(guid: &str) -> Result<Vec<u8>> {
    valid_guid(guid)?;
    let mut key = PREFIX.to_vec();
    key.extend_from_slice(guid.as_bytes());
    Ok(key)
}
fn text(bytes: &[u8]) -> Result<String> { Ok(std::str::from_utf8(bytes).map_err(|_| Error::Malformed)?.to_owned()) }

fn decode_path(value: Option<&[u8]>) -> Result<PathBuf> {
    let Some(value) = value else { return Ok(PathBuf::new()) };
    if value.len() < 8 { return Err(Error::Malformed); }
    let payload = u32::from_le_bytes(value[..4].try_into().expect("four bytes")) as usize;
    let size = usize::try_from(i32::from_le_bytes(value[4..8].try_into().expect("four bytes"))).map_err(|_| Error::Malformed)?;
    let padded = size.checked_add(3).ok_or(Error::Malformed)? & !3;
    if payload != 4usize.checked_add(padded).ok_or(Error::Malformed)? || value.len() != 4 + payload || value[8..8 + size].contains(&0) { return Err(Error::Malformed); }
    Ok(PathBuf::from(std::ffi::OsString::from_vec(value[8..8 + size].to_vec())))
}
fn encode_path(path: &Path) -> Result<Vec<u8>> {
    let bytes = path.as_os_str().as_bytes();
    if bytes.contains(&0) { return Err(Error::Malformed); }
    let size = i32::try_from(bytes.len()).map_err(|_| Error::Malformed)?;
    let padded = bytes.len().checked_add(3).ok_or(Error::Malformed)? & !3;
    let payload = u32::try_from(padded.checked_add(4).ok_or(Error::Malformed)?).map_err(|_| Error::Malformed)?;
    let mut out = Vec::with_capacity(4 + payload as usize);
    out.extend_from_slice(&payload.to_le_bytes()); out.extend_from_slice(&size.to_le_bytes()); out.extend_from_slice(bytes);
    out.resize(4 + payload as usize, 0);
    Ok(out)
}

#[derive(Clone)]
struct Field { number: u32, wire: u8, raw: Vec<u8>, value: Vec<u8>, integer: u64 }
#[derive(Default)]
struct Message(Vec<Field>);
impl Message {
    fn parse(bytes: &[u8]) -> Result<Self> {
        let mut position = 0;
        let mut fields = Vec::new();
        while position < bytes.len() {
            let start = position;
            let tag = read_varint(bytes, &mut position)?;
            let number = u32::try_from(tag >> 3).map_err(|_| Error::Malformed)?;
            if number == 0 || number > 0x1fff_ffff { return Err(Error::Malformed); }
            let wire = (tag & 7) as u8;
            let mut value = Vec::new();
            let mut integer = 0;
            match wire {
                0 => integer = read_varint(bytes, &mut position)?,
                1 | 5 => { let size = if wire == 1 { 8 } else { 4 }; position = position.checked_add(size).filter(|end| *end <= bytes.len()).ok_or(Error::Malformed)?; }
                2 => {
                    let size = usize::try_from(read_varint(bytes, &mut position)?).map_err(|_| Error::Malformed)?;
                    let end = position.checked_add(size).filter(|end| *end <= bytes.len()).ok_or(Error::Malformed)?;
                    value.extend_from_slice(&bytes[position..end]); position = end;
                }
                3 | 4 => return Err(Error::Unsupported),
                _ => return Err(Error::Malformed),
            }
            fields.push(Field { number, wire, raw: bytes[start..position].to_vec(), value, integer });
        }
        Ok(Self(fields))
    }
    fn bytes(&self, number: u32) -> Result<Vec<&[u8]>> {
        self.0.iter().filter(|field| field.number == number).map(|field| if field.wire == 2 { Ok(field.value.as_slice()) } else { Err(Error::Malformed) }).collect()
    }
    fn one_bytes(&self, number: u32) -> Result<Option<&[u8]>> {
        let values = self.bytes(number)?;
        if values.len() > 1 { return Err(Error::Unsupported); }
        Ok(values.first().copied())
    }
    fn one_int(&self, number: u32) -> Result<Option<u64>> {
        let mut fields = self.0.iter().filter(|field| field.number == number);
        let Some(field) = fields.next() else { return Ok(None) };
        if field.wire != 0 { return Err(Error::Malformed); }
        if fields.next().is_some() { return Err(Error::Unsupported); }
        Ok(Some(field.integer))
    }
    fn replace(&mut self, number: u32, replacement: Vec<Field>) {
        self.0.retain(|field| field.number != number);
        self.0.extend(replacement);
    }
    fn encode(&self) -> Vec<u8> { self.0.iter().flat_map(|field| field.raw.iter().copied()).collect() }
}
fn read_varint(bytes: &[u8], position: &mut usize) -> Result<u64> {
    let mut value = 0u64;
    for index in 0..10 {
        let byte = *bytes.get(*position).ok_or(Error::Malformed)?;
        *position += 1;
        if index == 9 && byte > 1 { return Err(Error::Malformed); }
        value |= u64::from(byte & 0x7f) << (index * 7);
        if byte < 128 { return Ok(value); }
    }
    Err(Error::Malformed)
}
fn varint(mut value: u64, out: &mut Vec<u8>) {
    while value >= 128 { out.push(value as u8 | 0x80); value >>= 7; }
    out.push(value as u8);
}
fn field_int(number: u32, integer: u64) -> Field {
    let mut raw = Vec::new(); varint(u64::from(number) << 3, &mut raw); varint(integer, &mut raw);
    Field { number, wire: 0, raw, value: Vec::new(), integer }
}
fn field_bytes(number: u32, value: &[u8]) -> Field {
    let mut raw = Vec::new(); varint(u64::from(number) << 3 | 2, &mut raw); varint(value.len() as u64, &mut raw); raw.extend_from_slice(value);
    Field { number, wire: 2, raw, value: value.to_vec(), integer: 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn checkpoint() -> Checkpoint {
        Checkpoint {
            guid: "0b4def00-0000-4000-8000-000000000001".to_string(),
            url_chain: vec!["https://example.test/start".to_string(), "https://example.test/file".to_string()],
            etag: "\"strong\"".to_string(), last_modified: "Sat, 01 Nov 2025 00:00:00 GMT".to_string(),
            total_bytes: 1000, received_bytes: 512, state: 3, interrupt_reason: 50,
            current_path: PathBuf::from(std::ffi::OsString::from_vec(b"/downloads/\xff.crdownload".to_vec())),
            target_path: PathBuf::from("/downloads/file"),
        }
    }

    fn fixture(name: &str) -> PathBuf {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp").join(format!("download-profile-{name}-{}", std::process::id()));
        fs::create_dir_all(root.join("Default")).unwrap();
        let path = root.join("Default/shared_proto_db");
        let options = ChromiumOptions { create_if_missing: true, ..ChromiumOptions::default() };
        let mut db = leveldb::open_db(&path, &options).unwrap();
        let mut batch = WriteBatch::default();
        batch.put(b"other-namespace", b"keep unchanged");
        db.write(batch, true).unwrap();
        db.close().unwrap();
        root
    }

    #[test]
    fn fresh_open_and_existing_legacy_detection_are_fail_closed() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp").join(format!("download-profile-bootstrap-{}", std::process::id()));
        fs::create_dir_all(root.join("Default")).unwrap();
        fs::write(root.join("Default/CURRENT"), b"MANIFEST-000001\n").unwrap();
        assert!(matches!(DownloadStore::open_or_create(&root), Err(Error::BootstrapNeedsMigration)));
        assert!(!root.join("Default/shared_proto_db").exists());
        fs::remove_file(root.join("Default/CURRENT")).unwrap();
        let mut store = DownloadStore::open_or_create(&root).unwrap();
        assert!(store.records().unwrap().is_empty());
        let mut initial = DownloadRecord::new(Checkpoint { current_path: PathBuf::new(), target_path: PathBuf::new(), ..checkpoint() }).unwrap();
        store.put(&mut initial).unwrap();
        store.close().unwrap();
        let mut store = DownloadStore::open_or_create(&root).unwrap();
        assert_eq!(store.get(&initial.checkpoint.guid).unwrap().unwrap().checkpoint, initial.checkpoint);
        store.close().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn migration_and_corruption_metadata_gate_shared_database_access() {
        let profile = fixture("metadata");
        let path = profile.join("Default/shared_proto_db/metadata");
        let options = ChromiumOptions { create_if_missing: true, ..ChromiumOptions::default() };
        let mut metadata = leveldb::open_db(&path, &options).unwrap();
        let mut batch = WriteBatch::default();
        batch.put(b"__global", &[8, 0, 32, 0]);
        batch.put(b"21_", &[8, 0, 24, 3]);
        batch.put(b"other", b"preserved");
        metadata.write(batch, true).unwrap();
        metadata.close().unwrap();
        assert!(matches!(DownloadStore::open_or_create(&profile), Err(Error::BootstrapNeedsMigration)));
        let mut metadata = leveldb::open_db(&path, &ChromiumOptions::default()).unwrap();
        let mut batch = WriteBatch::default(); batch.put(b"21_", &[8, 0, 24, 1]); metadata.write(batch, true).unwrap(); metadata.close().unwrap();
        let store = DownloadStore::open_or_create(&profile).unwrap();
        store.close().unwrap();
        let mut metadata = leveldb::open_db(&path, &ChromiumOptions::default()).unwrap();
        assert_eq!(metadata.get(b"other").unwrap().unwrap().as_ref(), b"preserved");
        let mut batch = WriteBatch::default(); batch.put(b"__global", &[8, 1, 32, 0]); metadata.write(batch, true).unwrap(); metadata.close().unwrap();
        assert!(matches!(DownloadStore::open(&profile), Err(Error::MetadataInconsistent)));
        fs::remove_dir_all(profile).unwrap();
    }

    #[test]
    fn close_reopen_preserves_other_namespaces_and_linux_path_bytes() {
        let profile = fixture("roundtrip");
        let original = checkpoint();
        let mut store = DownloadStore::open(&profile).unwrap();
        assert!(store.records().unwrap().is_empty());
        assert!(store.get("").is_err());
        let mut initial = DownloadRecord::new(original.clone()).unwrap();
        store.put(&mut initial).unwrap();
        store.close().unwrap();
        let mut store = DownloadStore::open_or_create(&profile).unwrap();
        let mut record = store.get(&original.guid).unwrap().unwrap();
        let mut stale = store.get(&original.guid).unwrap().unwrap();
        let mut duplicate = DownloadRecord::new(original.clone()).unwrap();
        assert!(matches!(store.put(&mut duplicate), Err(Error::Conflict)));
        assert_eq!(record.checkpoint, original);
        record.checkpoint.received_bytes = 997;
        store.put(&mut record).unwrap();
        stale.checkpoint.etag = "stale".into();
        assert!(matches!(store.put(&mut stale), Err(Error::Conflict)));
        store.close().unwrap();
        let mut store = DownloadStore::open(&profile).unwrap();
        assert_eq!(store.records().unwrap()[0].checkpoint.received_bytes, 997);
        store.remove(&original.guid).unwrap();
        assert!(store.get(&original.guid).unwrap().is_none());
        store.close().unwrap();
        let mut db = leveldb::open_db(&profile.join("Default/shared_proto_db"), &ChromiumOptions::default()).unwrap();
        assert_eq!(db.get(b"other-namespace").unwrap().unwrap().as_ref(), b"keep unchanged");
        db.close().unwrap();
        fs::remove_dir_all(profile).unwrap();
    }

    #[test]
    fn updates_preserve_uninterpreted_native_fields_at_every_level() {
        let original = DownloadRecord::new(checkpoint()).unwrap();
        let mut root = Message::parse(&original.encode().unwrap()).unwrap();
        let mut info = Message::parse(root.one_bytes(1).unwrap().unwrap()).unwrap();
        let mut progress = Message::parse(info.one_bytes(4).unwrap().unwrap()).unwrap();
        progress.0.push(field_bytes(7, b"unknown header bytes"));
        progress.0.push(field_int(35, 1));
        info.replace(3, vec![field_bytes(3, b"opaque UKM data")]);
        info.replace(4, vec![field_bytes(4, &progress.encode())]);
        root.0.push(field_int(77, 7));
        root.replace(1, vec![field_bytes(1, &info.encode())]);
        let mut record = DownloadRecord::decode(&original.checkpoint.guid, &root.encode()).unwrap();
        record.checkpoint.etag = "\"new\"".into();
        let updated = Message::parse(&record.encode().unwrap()).unwrap();
        assert_eq!(updated.one_int(77).unwrap(), Some(7));
        let info = Message::parse(updated.one_bytes(1).unwrap().unwrap()).unwrap();
        assert_eq!(info.one_bytes(3).unwrap(), Some(b"opaque UKM data".as_slice()));
        let progress = Message::parse(info.one_bytes(4).unwrap().unwrap()).unwrap();
        assert_eq!(progress.one_bytes(7).unwrap(), Some(b"unknown header bytes".as_slice()));
        assert_eq!(progress.one_int(35).unwrap(), Some(1));
        assert_eq!(progress.one_bytes(8).unwrap(), Some(b"\"new\"".as_slice()));
    }

    #[test]
    #[ignore = "requires DOWNLOAD_ORACLE_DB with a retained Hydrogen download"]
    fn checkpoint_edit_preserves_every_other_native_field() {
        let profile = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp").join(format!("download-native-fields-{}", std::process::id()));
        fs::create_dir_all(profile.join("Default")).unwrap();
        let source = std::env::var_os("DOWNLOAD_ORACLE_DB").expect("the captured shared ProtoDB");
        assert!(std::process::Command::new("cp").arg("-a").arg(source).arg(profile.join("Default/shared_proto_db")).status().unwrap().success());
        let mut store = DownloadStore::open(&profile).unwrap();
        let mut records = store.records().unwrap();
        assert_eq!(records.len(), 1);
        let mut record = records.remove(0);
        let before = record.original.clone().unwrap();
        record.checkpoint.etag = "\"rust-checkpoint\"".into();
        store.put(&mut record).unwrap();
        let after = record.original.clone().unwrap();
        store.close().unwrap();
        let project = |bytes: &[u8]| {
            let root = Message::parse(bytes).unwrap();
            let info = Message::parse(root.one_bytes(1).unwrap().unwrap()).unwrap();
            let progress = Message::parse(info.one_bytes(4).unwrap().unwrap()).unwrap();
            let others = |message: Message, excluded| message.0.into_iter().filter(|field| field.number != excluded).map(|field| field.raw).collect::<Vec<_>>();
            (others(root, 1), others(info, 4), others(progress, 8))
        };
        assert_eq!(project(&before), project(&after));
        fs::remove_dir_all(profile).unwrap();
    }

    #[test]
    fn rejects_malformed_or_ambiguous_download_entries_without_writing() {
        let profile = fixture("malformed");
        let mut db = leveldb::open_db(&profile.join("Default/shared_proto_db"), &ChromiumOptions::default()).unwrap();
        let key = db_key("bad").unwrap();
        let corrupt = [0x0a, 0xff];
        let mut batch = WriteBatch::default(); batch.put(&key, &corrupt); db.write(batch, true).unwrap(); db.close().unwrap();
        let mut store = DownloadStore::open(&profile).unwrap();
        assert!(matches!(store.get("bad"), Err(Error::Malformed)));
        assert!(matches!(store.records(), Err(Error::Malformed)));
        assert!(matches!(store.remove("bad"), Err(Error::Malformed)));
        store.close().unwrap();
        let mut db = leveldb::open_db(&profile.join("Default/shared_proto_db"), &ChromiumOptions::default()).unwrap();
        assert_eq!(db.get(&key).unwrap().unwrap().as_ref(), corrupt);
        db.close().unwrap();
        fs::remove_dir_all(profile).unwrap();
        assert!(matches!(Message::parse(&[0x0a, 0xff]), Err(Error::Malformed)));
        assert!(matches!(Message::parse(&[0x0b, 0x0c]), Err(Error::Unsupported)));
        assert!(matches!(decode_path(Some(&[4, 0, 0, 0, 1, 0, 0, 0])), Err(Error::Malformed)));
        assert!(matches!(decode_path(Some(&[4, 0, 0, 0, 255, 255, 255, 255])), Err(Error::Malformed)));
        assert!(DownloadRecord::new(Checkpoint { guid: String::new(), ..checkpoint() }).is_err());
        assert!(matches!(DownloadRecord::new(Checkpoint { state: 4, ..checkpoint() }), Err(Error::Unsupported)));
    }
}
