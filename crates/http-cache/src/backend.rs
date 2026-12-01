//! The cache storage seam. Chromium's `HttpCache` talks to a
//! `disk_cache::Backend`; this module declares the same operations for the
//! candidate and provides the in-memory backend the box drives.
//!
//! Metadata (stream 0) carries the stored response description; the body
//! (stream 1) carries the response bytes. Each operation records itself so the
//! box compares the cache's decisions rather than a private disk layout.

use std::collections::BTreeMap;

pub const META: usize = 0;
pub const BODY: usize = 1;

pub type NetResult<T> = Result<T, i32>;

pub mod error {
    pub const FAILED: i32 = -2;
    pub const UNEXPECTED: i32 = -9;
    pub const INSUFFICIENT_RESOURCES: i32 = -12;
    pub const CACHE_MISS: i32 = -400;
    pub const CACHE_READ_FAILURE: i32 = -401;
    pub const CACHE_WRITE_FAILURE: i32 = -402;
    pub const CACHE_OPEN_FAILURE: i32 = -404;
    pub const CACHE_CREATE_FAILURE: i32 = -405;
    pub const CACHE_DOOM_FAILURE: i32 = -412;
    pub const CACHE_OPEN_OR_CREATE_FAILURE: i32 = -413;
}

/// A scripted backend fault, applied once to the first matching operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fault {
    pub operation: Operation,
    /// Empty matches any key.
    pub key: String,
    pub stream: u8,
    pub at: u32,
    pub error: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    OpenOrCreate,
    Open,
    Create,
    Doom,
    EntryDoom,
    ReadMeta,
    WriteMeta,
    ReadBody,
    WriteBody,
}

impl Operation {
    pub fn name(self) -> &'static str {
        match self {
            Operation::OpenOrCreate => "open_or_create",
            Operation::Open => "open",
            Operation::Create => "create",
            Operation::Doom => "doom",
            Operation::EntryDoom => "entry_doom",
            Operation::ReadMeta => "read_meta",
            Operation::WriteMeta => "write_meta",
            Operation::ReadBody => "read_body",
            Operation::WriteBody => "write_body",
        }
    }

    pub fn from_wire(value: u8) -> Option<Operation> {
        Some(match value {
            0 => Operation::OpenOrCreate,
            1 => Operation::Open,
            2 => Operation::Create,
            3 => Operation::Doom,
            4 => Operation::EntryDoom,
            5 => Operation::ReadMeta,
            6 => Operation::WriteMeta,
            7 => Operation::ReadBody,
            8 => Operation::WriteBody,
            _ => return None,
        })
    }

    fn stream(self) -> Option<u8> {
        match self {
            Operation::ReadMeta | Operation::WriteMeta => Some(META as u8),
            Operation::ReadBody | Operation::WriteBody => Some(BODY as u8),
            _ => None,
        }
    }
}

/// A backend operation, in the order the cache performed it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Opened { operation: Operation, key: String, created: bool },
    Failed { operation: Operation, key: String, error: i32 },
    Doomed { key: String },
    EntryDoomed { key: String },
    Fault { operation: Operation, key: String, error: i32 },
}

#[derive(Debug)]
pub struct Entry {
    pub meta: Vec<u8>,
    pub body: Vec<u8>,
    pub last_used: i64,
}

impl Entry {
    fn size(&self, key: &str) -> i64 {
        (key.len() + self.meta.len() + self.body.len()) as i64
    }
}

pub trait Backend {
    fn open_or_create(&mut self, key: &str, now: i64) -> NetResult<bool>;
    fn open(&mut self, key: &str, now: i64) -> NetResult<()>;
    fn create(&mut self, key: &str, now: i64) -> NetResult<()>;
    fn doom(&mut self, key: &str) -> NetResult<()>;
    fn doom_entry(&mut self, key: &str) -> NetResult<()>;
    fn read(&mut self, key: &str, stream: u8, offset: u64, length: usize, now: i64) -> NetResult<Vec<u8>>;
    fn write(&mut self, key: &str, stream: u8, offset: u64, bytes: &[u8], truncate: bool) -> NetResult<usize>;
    fn max_file_size(&self) -> i64;
    fn keys(&self) -> Vec<String>;
    fn entry(&self, key: &str) -> Option<&Entry>;
    fn events(&self) -> &[Event];
    fn clear_events(&mut self);
    fn add_fault(&mut self, fault: Fault);
}

