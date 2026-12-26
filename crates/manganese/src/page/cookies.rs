use std::cell::Cell;
use std::io;
use std::num::{NonZeroU32, NonZeroU64};

use web_page::{CookieError, CookieHooks};
use web_protocol::{CookieFailure, FromPage, MAX_COOKIE, ToPage};

use crate::packet;

// Only one outer command runs on the page thread. Hooks stay in the
// realm between commands, but their authority ends with the command.
thread_local! {
    static CURRENT: Cell<Option<(NonZeroU64, NonZeroU32)>> = const { Cell::new(None) };
}

pub(super) struct Turn(());

impl Turn {
    pub(super) fn begin(id: NonZeroU64) -> io::Result<Self> {
        if CURRENT.get().is_some() { return Err(io::ErrorKind::InvalidData.into()); }
        CURRENT.set(Some((id, NonZeroU32::MIN)));
        Ok(Self(()))
    }
}

impl Drop for Turn {
    fn drop(&mut self) { CURRENT.set(None); }
}

fn next() -> Result<(NonZeroU64, NonZeroU32), CookieError> {
    let (id, serial) = CURRENT.get().ok_or(CookieError::Internal)?;
    if serial.get() > packet::COOKIE_OPERATIONS { return Err(CookieError::Limit); }
    CURRENT.set(Some((id, serial.checked_add(1).ok_or(CookieError::Limit)?)));
    Ok((id, serial))
}

fn exchange(request: FromPage, body: Option<&[u8]>) -> Result<(ToPage, Option<Vec<u8>>), CookieError> {
    let socket = io::stdin();
    packet::reply(&socket, &request, body).map_err(|_| CookieError::Internal)?;
    let (reply, data) = packet::request(&socket).map_err(|_| CookieError::Internal)?;
    reply.validate_cookie_reply(&request).map_err(|_| CookieError::Internal)?;
    if let ToPage::CookieFailed { reason, .. } = reply {
        return Err(match reason {
            CookieFailure::Denied => CookieError::Denied,
            CookieFailure::Limit => CookieError::Limit,
        });
    }
    Ok((reply, data))
}

pub(super) const HOOKS: CookieHooks = CookieHooks { read, write };

fn read() -> Result<String, CookieError> {
    let (id, serial) = next()?;
    let (reply, data) = exchange(FromPage::ReadCookie { id, serial }, None)?;
    let bytes = data.as_deref().ok_or(CookieError::Internal)?;
    reply.cookie_text(bytes).map(str::to_owned).map_err(|_| CookieError::Internal)
}

fn write(line: &str) -> Result<(), CookieError> {
    if line.len() > MAX_COOKIE { return Err(CookieError::Limit); }
    let (id, serial) = next()?;
    let message = FromPage::WriteCookie { id, serial, bytes: line.len() as u32 };
    exchange(message, Some(line.as_bytes()))?;
    Ok(())
}

#[test]
fn serials_expire_with_the_command_even_after_exhaustion() {
    assert!(matches!(next(), Err(CookieError::Internal)));
    let id = NonZeroU64::MIN;
    {
        let _turn = Turn::begin(id).unwrap();
        assert!(Turn::begin(id).is_err());
        assert!(matches!(write(&"x".repeat(MAX_COOKIE + 1)), Err(CookieError::Limit)));
        for serial in 1..=packet::COOKIE_OPERATIONS {
            assert_eq!(next().unwrap(), (id, NonZeroU32::new(serial).unwrap()));
        }
        assert!(matches!(next(), Err(CookieError::Limit)));
    }
    assert!(matches!(read(), Err(CookieError::Internal)));
    let new = id.checked_add(1).unwrap();
    let _turn = Turn::begin(new).unwrap();
    assert_eq!(next().unwrap(), (new, NonZeroU32::MIN));
}
