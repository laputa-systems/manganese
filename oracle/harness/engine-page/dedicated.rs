//! A document owns the outside port. A separate confined agent owns
//! the global scope. The browser relays descriptor-free records only.
use std::cell::RefCell;
use std::ffi::{c_int, c_void};
use std::io;
use std::num::{NonZeroU32, NonZeroU64};
use std::ptr::NonNull;

use web_protocol::{
    ExtensionHostAction, ExtensionPayload, Failure, FromPage, MAX_WORKER_MESSAGE, ToPage, ServiceState, WorkerAction, WorkerEvent, WorkerExit, WorkerKind,
};

use super::Span;
use crate::{child, packet};

type Receive = unsafe extern "C" fn(*mut c_void, *mut c_void, Span, Span, *const c_void, NonNull<c_void>, Span) -> bool;
type ReceiveClient = unsafe extern "C" fn(*mut c_void, Span, Span, NonNull<c_void>, Span) -> bool;
type Launch = unsafe extern "C" fn(*mut c_void, *const u8, usize, *const u8, usize, *const u8, usize, bool) -> bool;

#[repr(C)]
struct Output {
    data: *mut u8,
    size: usize,
}

unsafe extern "C" {
    unsafe fn lb_install_dedicated(launch: Option<Launch>);
    unsafe fn lb_finish_dedicated(failed: bool) -> bool;
    safe fn lb_channel_new() -> NonNull<c_void>;
    unsafe fn lb_channel_drop(channel: NonNull<c_void>);
    unsafe fn lb_port_take(port: *mut c_void, channel: NonNull<c_void>, out: Output) -> usize;
    unsafe fn lb_port_deliver(port: *mut c_void, channel: NonNull<c_void>, data: Span) -> bool;
    unsafe fn lb_install_service(launch: Option<unsafe extern "C" fn(*mut c_void, Span, Span, bool) -> bool>);
    unsafe fn lb_update_service(state: c_int) -> c_int;
    unsafe fn lb_initialize_service() -> c_int;
    unsafe fn lb_run_service(address: Span, environment: Span, source: Span, module: bool) -> *mut c_void;
    unsafe fn lb_run_extension(address: Span, preload: Span, source: Span, allow_wasm: bool) -> *mut c_void;
    unsafe fn lb_notify_headers(tab: u32, details: Span) -> bool;
    unsafe fn lb_notify_command(tab: u32, window: u32, name: Span) -> bool;
    unsafe fn lb_notify_alarm(details: Span) -> bool;
    unsafe fn lb_notify_tab(tab: u32, window: u32, event: c_int) -> bool;
    unsafe fn lb_external_message(serial: u32, tab: u32, url: Span, json: Span) -> bool;
    unsafe fn lb_extension_request(serial: u32, tab: u32, text: Span, kind: c_int) -> bool;
    unsafe fn lb_extension_result(serial: u32, json: Span) -> bool;
    unsafe fn lb_take_extension(slot: *mut u8, serial: *mut u32, tab: *mut u32, kind: *mut u8, buffer: *mut u8, capacity: usize) -> usize;
    unsafe fn lb_clear_extension();
    unsafe fn lb_take_service_state() -> c_int;
    unsafe fn lb_service_message(channel: NonNull<c_void>, data: Span, receive: Receive) -> bool;
    unsafe fn lb_receive_service(
        settings: *mut c_void, global: *mut c_void, id: Span, url: Span, origin: *const c_void,
        channel: NonNull<c_void>, data: Span,
    ) -> bool;
    unsafe fn lb_set_offscreen_client(document: Span, address: Span) -> bool;
    unsafe fn lb_client_message(page: *mut c_void, source: Span, channel: NonNull<c_void>, data: Span, receive: ReceiveClient) -> bool;
    unsafe fn lb_receive_client(settings: *mut c_void, source: Span, origin: Span, channel: NonNull<c_void>, data: Span) -> bool;
    unsafe fn lb_take_port_reply(channel: NonNull<c_void>, out: Output) -> usize;
    unsafe fn lb_deliver_port_reply(channel: NonNull<c_void>, data: Span) -> bool;
    unsafe fn lb_prepare_worker_parser() -> bool;
    unsafe fn lb_initialize_dedicated() -> c_int;
    unsafe fn lb_run_dedicated(address: Span, name: Span, environment: Span, source: Span, module: bool) -> *mut c_void;
    unsafe fn lb_step_dedicated(delay: &mut u32) -> c_int;
}

