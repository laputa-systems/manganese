use std::io::{self, Read};

use http_cache::simple::{SimpleCache, SparseRange, SparseStreams, Streams};
use serde::{Deserialize, Serialize};

use super::{Client, Request};

#[derive(Debug)]
pub(crate) enum Disk {
    Local(SimpleCache),
    Worker(Client),
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Operation {
    Configure(Vec<u8>),
    Read(String),
    ReadSparse(String),
    Write(String),
    WriteSparse(String),
    Doom(String),
    Clear,
}

fn encode(metadata: &[u8], body: &[u8]) -> io::Result<Vec<u8>> {
    let length = u32::try_from(metadata.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
    Ok([&length.to_le_bytes()[..], metadata, body].concat())
}

fn encode_sparse(metadata: &[u8], ranges: &[SparseRange]) -> io::Result<Vec<u8>> {
    let mut bytes = encode(metadata, &[])?;
    for range in ranges {
        let length = u32::try_from(range.bytes.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
        bytes.extend(range.offset.to_le_bytes());
        bytes.extend(length.to_le_bytes());
        bytes.extend_from_slice(&range.bytes);
    }
    Ok(bytes)
}

fn take_bytes<'a>(input: &mut &'a [u8]) -> io::Result<&'a [u8]> {
    let mut size = [0; 4];
    input.read_exact(&mut size)?;
    let length = u32::from_le_bytes(size);
    Ok(input.split_off(..length as usize).ok_or(io::ErrorKind::InvalidData)?)
}

fn decode_sparse(mut input: &[u8]) -> io::Result<SparseStreams> {
    let metadata = take_bytes(&mut input)?.to_vec();
    let mut ranges = Vec::new();
    while !input.is_empty() {
        let mut start = [0; 8];
        input.read_exact(&mut start)?;
        let offset = u64::from_le_bytes(start);
        let bytes = take_bytes(&mut input)?;
        if bytes.is_empty() { return Err(io::ErrorKind::InvalidData.into()); }
        ranges.push(SparseRange { offset, bytes: bytes.to_vec() });
    }
    Ok(SparseStreams { metadata, ranges })
}

impl Disk {
    pub(crate) fn read(&self, key: &str) -> io::Result<Option<Streams>> {
        match self {
            Self::Local(cache) => cache.read(key),
            Self::Worker(client) => {
                let reply = client.call(Request::Cache(Operation::Read(key.into())), &[])?;
                if reply.is_empty() { return Ok(None); }
                let mut body = reply.as_slice();
                let metadata = take_bytes(&mut body)?.to_vec();
                Ok(Some(Streams { metadata, body: body.to_vec() }))
            }
        }
    }

    pub(crate) fn read_sparse(&self, key: &str) -> io::Result<Option<SparseStreams>> {
        match self {
            Self::Local(cache) => cache.read_sparse(key),
            Self::Worker(client) => {
                let reply = client.call(Request::Cache(Operation::ReadSparse(key.into())), &[])?;
                if reply.is_empty() { return Ok(None); }
                decode_sparse(&reply).map(Some)
            }
        }
    }

    pub(crate) fn write(&self, key: &str, metadata: &[u8], body: &[u8]) -> io::Result<()> {
        match self {
            Self::Local(cache) => cache.write(key, metadata, body),
            Self::Worker(client) => client.call(Request::Cache(Operation::Write(key.into())), &encode(metadata, body)?).map(drop),
        }
    }

    pub(crate) fn write_sparse(&self, key: &str, metadata: &[u8], ranges: &[SparseRange]) -> io::Result<()> {
        match self {
            Self::Local(cache) => cache.write_sparse(key, metadata, ranges),
            Self::Worker(client) => client.call(Request::Cache(Operation::WriteSparse(key.into())), &encode_sparse(metadata, ranges)?).map(drop),
        }
    }

    pub(crate) fn doom(&self, key: &str) -> io::Result<()> {
        match self {
            Self::Local(cache) => cache.doom(key),
            Self::Worker(client) => client.call(Request::Cache(Operation::Doom(key.into())), &[]).map(drop),
        }
    }

    pub(crate) fn clear(&self) -> io::Result<()> {
        match self {
            Self::Local(cache) => cache.clear(),
            Self::Worker(client) => client.call(Request::Cache(Operation::Clear), &[]).map(drop),
        }
    }
}

pub(super) fn execute(slot: &mut Option<SimpleCache>, op: Operation, mut data: &[u8]) -> io::Result<Vec<u8>> {
    if let Operation::Configure(name) = op {
        if slot.is_some() { return Err(io::ErrorKind::AlreadyExists.into()); }
        *slot = Some(SimpleCache::brokered(super::path(name))?);
        return Ok(Vec::new());
    }
    let cache = slot.as_ref().ok_or(io::ErrorKind::NotConnected)?;
    match op {
        Operation::Read(key) => {
            if let Some(entry) = cache.read(&key)? { return encode(&entry.metadata, &entry.body); }
        }
        Operation::ReadSparse(key) => {
            if let Some(entry) = cache.read_sparse(&key)? { return encode_sparse(&entry.metadata, &entry.ranges); }
        }
        Operation::Write(key) => {
            let metadata = take_bytes(&mut data)?;
            cache.write(&key, metadata, data)?;
        }
        Operation::WriteSparse(key) => {
            let entry = decode_sparse(data)?;
            cache.write_sparse(&key, &entry.metadata, &entry.ranges)?;
        }
        Operation::Doom(key) => cache.doom(&key)?,
        Operation::Clear => cache.clear()?,
        Operation::Configure(_) => unreachable!(),
    }
    Ok(Vec::new())
}
