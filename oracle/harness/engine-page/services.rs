//! Synchronous LibWeb callbacks. The outer protocol message owns all authority.
use std::cell::RefCell;
use std::ffi::c_void;
use std::io;
use std::num::NonZeroU32;

use web_protocol::{CookieFailure, Destination, FromPage, MAX_COOKIE, MAX_REFERENCE, MAX_STORAGE_BYTES,
    LockCommand, LockMode, StorageRequest, StorageResult, ToPage, Utf16};
use super::packet;

#[cfg(feature = "embedded")]
#[path = "image.rs"]
mod image;

#[cfg(feature = "embedded")]
#[path = "jpeg.rs"]
mod jpeg;

#[cfg(feature = "embedded")]
#[path = "webp.rs"]
mod webp;

// The browser enforces these independently in packet.rs and web_page::MAX_PAGE_BYTES.
const BYTES: usize = 64 << 20;
const STORAGE_OPERATIONS: u32 = 16_384;

#[derive(Clone, Copy)]
enum Operation {
    ReadCookie,
    WriteCookie,
    Length,
    Key,
    Get,
    Set,
    Remove,
    Clear,
    ExtensionGet,
    ExtensionSet,
    QueryActiveTab,
    OpenExtensionOptions,
    Acquire(LockMode),
    LockAbort,
    LockRelease,
    LockRetire,
    LockQuery,
}

impl TryFrom<u32> for Operation {
    type Error = Error;

    fn try_from(value: u32) -> Result<Self, Error> {
        match value {
            0 => Ok(Self::ReadCookie),
            1 => Ok(Self::WriteCookie),
            2 => Ok(Self::Length),
            3 => Ok(Self::Key),
            4 => Ok(Self::Get),
            5 => Ok(Self::Set),
            6 => Ok(Self::Remove),
            7 => Ok(Self::Clear),
            8 => Ok(Self::ExtensionGet),
            9 => Ok(Self::ExtensionSet),
            10 => Ok(Self::QueryActiveTab),
            11 => Ok(Self::OpenExtensionOptions),
            12 => Ok(Self::Acquire(LockMode::Exclusive)),
            13 => Ok(Self::Acquire(LockMode::Shared)),
            14 => Ok(Self::Acquire(LockMode::TryExclusive)),
            15 => Ok(Self::Acquire(LockMode::TryShared)),
            16 => Ok(Self::Acquire(LockMode::Steal)),
            17 => Ok(Self::LockAbort),
            18 => Ok(Self::LockRelease),
            19 => Ok(Self::LockRetire),
            20 => Ok(Self::LockQuery),
            _ => Err(Error::Internal),
        }
    }
}

impl Operation {
    fn lock(self, index: u32, name: &[u16], label: &[u16]) -> Result<(LockCommand, Option<Vec<u8>>), Error> {
        let number = || NonZeroU32::new(index).ok_or(Error::Internal);
        let encode = |text| Utf16::Storage.encode(text).map_err(|_| Error::Limit);
        let empty = name.is_empty() && label.is_empty();
        match self {
            Self::Acquire(mode) => {
                let mut bytes = encode(name)?;
                let name_bytes = bytes.len() as u32;
                let client = encode(label)?;
                let client_bytes = client.len() as u32;
                bytes.extend_from_slice(&client);
                Ok((LockCommand::Acquire { number: number()?, mode, name_bytes, client_bytes }, Some(bytes)))
            }
            Self::LockAbort if empty => Ok((LockCommand::Abort(number()?), None)),
            Self::LockRelease if empty => Ok((LockCommand::Release(number()?), None)),
            Self::LockRetire if index == 0 && name.is_empty() => {
                let bytes = encode(label)?;
                Ok((LockCommand::Retire { client_bytes: bytes.len() as u32 }, Some(bytes)))
            }
            Self::LockQuery if index == 0 && empty => Ok((LockCommand::Query, None)),
            _ => Err(Error::Internal),
        }
    }
}

#[repr(C)]
struct Request {
    operation: u32,
    index: u32,
    key: *const u16,
    key_length: usize,
    value: *const u16,
    value_length: usize,
    session_storage: u32,
}

type Text = unsafe extern "C" fn(*mut c_void, *const u16, usize) -> bool;
type Send = unsafe extern "C" fn(&Request, *mut c_void, Text) -> i32;
type Sink = unsafe extern "C" fn(*mut c_void, *const u8, usize) -> bool;
#[cfg(feature = "embedded")]
type CanvasEncoder = unsafe extern "C" fn(*const u8, u32, u32, u8, *mut c_void, Sink) -> bool;
type Fetch = unsafe extern "C" fn(u32, *const u8, usize, *mut c_void, Sink) -> Option<NonZeroU32>;