fn span(data: &[u8]) -> Span { Span { data: data.as_ptr(), size: data.len() } }

struct Port {
    relay: NonNull<c_void>,
    channel: Channel,
}

struct Channel(NonNull<c_void>);

impl Drop for Channel {
    fn drop(&mut self) {
        // SAFETY: this is the sole owner, released on the creating thread.
        unsafe { lb_channel_drop(self.0); }
    }
}

impl Port {
    fn new(relay: NonNull<c_void>) -> Self {
        Self { relay, channel: Channel(lb_channel_new()) }
    }

    fn message(&mut self, bytes: &mut [u8]) -> Result<Option<Vec<u8>>, Failure> {
        let out = Output { data: bytes.as_mut_ptr(), size: bytes.len() };
        // SAFETY: this thread owns the rooted relay. The output is borrowed only during the call.
        let n = unsafe { lb_port_take(self.relay.as_ptr(), self.channel.0, out) };
        if n == 0 { return Ok(None); }
        Ok(Some(bytes.get(..n).ok_or(Failure::Unsupported)?.to_vec()))
    }

    fn deliver(&mut self, bytes: &[u8]) -> Result<(), Failure> {
        // SAFETY: the port is rooted and the decoder consumes its input before returning.
        if !unsafe { lb_port_deliver(self.relay.as_ptr(), self.channel.0, span(bytes)) } {
            return Err(Failure::Internal);
        }
        Ok(())
    }
}

#[derive(Default)]
struct Owner {
    last: u64,
    port: Option<Port>,
    client: Option<Channel>,
    service: bool,
    start: Option<WorkerAction>,
    retiring: Option<NonZeroU64>,
}

impl Owner {
    fn finish(&mut self, reason: WorkerExit) -> Result<(), Failure> {
        self.port = None;
        let done = if self.service {
            let failure = if reason == WorkerExit::InvalidScriptType { -2 } else { -1 };
            // SAFETY: the live document still owns the registration, and its port has been released.
            (unsafe { lb_update_service(failure) }) == 0
        } else {
            // SAFETY: the donor queues the error and releases its root after removal of the port.
            unsafe { lb_finish_dedicated(reason != WorkerExit::Closed) }
        };
        self.service = false;
        if !done { return Err(Failure::Internal); }
        Ok(())
    }
}

thread_local! { static OWNER: RefCell<Owner> = RefCell::default(); }

pub(super) fn install() {
    // SAFETY: the owner callback lives until release on this same document thread.
    unsafe { lb_install_dedicated(Some(launch)); }
    // SAFETY: the registration callback has the same document thread and lifetime.
    unsafe { lb_install_service(Some(register)); }
}

pub(super) fn release() {
    OWNER.with_borrow_mut(|state| *state = Owner::default());
    // SAFETY: the heap is still alive and Rust no longer retains a port pointer.
    unsafe { lb_install_dedicated(None); }
    // SAFETY: no registration can be delivered after the owner is cleared above.
    unsafe { lb_install_service(None); }
}

unsafe extern "C" fn register(port: *mut c_void, path: Span, environment: Span, module: bool) -> bool {
    let kind = if module { WorkerKind::ServiceModule } else { WorkerKind::Service };
    // SAFETY: the client lends both input spans until this function returns.
    unsafe { open(port, path, kind, environment) }
}

