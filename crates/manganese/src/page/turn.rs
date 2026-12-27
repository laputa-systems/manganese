use std::cell::Cell;
use std::io;
use std::num::{NonZeroU32, NonZeroU64};

use web_page::{CookieError, StorageError};

use crate::packet;

// Hooks live in the realm across commands. Only the page thread executing
// the current command may use its authority, with independent serials.
#[derive(Clone, Copy)]
struct Pending {
    id: NonZeroU64,
    cookie: NonZeroU32,
    storage: NonZeroU32,
    remaining: usize,
}

thread_local! {
    static CURRENT: Cell<Option<Pending>> = const { Cell::new(None) };
}

pub(super) struct Turn(());

impl Turn {
    pub(super) fn begin(id: NonZeroU64) -> io::Result<Self> {
        if CURRENT.get().is_some() { return Err(io::ErrorKind::InvalidData.into()); }
        CURRENT.set(Some(Pending {
            id, cookie: NonZeroU32::MIN, storage: NonZeroU32::MIN, remaining: web_page::MAX_PAGE_BYTES,
        }));
        Ok(Self(()))
    }
}

impl Drop for Turn {
    fn drop(&mut self) { CURRENT.set(None); }
}

pub(super) fn next_cookie() -> Result<(NonZeroU64, NonZeroU32), CookieError> {
    let mut turn = CURRENT.get().ok_or(CookieError::Internal)?;
    let serial = turn.cookie;
    if serial.get() > packet::COOKIE_OPERATIONS { return Err(CookieError::Limit); }
    turn.cookie = serial.checked_add(1).ok_or(CookieError::Limit)?;
    CURRENT.set(Some(turn));
    Ok((turn.id, serial))
}

pub(super) fn next_storage(bytes: usize) -> Result<(NonZeroU64, NonZeroU32), StorageError> {
    let mut turn = CURRENT.get().ok_or(StorageError::Internal)?;
    let serial = turn.storage;
    if serial.get() > packet::STORAGE_OPERATIONS { return Err(StorageError::Limit); }
    turn.remaining = turn.remaining.checked_sub(bytes).ok_or(StorageError::Limit)?;
    turn.storage = serial.checked_add(1).ok_or(StorageError::Limit)?;
    CURRENT.set(Some(turn));
    Ok((turn.id, serial))
}

pub(super) fn storage_reply(bytes: usize) -> Result<(), StorageError> {
    let mut turn = CURRENT.get().ok_or(StorageError::Internal)?;
    turn.remaining = turn.remaining.checked_sub(bytes).ok_or(StorageError::Internal)?;
    CURRENT.set(Some(turn));
    Ok(())
}

#[test]
fn storage_and_cookies_have_independent_serials_and_one_authority_lifetime() {
    assert!(matches!(next_storage(0), Err(StorageError::Internal)));
    let id = NonZeroU64::MIN;
    {
        let _turn = Turn::begin(id).unwrap();
        assert_eq!(next_storage(2).unwrap(), (id, NonZeroU32::MIN));
        assert_eq!(next_cookie().unwrap(), (id, NonZeroU32::MIN));
        storage_reply(web_page::MAX_PAGE_BYTES - 4).unwrap();
        assert_eq!(next_storage(2).unwrap().1.get(), 2);
        assert!(matches!(next_storage(2), Err(StorageError::Limit)));
        assert!(matches!(storage_reply(2), Err(StorageError::Internal)));
        for serial in 3..=packet::STORAGE_OPERATIONS {
            assert_eq!(next_storage(0).unwrap().1.get(), serial);
        }
        assert!(matches!(next_storage(0), Err(StorageError::Limit)));
        assert_eq!(next_cookie().unwrap().1.get(), 2);
    }
    assert!(matches!(storage_reply(0), Err(StorageError::Internal)));
    let new = id.checked_add(1).unwrap();
    let _turn = Turn::begin(new).unwrap();
    assert_eq!(next_storage(2).unwrap(), (new, NonZeroU32::MIN));
}