unsafe extern "C" {
    unsafe fn lb_install_services(send: Option<Send>) -> bool;
    unsafe fn lb_install_resources(fetch: Fetch) -> bool;
    #[cfg(feature = "embedded")]
    unsafe fn lb_install_recorded_assets(fetch: Fetch) -> bool;
    #[cfg(feature = "embedded")]
    unsafe fn lb_install_canvas_codecs(
        blank: extern "C" fn(usize) -> i32,
        jpeg: CanvasEncoder,
        webp: CanvasEncoder,
    ) -> bool;
    #[cfg(feature = "embedded")]
    unsafe fn lb_install_image_decoder(
        decode: unsafe extern "C" fn(*const u8, usize, *mut u32, *mut u32) -> i32,
    ) -> bool;
}

#[repr(i32)]
enum Error {
    Missing = -1,
    Denied = -2,
    Quota = -3,
    Limit = -4,
    Internal = -5,
}

struct Pending {
    parent: ToPage,
    fetch: NonZeroU32,
    cookie: NonZeroU32,
    storage: NonZeroU32,
    remaining: usize,
}

thread_local! {
    static CURRENT: RefCell<Option<Pending>> = const { RefCell::new(None) };
}

pub(in super::super) struct Turn(());

impl Turn {
    pub(in super::super) fn begin(parent: &ToPage) -> io::Result<Self> {
        CURRENT.with_borrow_mut(|slot| {
            if slot.is_some() { return Err(io::ErrorKind::InvalidData.into()); }
            *slot = Some(Pending {
                parent: parent.clone(), fetch: NonZeroU32::MIN, cookie: NonZeroU32::MIN,
                storage: NonZeroU32::MIN, remaining: BYTES,
            });
            Ok(Self(()))
        })
    }
}

impl Drop for Turn {
    fn drop(&mut self) { CURRENT.set(None); }
}

pub(in super::super) fn install_storage() -> io::Result<()> {
    // SAFETY: The probe installs this process-lifetime callback on its initial thread before page input.
    if !unsafe { lb_install_services(Some(send)) } {
        return Err(io::Error::other("service installation failed"));
    }
    Ok(())
}

pub(super) fn install() -> io::Result<()> {
    install_storage()?;
    // SAFETY: The loader borrows fetch for the process lifetime and has not received input yet.
    if !unsafe { lb_install_resources(fetch) } {
        return Err(io::Error::other("resource installation failed"));
    }
    #[cfg(feature = "embedded")]
    {
        // SAFETY: The loader borrows fetch for the process lifetime. The browser
        // verifies recorded responses before delivering bytes for these destinations.
        if !unsafe { lb_install_recorded_assets(fetch) } {
            return Err(io::Error::other("recorded asset installation failed"));
        }
        // SAFETY: The decoder outlives LibWeb and consumes each input synchronously.
        if !unsafe { lb_install_image_decoder(image::decode) } {
            return Err(io::Error::other("image decoder installation failed"));
        }
        // SAFETY: The callbacks outlive LibWeb. No pixel or stream pointer escapes a callback.
        if !unsafe { lb_install_canvas_codecs(image::blank, jpeg::encode, webp::encode) } {
            return Err(io::Error::other("canvas installation failed"));
        }
    }
    Ok(())
}

unsafe extern "C" fn fetch(kind: u32, path: *const u8, len: usize, context: *mut c_void, emit: Sink) -> Option<NonZeroU32> {
    if path.is_null() || len > MAX_REFERENCE { return None; }
    // SAFETY: the loader lends the complete path bytes until fetch returns.
    let bytes = unsafe { std::slice::from_raw_parts(path, len) };
    let reference = std::str::from_utf8(bytes).ok()?;
    let destination = match kind {
        0 => Destination::Style,
        1 => Destination::ClassicScript,
        #[cfg(feature = "embedded")]
        2 => Destination::Image,
        #[cfg(feature = "embedded")]
        3 => Destination::ChildDocument,
        #[cfg(feature = "embedded")]
        4 => Destination::Font,
        #[cfg(feature = "embedded")]
        5 => Destination::Style,
        #[cfg(feature = "embedded")]
        6 => Destination::ClassicScript,
        _ => return None,
    };
    CURRENT.with(|slot| {
        let mut slot = slot.try_borrow_mut().ok()?;
        let turn = slot.as_mut()?;
        let serial = turn.fetch;
        let request = FromPage::Fetch { id: turn.parent.id(), serial, destination, reference: reference.into() };
        if request.validate_fetch(&turn.parent, serial).is_err() { return None; }
        turn.fetch = serial.checked_add(1)?;
        let Ok((reply, Some(body))) = exchange(&request, None) else { return None; };
        if reply.validate_fetch_reply(&request).is_err() { return None; }
        let ToPage::Fetched { path, .. } = reply else { return None; };
        #[cfg(feature = "embedded")]
        let address;
        #[cfg(feature = "embedded")]
        let reference = match destination {
            Destination::Style | Destination::ClassicScript if matches!(kind, 5 | 6) => {
                address = url_parser::Url::parse(reference).ok()?;
                address.path()
            }
            // Fetched carries a path only. The request serial identifies the complete reference.
            Destination::ChildDocument | Destination::Style | Destination::ClassicScript | Destination::Font =>
                reference.split_once('?').map_or(reference, |(path, _)| path),
            Destination::Image => reference,
        };
        if path != reference { return None; }
        #[cfg(feature = "embedded")]
        let body = if destination == Destination::Font {
            font_sanitize::sanitize_face(&body, 0).ok().filter(|font| font.len() <= 4 << 20)?
        } else { body };
        // SAFETY: the loader supplies a non-null synchronous copy function and its exclusive slot.
        unsafe { emit(context, body.as_ptr(), body.len()) }.then_some(serial)
    })
}

