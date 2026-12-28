//! A document owns the outside port. A separate confined agent owns
//! the global scope. The browser relays descriptor-free records only.
use std::cell::RefCell;
use std::ffi::{c_int, c_void};
use std::io;
use std::num::{NonZeroU32, NonZeroU64};
use std::ptr::NonNull;

use web_protocol::{
    Failure, FromPage, MAX_WORKER_MESSAGE, ToPage, WorkerAction, WorkerEvent,
};

use super::Span;
use crate::{child, packet};

type Launch = unsafe extern "C" fn(*mut c_void, *const u8, usize, *const u8, usize, *const u8, usize) -> bool;

#[repr(C)]
struct Output {
    data: *mut u8,
    size: usize,
}

unsafe extern "C" {
    fn lb_install_dedicated(launch: Option<Launch>);
    fn lb_finish_dedicated(failed: bool) -> bool;
    fn lb_channel_new() -> NonNull<c_void>;
    fn lb_channel_drop(channel: NonNull<c_void>);
    fn lb_port_take(port: *mut c_void, channel: NonNull<c_void>, out: Output) -> usize;
    fn lb_port_deliver(port: *mut c_void, channel: NonNull<c_void>, data: Span) -> bool;
    fn lb_prepare_worker_parser() -> bool;
    fn lb_initialize_dedicated() -> c_int;
    fn lb_run_dedicated(address: Span, name: Span, environment: Span, source: Span) -> *mut c_void;
    fn lb_step_dedicated(delay: &mut u32) -> c_int;
}

fn span(data: &[u8]) -> Span { Span { data: data.as_ptr(), size: data.len() } }

struct Port {
    relay: NonNull<c_void>,
    channel: NonNull<c_void>,
}

impl Drop for Port {
    fn drop(&mut self) {
        // SAFETY: this is the sole owner, released on the creating thread.
        unsafe { lb_channel_drop(self.channel); }
    }
}

impl Port {
    fn new(relay: NonNull<c_void>) -> Self {
        // SAFETY: the new channel holds no GC references and cannot outlive the port.
        Self { relay, channel: unsafe { lb_channel_new() } }
    }

    fn message(&mut self) -> Result<Option<Vec<u8>>, Failure> {
        let mut bytes = [0; MAX_WORKER_MESSAGE];
        let out = Output { data: bytes.as_mut_ptr(), size: bytes.len() };
        // SAFETY: this thread owns the rooted relay. The output is borrowed only during the call.
        let n = unsafe { lb_port_take(self.relay.as_ptr(), self.channel, out) };
        if n == 0 { return Ok(None); }
        Ok(Some(bytes.get(..n).ok_or(Failure::Unsupported)?.to_vec()))
    }

    fn deliver(&mut self, bytes: &[u8]) -> Result<(), Failure> {
        // SAFETY: the port is rooted and the decoder consumes its input before returning.
        if !unsafe { lb_port_deliver(self.relay.as_ptr(), self.channel, span(bytes)) } {
            return Err(Failure::Internal);
        }
        Ok(())
    }
}

#[derive(Default)]
struct Owner {
    last: u64,
    port: Option<Port>,
    start: Option<WorkerAction>,
    retiring: Option<NonZeroU64>,
}

impl Owner {
    fn finish(&mut self, failed: bool) -> Result<(), Failure> {
        self.port = None;
        // SAFETY: the donor queues the error event and releases its root after removal of the port.
        if !unsafe { lb_finish_dedicated(failed) } { return Err(Failure::Internal); }
        Ok(())
    }
}

thread_local! { static OWNER: RefCell<Owner> = RefCell::default(); }

pub(super) fn install() {
    // SAFETY: the owner callback lives until release on this same document thread.
    unsafe { lb_install_dedicated(Some(launch)); }
}

pub(super) fn release() {
    OWNER.with_borrow_mut(|state| *state = Owner::default());
    // SAFETY: the heap is still alive and Rust no longer retains a port pointer.
    unsafe { lb_install_dedicated(None); }
}

unsafe extern "C" fn launch(
    port: *mut c_void, path: *const u8, size: usize, label: *const u8, name_size: usize,
    environment: *const u8, length: usize,
) -> bool {
    OWNER.with_borrow_mut(|owner| {
        let Some(port) = NonNull::new(port) else {
            if owner.port.take().is_none() { return false; }
            if owner.start.take().is_none() { owner.retiring = NonZeroU64::new(owner.last); }
            return true;
        };
        if owner.port.is_some() || path.is_null() || environment.is_null()
            || size == 0 || length == 0 || (name_size != 0 && label.is_null())
            || size.saturating_add(length).saturating_add(name_size) > MAX_WORKER_MESSAGE - 4
        {
            return false;
        }
        let Some(serial) = owner.last.checked_add(1) else { return false; };
        // SAFETY: the donor holds both bounded spans for this callback. The queue takes owned copies.
        let (reference, environment) = unsafe {
            (std::slice::from_raw_parts(path, size), std::slice::from_raw_parts(environment, length))
        };
        let Ok(reference) = str::from_utf8(reference) else { return false; };
        // SAFETY: the callback lends a non-null bounded name for this call unless it is empty.
        let name = if name_size == 0 { &[] } else { unsafe { std::slice::from_raw_parts(label, name_size) } };
        let Ok(name) = str::from_utf8(name) else { return false; };
        if reference.contains(['#', '\\']) || reference.chars().any(char::is_control) { return false; }
        owner.last = serial;
        owner.port = Some(Port::new(port));
        owner.start = Some(WorkerAction::Start { reference: reference.into(), name: name.into(), environment: environment.to_vec() });
        true
    })
}