unsafe extern "C" fn launch(
    port: *mut c_void, path: *const u8, size: usize, label: *const u8, name_size: usize,
    environment: *const u8, length: usize, module: bool,
) -> bool {
    if port.is_null() {
        return OWNER.with_borrow_mut(|owner| {
            if owner.service || owner.port.take().is_none() { return false; }
            if owner.start.take().is_none() { owner.retiring = NonZeroU64::new(owner.last); }
            true
        });
    }
    if name_size > MAX_WORKER_MESSAGE || (name_size != 0 && label.is_null()) { return false; }
    // SAFETY: the callback lends a non-null bounded name for this call unless it is empty.
    let name = if name_size == 0 { &[] } else { unsafe { std::slice::from_raw_parts(label, name_size) } };
    let Ok(name) = str::from_utf8(name) else { return false; };
    let path = Span { data: path, size };
    let environment = Span { data: environment, size: length };
    let kind = if module { WorkerKind::DedicatedModule(name.into()) } else { WorkerKind::Dedicated(name.into()) };
    // SAFETY: both input spans are borrowed from LibWeb throughout the call.
    unsafe { open(port, path, kind, environment) }
}

/// # Safety
/// Each non-null span must be aligned for u8, initialized and readable in
/// a single allocation for its entire length, with no mutation during this
/// call. Null or empty spans are rejected before forming slices.
/// A non-null port must point to a live, correctly aligned LibWeb relay
/// on this document thread. On success the donor must keep it rooted
/// until the owner finishes or releases the worker.
unsafe fn open(port: *mut c_void, path: Span, kind: WorkerKind, environment: Span) -> bool {
    OWNER.with_borrow_mut(|owner| {
        let Some(port) = NonNull::new(port) else { return false; };
        let extra = match &kind {
            WorkerKind::Dedicated(name) | WorkerKind::DedicatedModule(name) => 4 + name.len(),
            WorkerKind::Service | WorkerKind::ServiceModule => 2,
        };
        if owner.port.is_some() || path.data.is_null() || environment.data.is_null()
            || path.size == 0 || environment.size == 0
            || path.size.saturating_add(environment.size).saturating_add(extra) > MAX_WORKER_MESSAGE
        {
            return false;
        }
        let Some(serial) = owner.last.checked_add(1) else { return false; };
        // SAFETY: the donor lends this nonempty bounded path throughout the callback.
        let reference = unsafe { std::slice::from_raw_parts(path.data, path.size) };
        // SAFETY: the bounded environment is initialized and borrowed until the queue takes its copy.
        let environment = unsafe { std::slice::from_raw_parts(environment.data, environment.size) };
        let Ok(reference) = str::from_utf8(reference) else { return false; };
        if reference.contains(['#', '\\']) || reference.chars().any(char::is_control) { return false; }
        owner.last = serial;
        owner.port = Some(Port::new(port));
        owner.service = kind.is_service();
        owner.start = Some(WorkerAction::Start { reference: reference.into(), kind, environment: environment.to_vec() });
        true
    })
}

pub(super) fn deliver_client(page: *mut c_void, source: &str, data: &[u8]) -> Result<(), Failure> {
    let channel = OWNER.with_borrow_mut(|owner| owner.client.get_or_insert_with(|| Channel(lb_channel_new())).0);
    // SAFETY: the open document owns this channel. The callback borrows the record and settings only during dispatch.
    if !unsafe { lb_client_message(page, span(source.as_bytes()), channel, span(data), lb_receive_client) } {
        return Err(Failure::Internal);
    }
    Ok(())
}