unsafe extern "C" fn send(input: &Request, context: *mut c_void, text: Text) -> i32 {
    CURRENT.with(|slot| {
        let mut slot = slot.try_borrow_mut().map_err(|_| Error::Internal)?;
        let turn = slot.as_mut().ok_or(Error::Internal)?;
        let operation = Operation::try_from(input.operation)?;
        let session = match (input.session_storage, operation) {
            (0, _) => false,
            (1, Operation::Length | Operation::Key | Operation::Get | Operation::Set
                | Operation::Remove | Operation::Clear) => true,
            _ => return Err(Error::Internal),
        };
        if input.key.is_null() || input.value.is_null() { return Err(Error::Internal); }
        if input.key_length.saturating_add(input.value_length) > MAX_STORAGE_BYTES / 2 {
            return Err(if matches!(operation, Operation::Set | Operation::ExtensionSet) { Error::Quota } else { Error::Limit });
        }
        // SAFETY: the matching LibWeb binding lends both bounded spans until this callback returns.
        let key = unsafe { std::slice::from_raw_parts(input.key, input.key_length) };
        // SAFETY: the binding supplies a valid aligned pointer even for the empty slice.
        let value = unsafe { std::slice::from_raw_parts(input.value, input.value_length) };
        let emit = |units: &[u16]| {
            // SAFETY: send owns this output slot for one synchronous call. The sink copies all units.
            if unsafe { text(context, units.as_ptr(), units.len()) } { Ok(0) } else { Err(Error::Internal) }
        };
        match operation {
            Operation::ReadCookie => turn.cookie(None, emit),
            Operation::WriteCookie => {
                if value.len() > MAX_COOKIE { return Err(Error::Limit); }
                let line = String::from_utf16_lossy(value);
                if line.len() > MAX_COOKIE { return Err(Error::Limit); }
                turn.cookie(Some(&line), emit)
            }
            Operation::Length => turn.storage(session, StorageRequest::Length, None, emit),
            Operation::Key => turn.storage(session, StorageRequest::Key { index: input.index }, None, emit),
            Operation::Get | Operation::Set | Operation::Remove => {
                let mut bytes = Utf16::Storage.encode(key).map_err(|_| Error::Limit)?;
                let key_bytes = bytes.len() as u32;
                let request = if let Operation::Set = operation {
                    let encoded = Utf16::Storage.encode(value).map_err(|_| Error::Limit)?;
                    bytes.extend_from_slice(&encoded);
                    StorageRequest::Set { key_bytes, value_bytes: encoded.len() as u32 }
                } else if let Operation::Get = operation {
                    StorageRequest::Get { key_bytes }
                } else {
                    StorageRequest::Remove { key_bytes }
                };
                turn.storage(session, request, Some(&bytes), emit)
            }
            Operation::Clear => turn.storage(session, StorageRequest::Clear, None, emit),
            Operation::Acquire(_) | Operation::LockAbort | Operation::LockRelease |
            Operation::LockRetire | Operation::LockQuery => {
                let (command, data) = operation.lock(input.index, key, value)?;
                let message = FromPage::WebLock { id: turn.parent.id(), serial: turn.storage, command };
                turn.storage_exchange(message, data.as_deref(), emit)
            }
            Operation::QueryActiveTab | Operation::OpenExtensionOptions => {
                if input.index != 0 || !key.is_empty() || !value.is_empty() { return Err(Error::Internal); }
                let id = turn.parent.id();
                let serial = turn.storage;
                let message = match operation {
                    Operation::QueryActiveTab => FromPage::QueryActiveTab { id, serial },
                    Operation::OpenExtensionOptions => FromPage::OpenExtensionOptions { id, serial },
                    _ => return Err(Error::Internal),
                };
                turn.storage_exchange(message, None, emit)
            }
            Operation::ExtensionGet | Operation::ExtensionSet => {
                let id = turn.parent.id();
                let serial = turn.storage;
                let (message, data) = match operation {
                    Operation::ExtensionGet if value.is_empty() =>
                        (FromPage::ReadExtensionSetting { id, serial, bytes: (key.len() * 2) as u32 }, key),
                    Operation::ExtensionSet if key.is_empty() =>
                        (FromPage::WriteExtensionSettings { id, serial, bytes: (value.len() * 2) as u32 }, value),
                    _ => return Err(Error::Internal),
                };
                let bytes = Utf16::Storage.encode(data).map_err(|_| Error::Limit)?;
                turn.storage_exchange(message, Some(&bytes), emit)
            }
        }
    }).unwrap_or_else(|error| error as i32)
}

