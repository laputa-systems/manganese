//! The layout of Chromium's Simple Cache `index-dir/the-real-index`, a `base::Pickle`
//! whose header carries the payload length and CRC.

use std::collections::BTreeMap;

const MAGIC: u64 = 0x656e_7465_7220_796f;
const OLDEST_VERSION: u32 = 8;
const VERSION: u32 = 9;
const WRITE_ON_SHUTDOWN: u32 = 0;
const WRITE_REASONS: u32 = 4;
const PICKLE_HEADER: usize = 8;
const METADATA: usize = 32;
const RECORD: usize = 24;
const TRAILER: usize = 8;
const UNIX_EPOCH_MICROSECONDS: i64 = 11_644_473_600_000_000;

/// Chromium sets this hint on main-frame documents and shared resources.
pub(super) const HIGH_PRIORITY: u8 = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Record {
    pub(super) last_used: u64,
    pub(super) size: u64,
    pub(super) hint: u8,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Index {
    pub(super) records: BTreeMap<u64, Record>,
    /// The cache directory's modification time when the index was written.
    pub(super) directory_modified: i64,
}

/// A file time in the microseconds since 1601 that the index records.
pub(super) fn chromium_time(seconds: i64, nanoseconds: i64) -> i64 {
    seconds.saturating_mul(1_000_000).saturating_add(nanoseconds / 1000).saturating_add(UNIX_EPOCH_MICROSECONDS)
}

pub(super) fn decode(bytes: &[u8]) -> Option<Index> {
    let (header, payload) = bytes.split_at_checked(PICKLE_HEADER)?;
    let mut header = Fields(header);
    if usize::try_from(header.word()?).ok()? != payload.len() || header.word()? != crc32fast::hash(payload) {
        return None;
    }
    let mut fields = Fields(payload);
    let magic = fields.long()?;
    let version = fields.word()?;
    let count = fields.long()?;
    let _cache_size = fields.long()?;
    let reason = fields.word()?;
    if magic != MAGIC || !(OLDEST_VERSION..=VERSION).contains(&version) || reason >= WRITE_REASONS {
        return None;
    }
    let mut records = BTreeMap::new();
    for _ in 0..count {
        let hash = fields.long()?;
        let time = i64::from_le_bytes(fields.long()?.to_le_bytes());
        let packed = fields.long()?;
        if packed >> 38 != 0 { return None; }
        records.insert(hash, Record { last_used: seconds(time), size: (packed >> 8) << 8, hint: packed as u8 & 3 });
    }
    let directory_modified = i64::from_le_bytes(fields.long()?.to_le_bytes());
    Some(Index { records, directory_modified })
}

pub(super) fn encode(records: &BTreeMap<u64, Record>, directory_modified: i64) -> Vec<u8> {
    let mut payload = Vec::with_capacity(METADATA + records.len() * RECORD + TRAILER);
    payload.extend_from_slice(&MAGIC.to_le_bytes());
    payload.extend_from_slice(&VERSION.to_le_bytes());
    payload.extend_from_slice(&(records.len() as u64).to_le_bytes());
    payload.extend_from_slice(&records.values().map(|record| record.size).sum::<u64>().to_le_bytes());
    payload.extend_from_slice(&WRITE_ON_SHUTDOWN.to_le_bytes());
    for (hash, record) in records {
        let time = match record.last_used {
            0 => 0,
            last_used => chromium_time(i64::try_from(last_used).unwrap_or(i64::MAX), 0),
        };
        payload.extend_from_slice(&hash.to_le_bytes());
        payload.extend_from_slice(&time.to_le_bytes());
        payload.extend_from_slice(&(((record.size >> 8) << 8) | u64::from(record.hint)).to_le_bytes());
    }
    payload.extend_from_slice(&directory_modified.to_le_bytes());
    let mut bytes = Vec::with_capacity(PICKLE_HEADER + payload.len());
    bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&crc32fast::hash(&payload).to_le_bytes());
    bytes.append(&mut payload);
    bytes
}

/// Chromium keeps last use in whole seconds and reserves zero for "never".
fn seconds(time: i64) -> u64 {
    if time == 0 { return 0; }
    (time.saturating_sub(UNIX_EPOCH_MICROSECONDS) / 1_000_000).clamp(1, i64::from(u32::MAX)) as u64
}

struct Fields<'a>(&'a [u8]);

impl Fields<'_> {
    fn word(&mut self) -> Option<u32> {
        let (word, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(u32::from_le_bytes(*word))
    }

    fn long(&mut self) -> Option<u64> {
        let (long, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(u64::from_le_bytes(*long))
    }
}
