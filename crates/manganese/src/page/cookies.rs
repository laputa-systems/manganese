use std::io;

use web_page::{CookieError, CookieHooks};
use web_protocol::{CookieFailure, FromPage, MAX_COOKIE, ToPage};

use super::turn::next_cookie;
use crate::packet;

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
    let (id, serial) = next_cookie()?;
    let (reply, data) = exchange(FromPage::ReadCookie { id, serial }, None)?;
    let bytes = data.as_deref().ok_or(CookieError::Internal)?;
    reply.cookie_text(bytes).map(str::to_owned).map_err(|_| CookieError::Internal)
}

fn write(line: &str) -> Result<(), CookieError> {
    if line.len() > MAX_COOKIE { return Err(CookieError::Limit); }
    let (id, serial) = next_cookie()?;
    let message = FromPage::WriteCookie { id, serial, bytes: line.len() as u32 };
    exchange(message, Some(line.as_bytes()))?;
    Ok(())
}

#[test]
fn serials_expire_with_the_command_even_after_exhaustion() {
    use super::turn::Turn;
    use std::num::{NonZeroU32, NonZeroU64};

    assert!(matches!(next_cookie(), Err(CookieError::Internal)));
    let id = NonZeroU64::MIN;
    {
        let _turn = Turn::begin(id).unwrap();
        assert!(Turn::begin(id).is_err());
        assert!(matches!(write(&"x".repeat(MAX_COOKIE + 1)), Err(CookieError::Limit)));
        for serial in 1..=packet::COOKIE_OPERATIONS {
            assert_eq!(next_cookie().unwrap(), (id, NonZeroU32::new(serial).unwrap()));
        }
        assert!(matches!(next_cookie(), Err(CookieError::Limit)));
    }
    assert!(matches!(read(), Err(CookieError::Internal)));
    let new = id.checked_add(1).unwrap();
    let _turn = Turn::begin(new).unwrap();
    assert_eq!(next_cookie().unwrap(), (new, NonZeroU32::MIN));
}