fn exchange(message: &FromPage, body: Option<&[u8]>) -> Result<(ToPage, Option<Vec<u8>>), Error> {
    let socket = io::stdin();
    packet::reply(&socket, message, body).map_err(|_| Error::Internal)?;
    packet::request(&socket).map_err(|_| Error::Internal)
}

impl Pending {
    fn cookie(&mut self, line: Option<&str>, emit: impl FnOnce(&[u16]) -> Result<i32, Error>) -> Result<i32, Error> {
        let id = self.parent.id();
        let serial = self.cookie;
        if serial.get() as usize > BYTES / MAX_COOKIE { return Err(Error::Limit); }
        let message = match line {
            Some(text) => FromPage::WriteCookie { id, serial, bytes: text.len() as u32 },
            None => FromPage::ReadCookie { id, serial },
        };
        message.validate_cookie(&self.parent, serial).map_err(|_| Error::Internal)?;
        self.cookie = serial.checked_add(1).ok_or(Error::Limit)?;
        let (reply, data) = exchange(&message, line.map(str::as_bytes))?;
        reply.validate_cookie_reply(&message).map_err(|_| Error::Internal)?;
        match reply {
            ToPage::CookieFailed { reason: CookieFailure::Denied, .. } => Err(Error::Denied),
            ToPage::CookieFailed { reason: CookieFailure::Limit, .. } => Err(Error::Limit),
            _ if line.is_some() => Ok(0),
            _ => {
                let bytes = data.as_deref().ok_or(Error::Internal)?;
                let value = reply.cookie_text(bytes).map_err(|_| Error::Internal)?;
                emit(&value.encode_utf16().collect::<Vec<_>>())
            }
        }
    }

    fn storage(&mut self, session: bool, request: StorageRequest, bytes: Option<&[u8]>,
        emit: impl FnOnce(&[u16]) -> Result<i32, Error>) -> Result<i32, Error> {
        let id = self.parent.id();
        let serial = self.storage;
        let message = if session {
            FromPage::SessionStorage { id, serial, request }
        } else {
            FromPage::LocalStorage { id, serial, request }
        };
        self.storage_exchange(message, bytes, emit)
    }

    fn storage_exchange(&mut self, message: FromPage, bytes: Option<&[u8]>,
        emit: impl FnOnce(&[u16]) -> Result<i32, Error>) -> Result<i32, Error> {
        let serial = self.storage;
        if serial.get() > STORAGE_OPERATIONS { return Err(Error::Limit); }
        message.validate_storage(&self.parent, serial).map_err(|_| Error::Internal)?;
        self.remaining = self.remaining.checked_sub(bytes.map_or(0, <[u8]>::len)).ok_or(Error::Limit)?;
        self.storage = serial.checked_add(1).ok_or(Error::Limit)?;
        let (reply, data) = exchange(&message, bytes)?;
        reply.validate_storage_reply(&message).map_err(|_| Error::Internal)?;
        let ToPage::StorageResult { result, .. } = reply else { return Err(Error::Internal); };
        match result {
            StorageResult::Length(count) => i32::try_from(count).map_err(|_| Error::Limit),
            StorageResult::Done => Ok(0),
            StorageResult::Text { .. } => {
                let bytes = data.ok_or(Error::Internal)?;
                self.remaining = self.remaining.checked_sub(bytes.len()).ok_or(Error::Internal)?;
                emit(&Utf16::Storage.decode(&bytes).map_err(|_| Error::Internal)?)
            }
            StorageResult::Missing => Err(Error::Missing),
            StorageResult::Denied => Err(Error::Denied),
            StorageResult::Limit => Err(Error::Limit),
            StorageResult::Quota => Err(Error::Quota),
            StorageResult::Internal => Err(Error::Internal),
        }
    }
}
