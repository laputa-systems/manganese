//! The embedded renderer owns one connection at a time, on the document thread.
use std::cell::RefCell;
use std::collections::VecDeque;
use std::num::NonZeroU64;

use web_protocol::{Failure, FromPage, MAX_REFERENCE, MAX_SOCKET_MESSAGE, SocketAction, SocketClose, SocketEvent};

const OPEN: u32 = 1;
const TEXT: u32 = 2;
const BINARY: u32 = 3;
const CLOSE: u32 = 4;
const SENT: u32 = 5;
const FAILED: u32 = 6;
const MAX_PENDING: usize = 16;

type Submit = unsafe extern "C" fn(u32, u16, *const u8, usize) -> bool;

unsafe extern "C" {
    fn lb_install_socket(submit: Option<Submit>);
    fn lb_socket_event(kind: u32, value: u32, bytes: *const u8, length: usize) -> bool;
}

#[derive(Default)]
struct PageSockets {
    last: u64,
    current: Option<Connection>,
}

struct Connection {
    serial: NonZeroU64,
    phase: Phase,
    actions: VecDeque<SocketAction>,
    pending: usize,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Phase { Queued, Connecting, Open, Closing, Aborted }

thread_local! {
    static SOCKETS: RefCell<PageSockets> = RefCell::default();
}

pub(super) fn install() {
    // SAFETY: the document thread owns the callback until release, before VM teardown.
    unsafe { lb_install_socket(Some(submit)); }
}

pub(super) fn release() {
    // SAFETY: release the retained connection while the document still owns its heap.
    unsafe { lb_install_socket(None); }
    SOCKETS.with_borrow_mut(|sockets| sockets.current = None);
}

unsafe extern "C" fn submit(kind: u32, code: u16, data: *const u8, length: usize) -> bool {
    let limit = if kind == OPEN { MAX_REFERENCE } else { MAX_SOCKET_MESSAGE };
    let bytes = if length == 0 {
        Some(&[][..])
    } else if data.is_null() || length > limit {
        None
    } else {
        // SAFETY: the donor holds this span live during this call. Each queued action owns its bytes.
        Some(unsafe { std::slice::from_raw_parts(data, length) })
    };
    SOCKETS.with_borrow_mut(|sockets| {
        if kind == OPEN {
            if sockets.current.is_some() { return false; }
            let Some(reference) = bytes.and_then(|b| str::from_utf8(b).ok()) else { return false; };
            let Some(serial) = sockets.last.checked_add(1).and_then(NonZeroU64::new) else { return false; };
            sockets.last = serial.get();
            sockets.current = Some(Connection {
                serial, phase: Phase::Queued, pending: 0,
                actions: VecDeque::from([SocketAction::Open(reference.into())]),
            });
            return true;
        }
        let Some(connection) = sockets.current.as_mut() else { return false; };
        if connection.phase == Phase::Open
            && let Some(action) = bytes.and_then(|bytes| connection.submit(kind, code, bytes))
        {
            connection.actions.push_back(action);
            return true;
        }
        if connection.phase == Phase::Queued {
            sockets.current = None;
        } else {
            connection.phase = Phase::Aborted;
            connection.actions.clear();
            connection.actions.push_back(SocketAction::Abort);
        }
        false
    })
}

impl Connection {
    fn submit(&mut self, kind: u32, code: u16, bytes: &[u8]) -> Option<SocketAction> {
        if kind == CLOSE && matches!(code, 1000 | 3000..=4999) && bytes.len() <= 123 {
            let reason = str::from_utf8(bytes).ok()?.into();
            self.phase = Phase::Closing;
            return Some(SocketAction::Close(Some(SocketClose { code, reason })));
        }
        if self.pending >= MAX_PENDING { return None; }
        let action = match kind {
            TEXT => SocketAction::Text(str::from_utf8(bytes).ok()?.into()),
            BINARY => SocketAction::Binary(bytes.to_vec()),
            _ => return None,
        };
        self.pending += 1;
        Some(action)
    }
}

pub(super) fn take(id: NonZeroU64) -> Option<FromPage> {
    SOCKETS.with_borrow_mut(|sockets| {
        let connection = sockets.current.as_mut()?;
        let serial = connection.serial;
        let action = connection.actions.pop_front()?;
        match action {
            SocketAction::Open(_) => connection.phase = Phase::Connecting,
            SocketAction::Abort => sockets.current = None,
            _ => {}
        }
        Some(FromPage::Socket { id, serial, action })
    })
}

pub(super) fn deliver(serial: NonZeroU64, event: SocketEvent) -> Result<(), Failure> {
    let (kind, value, bytes): (_, _, &[u8]) = SOCKETS.with_borrow_mut(|sockets| {
        let connection = sockets.current.as_mut().filter(|s| s.serial == serial).ok_or(Failure::Internal)?;
        let connected = matches!(connection.phase, Phase::Open | Phase::Closing);
        let fields: (u32, u32, &[u8]) = match &event {
            SocketEvent::Opened if connection.phase == Phase::Connecting => {
                connection.phase = Phase::Open;
                (OPEN, 0, &[])
            }
            SocketEvent::Sent(count) if connected && connection.pending != 0 => {
                connection.pending -= 1;
                (SENT, *count, &[])
            }
            SocketEvent::Text(text) if connected => (TEXT, 0, text.as_bytes()),
            SocketEvent::Binary(data) if connected => (BINARY, 0, data),
            SocketEvent::Closed(close) if connected => {
                sockets.current = None;
                match close {
                    Some(info) => (CLOSE, u32::from(info.code), info.reason.as_bytes()),
                    None => (CLOSE, 1005, &[]),
                }
            }
            SocketEvent::Failed => {
                sockets.current = None;
                (FAILED, 0, &[])
            }
            _ => return Err(Failure::Internal),
        };
        Ok(fields)
    })?;
    // SAFETY: the donor copies message bytes into its task before this event drops.
    if !unsafe { lb_socket_event(kind, value, bytes.as_ptr(), bytes.len()) } {
        return Err(Failure::Internal);
    }
    Ok(())
}
