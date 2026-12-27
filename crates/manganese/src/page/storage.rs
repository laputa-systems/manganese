use std::io;

use js_engine::Buf;
use web_page::{StorageError, StorageHooks};
use web_protocol::{FromPage, MAX_STORAGE_BYTES, StorageRequest, StorageResult, ToPage, Utf16};

use super::turn;
use crate::packet;

pub(super) const HOOKS: StorageHooks = StorageHooks { length, key, get, set, remove, clear };

type Result<T> = std::result::Result<T, StorageError>;

fn exchange(request: StorageRequest, body: Option<&[u8]>) -> Result<(StorageResult, Option<Vec<u8>>)> {
    let (id, serial) = turn::next_storage(body.map_or(0, <[u8]>::len))?;
    let socket = io::stdin();
    let message = FromPage::LocalStorage { id, serial, request };
    packet::reply(&socket, &message, body).map_err(|_| StorageError::Internal)?;
    let (reply, data) = packet::request(&socket).map_err(|_| StorageError::Internal)?;
    reply.validate_storage_reply(&message).map_err(|_| StorageError::Internal)?;
    let ToPage::StorageResult { result, .. } = reply else { return Err(StorageError::Internal); };
    match result {
        StorageResult::Denied => Err(StorageError::Denied),
        StorageResult::Quota => Err(StorageError::Quota),
        StorageResult::Limit => Err(StorageError::Limit),
        StorageResult::Internal => Err(StorageError::Internal),
        _ => {
            if let Some(bytes) = &data { turn::storage_reply(bytes.len())?; }
            Ok((result, data))
        }
    }
}

fn length() -> Result<u32> {
    match exchange(StorageRequest::Length, None)? {
        (StorageResult::Length(count), None) => Ok(count),
        _ => Err(StorageError::Internal),
    }
}

fn read(request: StorageRequest, body: Option<&[u8]>) -> Result<Option<Buf<u16>>> {
    match exchange(request, body)? {
        (StorageResult::Missing, None) => Ok(None),
        (StorageResult::Text { .. }, Some(data)) => {
            let mut text = Buf::new();
            for unit in Utf16::Storage.decode(&data).map_err(|_| StorageError::Internal)? {
                text.push(unit);
            }
            Ok(Some(text))
        }
        _ => Err(StorageError::Internal),
    }
}

fn key(index: u32) -> Result<Option<Buf<u16>>> {
    read(StorageRequest::Key { index }, None)
}

fn get(name: &[u16]) -> Result<Option<Buf<u16>>> {
    let bytes = Utf16::Storage.encode(name).map_err(|_| StorageError::Limit)?;
    read(StorageRequest::Get { key_bytes: bytes.len() as u32 }, Some(&bytes))
}

fn write(request: StorageRequest, body: Option<&[u8]>) -> Result<()> {
    match exchange(request, body)? {
        (StorageResult::Done, None) => Ok(()),
        _ => Err(StorageError::Internal),
    }
}

fn set(name: &[u16], value: &[u16]) -> Result<()> {
    if name.len().saturating_add(value.len()) > MAX_STORAGE_BYTES / 2 {
        return Err(StorageError::Quota);
    }
    let mut bytes = Utf16::Storage.encode(name).map_err(|_| StorageError::Limit)?;
    let key_bytes = bytes.len() as u32;
    let value = Utf16::Storage.encode(value).map_err(|_| StorageError::Limit)?;
    let value_bytes = value.len() as u32;
    bytes.extend_from_slice(&value);
    write(StorageRequest::Set { key_bytes, value_bytes }, Some(&bytes))
}

fn remove(name: &[u16]) -> Result<()> {
    let bytes = Utf16::Storage.encode(name).map_err(|_| StorageError::Limit)?;
    write(StorageRequest::Remove { key_bytes: bytes.len() as u32 }, Some(&bytes))
}

fn clear() -> Result<()> { write(StorageRequest::Clear, None) }

#[test]
fn stored_hooks_cannot_address_the_browser_outside_a_turn() {
    assert!(matches!(length(), Err(StorageError::Internal)));
    assert!(matches!(key(0), Err(StorageError::Internal)));
    assert!(matches!(get(&[]), Err(StorageError::Internal)));
    assert!(matches!(set(&[], &[]), Err(StorageError::Internal)));
    assert!(matches!(remove(&[]), Err(StorageError::Internal)));
    assert!(matches!(clear(), Err(StorageError::Internal)));
}