pub(super) fn take(id: NonZeroU64) -> Result<Option<FromPage>, Failure> {
    OWNER.with_borrow_mut(|owner| {
        if let Some(serial) = owner.retiring.take() {
            return Ok(Some(FromPage::Worker { id, serial, action: WorkerAction::Terminate }));
        }
        let action = if let Some(start) = owner.start.take() {
            start
        } else if let Some(port) = &mut owner.port {
            match port.message() {
                Ok(Some(bytes)) => WorkerAction::Message(bytes),
                Ok(None) => return Ok(None),
                Err(Failure::Unsupported) => {
                    owner.finish(true)?;
                    WorkerAction::Terminate
                }
                Err(other) => return Err(other),
            }
        } else {
            return Ok(None);
        };
        let serial = NonZeroU64::new(owner.last).ok_or(Failure::Internal)?;
        Ok(Some(FromPage::Worker { id, serial, action }))
    })
}

pub(super) fn deliver(serial: NonZeroU64, event: WorkerEvent) -> Result<(), Failure> {
    OWNER.with_borrow_mut(|owner| {
        if owner.last != serial.get() || owner.start.is_some() || owner.retiring.is_some() { return Err(Failure::Internal); }
        let port = owner.port.as_mut().ok_or(Failure::Internal)?;
        match event {
            WorkerEvent::Run { .. } => Err(Failure::Internal),
            WorkerEvent::Message(bytes) => port.deliver(&bytes),
            WorkerEvent::Closed | WorkerEvent::Failed => owner.finish(event == WorkerEvent::Failed),
        }
    })
}

fn invalid() -> io::Error { io::ErrorKind::InvalidData.into() }

pub(crate) fn run() -> io::Result<()> {
    let channel = child::channel()?;
    rustix::thread::disable_transparent_huge_pages(true)?;
    // SAFETY: called once in the new single-threaded role before reading any page input.
    if unsafe { lb_initialize_dedicated() != 0 || !lb_prepare_worker_parser() } { return Err(invalid()); }
    super::restrict()?;
    let (ToPage::SetIdentity { id: setup, identity }, None) = packet::request(&channel)? else {
        return Err(invalid());
    };
    super::live::set_identity(&identity).map_err(|_| invalid())?;
    packet::reply(&channel, &FromPage::IdentitySet { id: setup }, None)?;
    let (start, Some(body)) = packet::request(&channel)? else { return Err(invalid()); };
    let ToPage::Worker { id, serial, event: WorkerEvent::Run { address, name, environment, .. } } = start else {
        return Err(invalid());
    };
    if id <= setup { return Err(invalid()); }
    // SAFETY: each span is valid throughout bootstrap. The worker roots the returned relay until exit.
    let raw = unsafe { lb_run_dedicated(span(address.as_bytes()), span(name.as_bytes()), span(&environment), span(&body)) };
    let mut port = Port::new(NonNull::new(raw).ok_or_else(invalid)?);
    drop(body);
    packet::reply(&channel, &FromPage::Completed { id }, None)?;
    let mut last = id;
    loop {
        let (command, data) = packet::request(&channel)?;
        let id = command.id();
        if id <= last { return Err(invalid()); }
        last = id;
        if let ToPage::EvaluateByValue { .. } = command {
            let script = data.ok_or_else(invalid)?;
            let (reply, value) = super::live::Host::inspect_worker(id, &script)
                .unwrap_or_else(|reason| (FromPage::Failed { id, reason }, None));
            packet::reply(&channel, &reply, value.as_deref())?;
            continue;
        }
        if data.is_some() { return Err(invalid()); }
        let response = match command {
            ToPage::TakeRequest { .. } => {
                let mut delay = 0;
                // SAFETY: this thread owns the worker and the delay slot during this turn.
                let closed = unsafe { lb_step_dedicated(&mut delay) } != 0;
                if let Some(bytes) = port.message().map_err(|_| invalid())? {
                    FromPage::Worker { id, serial, action: WorkerAction::Message(bytes) }
                } else if closed {
                    FromPage::Worker { id, serial, action: WorkerAction::Terminate }
                } else if let Some(milliseconds) = NonZeroU32::new(delay) {
                    FromPage::WakeAfter { id, milliseconds }
                } else {
                    FromPage::Idle { id }
                }
            }
            ToPage::Worker { serial: peer, event: WorkerEvent::Message(data), .. } if peer == serial => {
                port.deliver(&data).map_err(|_| invalid())?;
                FromPage::Completed { id }
            }
            _ => return Err(invalid()),
        };
        packet::reply(&channel, &response, None)?;
    }
}