/// The in-memory backend. Entries are held by key and the least recently used
/// entry is dropped when the store outgrows its byte budget. As with
/// `MemBackendImpl`, the largest writable stream is an eighth of that budget
/// and an entry that is being written is not a candidate for eviction.
#[derive(Debug)]
pub struct MemoryBackend {
    entries: BTreeMap<String, Entry>,
    max_bytes: i64,
    faults: Vec<Fault>,
    events: Vec<Event>,
}

impl MemoryBackend {
    pub fn new(max_bytes: i64) -> MemoryBackend {
        MemoryBackend { entries: BTreeMap::new(), max_bytes, faults: Vec::new(), events: Vec::new() }
    }

    fn take_fault(&mut self, operation: Operation, key: &str, offset: u64) -> NetResult<()> {
        let stream = operation.stream();
        for fault in &mut self.faults {
            if fault.error == 0 || fault.operation != operation {
                continue;
            }
            if !fault.key.is_empty() && fault.key != key {
                continue;
            }
            if let Some(fault_stream) = stream {
                if fault_stream != fault.stream || offset < u64::from(fault.at) {
                    continue;
                }
            }
            let error = fault.error;
            fault.error = 0;
            self.events.push(Event::Fault { operation, key: key.to_owned(), error });
            return Err(error);
        }
        Ok(())
    }

    fn touch(&mut self, key: &str, now: i64) {
        if let Some(entry) = self.entries.get_mut(key) {
            entry.last_used = now;
        }
    }

    fn current(&self) -> i64 {
        self.entries.iter().map(|(key, entry)| entry.size(key)).sum()
    }

    /// `MemBackendImpl::EvictIfNeeded`: drop ten percent more than the overflow
    /// so insertions do not evict every time. Entries the cache holds open are
    /// skipped, which here is the entry a request is writing.
    fn evict_if_needed(&mut self, held: &str) {
        if self.current() <= self.max_bytes {
            return;
        }
        let target = self.max_bytes - (self.max_bytes / 10);
        while self.current() > target {
            let Some(victim) = self
                .entries
                .iter()
                .filter(|(key, _)| key.as_str() != held)
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            self.entries.remove(&victim);
        }
    }

    fn store_entry(&mut self, key: &str, now: i64, created_event: Option<Operation>) {
        self.entries.insert(key.to_owned(), Entry { meta: Vec::new(), body: Vec::new(), last_used: now });
        self.evict_if_needed(key);
        if let Some(operation) = created_event {
            self.events.push(Event::Opened { operation, key: key.to_owned(), created: true });
        }
    }
}

impl Backend for MemoryBackend {
    fn add_fault(&mut self, fault: Fault) {
        self.faults.push(fault);
    }

    fn open_or_create(&mut self, key: &str, now: i64) -> NetResult<bool> {
        self.take_fault(Operation::OpenOrCreate, key, 0)?;
        if self.entries.contains_key(key) {
            self.touch(key, now);
            self.events.push(Event::Opened { operation: Operation::OpenOrCreate, key: key.to_owned(), created: false });
            return Ok(false);
        }
        self.store_entry(key, now, Some(Operation::OpenOrCreate));
        Ok(true)
    }

    fn open(&mut self, key: &str, now: i64) -> NetResult<()> {
        self.take_fault(Operation::Open, key, 0)?;
        if !self.entries.contains_key(key) {
            self.events.push(Event::Failed { operation: Operation::Open, key: key.to_owned(), error: error::FAILED });
            return Err(error::FAILED);
        }
        self.touch(key, now);
        self.events.push(Event::Opened { operation: Operation::Open, key: key.to_owned(), created: false });
        Ok(())
    }

    fn create(&mut self, key: &str, now: i64) -> NetResult<()> {
        self.take_fault(Operation::Create, key, 0)?;
        if self.entries.contains_key(key) {
            self.events.push(Event::Failed { operation: Operation::Create, key: key.to_owned(), error: error::FAILED });
            return Err(error::FAILED);
        }
        self.store_entry(key, now, Some(Operation::Create));
        Ok(())
    }

    fn doom(&mut self, key: &str) -> NetResult<()> {
        let fault = self.take_fault(Operation::Doom, key, 0);
        self.events.push(Event::Doomed { key: key.to_owned() });
        if fault.is_err() {
            return fault;
        }
        if self.entries.remove(key).is_none() {
            return Err(error::FAILED);
        }
        Ok(())
    }

    fn doom_entry(&mut self, key: &str) -> NetResult<()> {
        self.take_fault(Operation::EntryDoom, key, 0)?;
        self.events.push(Event::EntryDoomed { key: key.to_owned() });
        if self.entries.remove(key).is_none() {
            return Err(error::FAILED);
        }
        Ok(())
    }