pub(super) fn take(id: NonZeroU64) -> Result<Option<FromPage>, Failure> {
    OWNER.with_borrow_mut(|owner| {
        if let Some(channel) = &owner.client {
            let mut bytes = [0; MAX_WORKER_MESSAGE];
            let out = Output { data: bytes.as_mut_ptr(), size: bytes.len() };
            // SAFETY: the document retains the live endpoint and exclusively lends the output buffer.
            let len = unsafe { lb_take_port_reply(channel.0, out) };
            if len != 0 {
                let action = WorkerAction::Message(bytes.get(..len).ok_or(Failure::Unsupported)?.to_vec());
                return Ok(Some(FromPage::Worker { id, serial: NonZeroU64::MIN, action }));
            }
        }
        if let Some(serial) = owner.retiring.take() {
            return Ok(Some(FromPage::Worker { id, serial, action: WorkerAction::Terminate }));
        }
        let action = if let Some(start) = owner.start.take() {
            start
        } else if let Some(port) = &mut owner.port {
            match port.message(&mut [0; MAX_WORKER_MESSAGE]) {
                Ok(Some(bytes)) => WorkerAction::Message(bytes),
                Ok(None) => return Ok(None),
                Err(Failure::Unsupported) => {
                    owner.finish(WorkerExit::Failed)?;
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
            WorkerEvent::Registration(state) if owner.service => {
                let value = match state {
                    ServiceState::Installing => 1,
                    ServiceState::Active { claimed: false } => 2,
                    ServiceState::Active { claimed: true } => 3,
                };
                // SAFETY: the registration belongs to this live document and serial.
                if unsafe { lb_update_service(value) } != 0 { return Err(Failure::Internal); }
                Ok(())
            }
            WorkerEvent::Run { .. } | WorkerEvent::RunExtension { .. } | WorkerEvent::Registration(_) => Err(Failure::Internal),
            WorkerEvent::Message(bytes) => port.deliver(&bytes),
            WorkerEvent::Exit(reason) => owner.finish(reason),
        }
    })
}

pub(super) fn extension_kind(payload: &ExtensionPayload) -> c_int {
    match payload {
        ExtensionPayload::Message(_) => 0,
        ExtensionPayload::Connect(_) => 1,
        ExtensionPayload::Post(_) => 2,
        ExtensionPayload::Broadcast(_) => 5,
        ExtensionPayload::DocumentReply(_) => 6,
        ExtensionPayload::WriteClipboard(_) => 21,
        ExtensionPayload::AlarmGet(_) => 22,
        ExtensionPayload::AlarmCreate { .. } => 23,
        ExtensionPayload::HostPermission { action, .. } => match action {
            ExtensionHostAction::Contains => 24,
            ExtensionHostAction::Request => 25,
            ExtensionHostAction::Remove => 26,
        },
        ExtensionPayload::Unanswered => 4,
        ExtensionPayload::Disconnect => 3,
    }
}

pub(super) fn take_extension(id: NonZeroU64) -> Result<Option<FromPage>, Failure> {
    let mut data = [0; web_protocol::MAX_EXTENSION_FUNCTION];
    let (mut slot, mut serial, mut tab, mut kind) = (0, 0, 0, 0);
    // SAFETY: the bridge borrows these disjoint outputs for this call and copies at most data.len() bytes.
    let size = unsafe { lb_take_extension(&mut slot, &mut serial, &mut tab, &mut kind, data.as_mut_ptr(), data.len()) };
    if size > data.len() { return Err(Failure::Internal); }
    let Some(serial) = NonZeroU32::new(serial) else { return Ok(None) };
    let slot = if slot == 0 { None } else { Some(web_protocol::WorldSlot::new(slot).map_err(|_| Failure::Internal)?) };
    let text = std::str::from_utf8(data.get(..size).ok_or(Failure::Internal)?).map_err(|_| Failure::Internal)?;
    if kind == 20 {
        if slot.is_some() || tab != 0 { return Err(Failure::Internal); }
        let mut lines = text.split('\n');
        let (Some(title), Some(message), Some(icon_url), None) =
            (lines.next(), lines.next(), lines.next(), lines.next()) else { return Err(Failure::Internal); };
        let notification = web_protocol::BasicNotification {
            title: title.into(), message: message.into(), icon_url: icon_url.into(),
        };
        return Ok(Some(FromPage::Notify { id, serial, notification }));
    }
    if (16..=19).contains(&kind) {
        use web_protocol::OffscreenRequest;
        if slot.is_some() || tab != 0 { return Err(Failure::Internal); }
        let request = match kind {
            16 if text.is_empty() => OffscreenRequest::Contexts,
            17 if !text.is_empty() => OffscreenRequest::Create(text.to_owned()),
            18 if text.is_empty() => OffscreenRequest::Close,
            19 => {
                let (filename, address) = text.split_once('\n').ok_or(Failure::Internal)?;
                let filename = filename.to_owned().try_into().map_err(|_| Failure::Internal)?;
                OffscreenRequest::Download { address: address.into(), filename }
            }
            _ => return Err(Failure::Internal),
        };
        return Ok(Some(FromPage::Offscreen { id, serial, request }));
    }
    if (12..=15).contains(&kind) {
        use web_protocol::ExtensionTabs;
        if slot.is_some() { return Err(Failure::Internal); }
        let request = match (kind, NonZeroU32::new(tab)) {
            (12, None) if text.is_empty() => ExtensionTabs::Query,
            (13, None) if !text.is_empty() => ExtensionTabs::OpenPage(text.to_owned()),
            (14, Some(number)) if text.is_empty() => ExtensionTabs::Activate(number),
            (15, Some(number)) if text.is_empty() => ExtensionTabs::FocusWindow(number),
            _ => return Err(Failure::Internal),
        };
        return Ok(Some(FromPage::ManageTabs { id, serial, request }));
    }
    if let Some(tab) = NonZeroU32::new(tab) {
        if slot.is_some() { return Err(Failure::Internal); }
        if kind >= 5 {
            use web_protocol::ExtensionAction::*;
            let action = match kind {
                11 if text.is_empty() => GetTab,
                5 if text.is_empty() => GetTitle,
                6 => SetTitle(text.to_owned()),
                7 if text.is_empty() => GetBadgeText,
                8 => SetBadgeText(text.to_owned()),
                9 if text.is_empty() => GetBadgeBackground,
                10 if text.len() == 8 && text.bytes().all(|b| b.is_ascii_hexdigit()) => {
                    SetBadgeBackground(u32::from_str_radix(text, 16).map_err(|_| Failure::Internal)?.to_be_bytes())
                }
                _ => return Err(Failure::Internal),
            };
            return Ok(Some(FromPage::TabAction { id, serial, tab, action }));
        }
        use web_protocol::ExtensionScript;
        let script = match kind {
            1 => ExtensionScript::Function(text.to_owned()),
            2 => ExtensionScript::File(text.to_owned()),
            3 => ExtensionScript::AllFramesFile(text.to_owned()),
            4 => ExtensionScript::MainFile(text.to_owned()),
            _ => return Err(Failure::Internal),
        };
        return Ok(Some(FromPage::InjectScript { id, serial, tab, script }));
    }
    let payload = match kind {
        0 => ExtensionPayload::Message(text.to_owned()),
        1 => ExtensionPayload::Connect(text.to_owned()),
        2 if !text.is_empty() => ExtensionPayload::Post(text.to_owned()),
        5 if !text.is_empty() && slot.is_none() => ExtensionPayload::Broadcast(text.to_owned()),
        6 if slot.is_none() => ExtensionPayload::DocumentReply(text.to_owned()),
        21 if slot.is_some() && !text.is_empty() => ExtensionPayload::WriteClipboard(text.to_owned()),
        22 if slot.is_none() && !text.is_empty() => ExtensionPayload::AlarmGet(text.into()),
        23 if slot.is_none() => {
            let mut fields = text.splitn(3, '\n');
            let delay_ms = fields.next().and_then(|n| n.parse().ok()).ok_or(Failure::Internal)?;
            let period_ms = fields.next().and_then(|n| n.parse().ok()).ok_or(Failure::Internal)?;
            let name = fields.next().ok_or(Failure::Internal)?.to_owned();
            ExtensionPayload::AlarmCreate { name, delay_ms, period_ms }
        }
        24 if slot.is_none() => ExtensionPayload::HostPermission {
            action: ExtensionHostAction::Contains, pattern: text.to_owned(),
        },
        25 if slot.is_none() => ExtensionPayload::HostPermission {
            action: ExtensionHostAction::Request, pattern: text.to_owned(),
        },
        26 if slot.is_none() => ExtensionPayload::HostPermission {
            action: ExtensionHostAction::Remove, pattern: text.to_owned(),
        },
        4 if text.is_empty() && slot.is_none() => ExtensionPayload::Unanswered,
        3 if text.is_empty() => ExtensionPayload::Disconnect,
        _ => return Err(Failure::Internal),
    };
    let message = web_protocol::ExtensionMessage { slot, serial, payload };
    Ok(Some(FromPage::ExtensionMessage { id, message }))
}

struct WorkerBindings;

impl Drop for WorkerBindings {
    fn drop(&mut self) {
        // SAFETY: the worker still owns its live thread heap.
        unsafe { lb_clear_extension() };
    }
}

fn invalid() -> io::Error { io::ErrorKind::InvalidData.into() }

pub(crate) fn run(role: child::Role) -> io::Result<()> {
    let channel = child::channel()?;
    rustix::thread::disable_transparent_huge_pages(true)?;
    let initialize: unsafe extern "C" fn() -> c_int = match role {
        child::Role::Dedicated => lb_initialize_dedicated,
        child::Role::Service => lb_initialize_service,
        _ => return Err(invalid()),
    };
    // SAFETY: called once in the new single-threaded role before reading any page input.
    if unsafe { initialize() } != 0 { return Err(invalid()); }
    // SAFETY: reserve the parser's work zone in this initialized VM before confinement.
    if !unsafe { lb_prepare_worker_parser() } { return Err(invalid()); }
    super::restrict()?;
    let (ToPage::SetIdentity { id: setup, identity }, None) = packet::request(&channel)? else {
        return Err(invalid());
    };
    super::live::set_identity(&identity).map_err(|_| invalid())?;
    packet::reply(&channel, &FromPage::IdentitySet { id: setup }, None)?;
    let (start, Some(body)) = packet::request(&channel)? else { return Err(invalid()); };
    let ToPage::Worker { id, serial, ref event } = start else { return Err(invalid()); };
    if id <= setup { return Err(invalid()); }
    let service = matches!(role, child::Role::Service);
    let extension = matches!(event, WorkerEvent::RunExtension { .. });
    let _bindings = WorkerBindings;
    let startup = if extension {
        super::live::services::install_storage()?;
        Some(super::live::services::Turn::begin(&start)?)
    } else { None };
    let raw = match event {
        WorkerEvent::RunExtension { address, preload_bytes, allow_wasm, .. } if service => {
            // SAFETY: empty spans select the extension scope without exposing a client during startup.
            if !unsafe { lb_set_offscreen_client(span(&[]), span(&[])) } { return Err(invalid()); }
            let (preload, module) = body.split_at_checked(*preload_bytes as usize).ok_or_else(invalid)?;
            // SAFETY: the browser-supplied spans live throughout bootstrap. The service scope roots its relay.
            unsafe { lb_run_extension(span(address.as_bytes()), span(preload), span(module), *allow_wasm) }
        }
        WorkerEvent::Run { address, kind, environment, .. } => {
            let url = span(address.as_bytes());
            let settings = span(environment);
            let source = span(&body);
            let module = kind.is_module();
            match kind {
                // SAFETY: the spans live throughout bootstrap. The service scope roots the relay until exit.
                WorkerKind::Service | WorkerKind::ServiceModule if service => unsafe { lb_run_service(url, settings, source, module) },
                WorkerKind::Dedicated(name) | WorkerKind::DedicatedModule(name) if !service => {
                    let name = span(name.as_bytes());
                    // SAFETY: the spans and name live throughout bootstrap. The worker roots its relay until exit.
                    unsafe { lb_run_dedicated(url, name, settings, source, module) }
                }
                _ => return Err(invalid()),
            }
        }
        _ => return Err(invalid()),
    };
    drop(startup);
    let mut port = Port::new(NonNull::new(raw).ok_or_else(invalid)?);
    drop(body);
    packet::reply(&channel, &FromPage::Completed { id }, None)?;
    let mut last = id;
    let mut transfer = Vec::new();
    loop {
        let (command, data) = packet::request(&channel)?;
        let id = command.id();
        if id <= last { return Err(invalid()); }
        last = id;
        if extension && !matches!(command, ToPage::EvaluateByValue { .. } | ToPage::TakeRequest { .. } | ToPage::ExtensionCommand { .. } | ToPage::ExtensionTab { .. } | ToPage::SentHeaders { .. } | ToPage::AlarmFired { .. } | ToPage::DispatchExternal { .. } | ToPage::DispatchExtension { .. } | ToPage::ExtensionResult { .. }
            | ToPage::CheckRequest { .. } | ToPage::Response { .. } | ToPage::NetworkError { .. }
            | ToPage::SetOffscreenClient { .. } | ToPage::Worker { event: WorkerEvent::Message(_), .. }) {
            return Err(invalid());
        }
        let _turn = extension.then(|| super::live::services::Turn::begin(&command)).transpose()?;
        if let ToPage::EvaluateByValue { .. } = command {
            let script = data.ok_or_else(invalid)?;
            let (reply, value) = super::live::Host::inspect_worker(id, &script)
                .unwrap_or_else(|reason| (FromPage::Failed { id, reason }, None));
            packet::reply(&channel, &reply, value.as_deref())?;
            continue;
        }
        if matches!(command, ToPage::CheckRequest { .. } | ToPage::Response { .. } | ToPage::NetworkError { .. }) {
            let reply = super::live::Host::worker_response(command, data).map_err(|_| invalid())?;
            packet::reply(&channel, &reply, None)?;
            continue;
        }
        if data.is_some() { return Err(invalid()); }
        let response = match command {
            ToPage::TakeRequest { .. } => {
                let mut delay = 0;
                // SAFETY: this thread owns the worker and the delay slot during this turn.
                let closed = match unsafe { lb_step_dedicated(&mut delay) } {
                    0 => false,
                    1 => true,
                    _ => return Err(invalid()),
                };
                let state = if service {
                    // SAFETY: only the service worker process owns this lifecycle.
                    match unsafe { lb_take_service_state() } {
                        0 => None,
                        1 => Some(ServiceState::Installing),
                        value @ (2 | 3) => Some(ServiceState::Active { claimed: value == 3 }),
                        _ => return Err(invalid()),
                    }
                } else { None };
                if let Some(state) = state {
                    FromPage::Worker { id, serial, action: WorkerAction::Registration(state) }
                } else if extension && !transfer.is_empty() && let Some(bytes) = port.message(&mut transfer).map_err(|_| invalid())? {
                    packet::reply(&channel, &FromPage::ClientPost { id, bytes: bytes.len() as u32 }, Some(&bytes))?;
                    continue;
                } else if extension && let Some(message) = take_extension(id).map_err(|_| invalid())? {
                    message
                } else if !extension && let Some(bytes) = port.message(&mut [0; MAX_WORKER_MESSAGE]).map_err(|_| invalid())? {
                    FromPage::Worker { id, serial, action: WorkerAction::Message(bytes) }
                } else if closed {
                    FromPage::Worker { id, serial, action: WorkerAction::Terminate }
                } else if let Some(request) = super::live::Host::take_worker_request(id).map_err(|_| invalid())? {
                    request
                } else if let Some(milliseconds) = NonZeroU32::new(delay) {
                    FromPage::WakeAfter { id, milliseconds }
                } else {
                    FromPage::Idle { id }
                }
            }
            ToPage::SetOffscreenClient { client, .. } if extension => {
                port.channel = Channel(lb_channel_new());
                let (name, url) = if let Some(client) = &client {
                    transfer = vec![0; web_protocol::MAX_RESOURCE];
                    (client.document.as_str().as_bytes(), client.url.as_bytes())
                } else {
                    transfer = Vec::new();
                    (&[][..], &[][..])
                };
                // SAFETY: LibWeb copies both fields before this turn ends.
                if !unsafe { lb_set_offscreen_client(span(name), span(url)) } { return Err(invalid()); }
                FromPage::Completed { id }
            }
            ToPage::ExtensionCommand { tab, window, name, .. } if extension => {
                // SAFETY: the active worker copies the validated name during this call.
                if !unsafe { lb_notify_command(tab.get(), window.get(), span(name.as_bytes())) } { return Err(invalid()); }
                FromPage::Completed { id }
            }
            ToPage::ExtensionTab { tab, window, event, .. } if extension => {
                // SAFETY: the live service receives only validated identifiers and an lb_tab_event.
                if !unsafe { lb_notify_tab(tab.get(), window.get(), event as c_int) } { return Err(invalid()); }
                FromPage::Completed { id }
            }
            ToPage::ExtensionResult { serial, json, .. } if extension => {
                // SAFETY: the worker copies the borrowed reply before running the Promise callback.
                if !unsafe { lb_extension_result(serial.get(), span(json.as_bytes())) } { return Err(invalid()); }
                FromPage::Completed { id }
            }
            ToPage::AlarmFired { name, scheduled_ms, period_ms, .. } if extension => {
                let details = crate::network::dedicated::background::alarm_json(&name, scheduled_ms, period_ms);
                // SAFETY: the active service borrows the bounded event only during this call.
                if !unsafe { lb_notify_alarm(span(details.as_bytes())) } { return Err(invalid()); }
                FromPage::Completed { id }
            }
            ToPage::SentHeaders { tab, details, .. } if extension => {
                // SAFETY: the active worker borrows these event details only during this dispatch.
                if !unsafe { lb_notify_headers(tab.get(), span(details.as_bytes())) } { return Err(invalid()); }
                FromPage::Completed { id }
            }
            ToPage::DispatchExternal { serial, sender, json, .. } if extension => {
                // SAFETY: the active service borrows both bounded strings only until this call returns.
                if !unsafe { lb_external_message(serial.get(), sender.tab.get(), span(sender.url.as_bytes()), span(json.as_bytes())) } {
                    return Err(invalid());
                }
                FromPage::Completed { id }
            }
            ToPage::DispatchExtension { serial, tab, payload, .. } if extension => {
                let data = span(payload.text().as_bytes());
                // SAFETY: the service borrows the validated payload during one synchronous dispatch.
                if !unsafe { lb_extension_request(serial.get(), tab.map_or(0, NonZeroU32::get), data, extension_kind(&payload)) } {
                    return Err(invalid());
                }
                FromPage::Completed { id }
            }
            ToPage::Worker { serial: peer, event: WorkerEvent::Message(data), .. } if peer == serial => {
                if extension {
                    // SAFETY: the worker lends its live port and the reply for this turn only.
                    if !unsafe { lb_deliver_port_reply(port.channel.0, span(&data)) } { return Err(invalid()); }
                } else if service {
                    // SAFETY: the synchronous message handler borrows the channel and data only for this turn.
                    if !unsafe { lb_service_message(port.channel.0, span(&data), lb_receive_service) } { return Err(invalid()); }
                } else {
                    port.deliver(&data).map_err(|_| invalid())?;
                }
                FromPage::Completed { id }
            }
            _ => return Err(invalid()),
        };
        packet::reply(&channel, &response, None)?;
    }
}