    fn read(&mut self, key: &str, stream: u8, offset: u64, length: usize, now: i64) -> NetResult<Vec<u8>> {
        let operation = if stream == META as u8 { Operation::ReadMeta } else { Operation::ReadBody };
        self.take_fault(operation, key, offset)?;
        let Some(entry) = self.entries.get(key) else { return Err(error::FAILED) };
        let data = if stream == META as u8 { &entry.meta } else { &entry.body };
        let offset = offset as usize;
        if offset > data.len() {
            return Err(error::FAILED);
        }
        let end = (offset + length).min(data.len());
        let result = data[offset..end].to_vec();
        self.touch(key, now);
        Ok(result)
    }

    fn write(&mut self, key: &str, stream: u8, offset: u64, bytes: &[u8], truncate: bool) -> NetResult<usize> {
        let operation = if stream == META as u8 { Operation::WriteMeta } else { Operation::WriteBody };
        self.take_fault(operation, key, offset)?;
        let max_file_size = self.max_file_size();
        let end_offset = offset + bytes.len() as u64;
        if max_file_size < 0 || end_offset > max_file_size as u64 {
            return Err(error::FAILED);
        }
        let offset = offset as usize;
        let Some(entry) = self.entries.get_mut(key) else { return Err(error::FAILED) };
        let data = if stream == META as u8 { &mut entry.meta } else { &mut entry.body };
        let original = data.len();
        if truncate {
            data.truncate(offset);
        }
        if data.len() < offset {
            data.resize(offset, 0);
        }
        let end = offset + bytes.len();
        if data.len() < end {
            data.resize(end, 0);
        }
        data[offset..end].copy_from_slice(bytes);
        let grew = data.len() as i64 - original as i64;
        if grew > 0 {
            self.evict_if_needed(key);
            if self.current() > self.max_bytes {
                let entry = self.entries.get_mut(key).expect("the written entry exists");
                let data = if stream == META as u8 { &mut entry.meta } else { &mut entry.body };
                data.truncate(original);
                return Err(error::INSUFFICIENT_RESOURCES);
            }
        }
        Ok(bytes.len())
    }

    fn max_file_size(&self) -> i64 {
        self.max_bytes / 8
    }

    fn keys(&self) -> Vec<String> {
        self.entries.keys().cloned().collect()
    }

    fn entry(&self, key: &str) -> Option<&Entry> {
        self.entries.get(key)
    }

    fn events(&self) -> &[Event] {
        &self.events
    }

    fn clear_events(&mut self) {
        self.events.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_doomed_entry_is_gone_and_reported() {
        let mut backend = MemoryBackend::new(1 << 20);
        assert_eq!(backend.open_or_create("k", 0), Ok(true));
        assert_eq!(backend.write("k", BODY as u8, 0, b"abc", true), Ok(3));
        assert_eq!(backend.doom_entry("k"), Ok(()));
        assert!(backend.entry("k").is_none());
        assert!(matches!(backend.events().last(), Some(Event::EntryDoomed { .. })));
    }

    #[test]
    fn a_fault_fires_once_and_names_its_operation() {
        let mut backend = MemoryBackend::new(1 << 20);
        backend.add_fault(Fault { operation: Operation::WriteBody, key: String::new(), stream: BODY as u8, at: 2, error: error::CACHE_WRITE_FAILURE });
        backend.open_or_create("k", 0).unwrap();
        assert_eq!(backend.write("k", BODY as u8, 0, b"ab", true), Ok(2));
        assert_eq!(backend.write("k", BODY as u8, 2, b"cd", true), Err(error::CACHE_WRITE_FAILURE));
        assert_eq!(backend.write("k", BODY as u8, 2, b"cd", true), Ok(2));
    }

    #[test]
    fn a_write_is_refused_past_the_largest_stream() {
        let mut backend = MemoryBackend::new(400);
        backend.open_or_create("k", 0).unwrap();
        assert_eq!(backend.max_file_size(), 50);
        assert_eq!(backend.write("k", BODY as u8, 0, &[0; 60], true), Err(error::FAILED));
        assert_eq!(backend.write("k", BODY as u8, 0, &[0; 40], true), Ok(40));
    }

    #[test]
    fn the_least_recently_used_entry_is_evicted_first() {
        let mut backend = MemoryBackend::new(20_000);
        for index in 0..10 {
            let key = format!("{index}");
            backend.open_or_create(&key, index).unwrap();
            backend.write(&key, BODY as u8, 0, &[0; 2_000], true).unwrap();
        }
        assert!(backend.entry("0").is_none());
        assert!(backend.entry("1").is_none());
        assert!(backend.entry("2").is_some());
        assert!(backend.entry("9").is_some());
    }
}
