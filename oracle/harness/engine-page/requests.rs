//! Browser-mediated GETs and WebSocket traffic. Each serial is local to a document and request type.
use std::ffi::{c_int, c_uint, c_void};
use std::io;
use std::num::NonZeroU64;

use web_protocol::{Failure, FromPage, Identity, RequestKind, RequestState, ResponseFormat, ToPage, Utf16};

use super::{Host, Reply, packet};
use super::super::Span;
use web_protocol::WorldSlot;

#[repr(C)]
struct Preload {
    source: Span,
    world: u8,
}

unsafe extern "C" {
    unsafe fn lb_open_encoded(html: *const u8, length: usize, scripts: *const Preload, count: usize, encoding: u8) -> *mut c_void;
    unsafe fn lb_execute(page: *mut c_void, script: Span) -> c_int;
    #[cfg(feature = "embedded")]
    unsafe fn lb_read_extension_blob(page: *mut c_void, address: Span, sink: *mut c_void,
        copy: unsafe extern "C" fn(*mut c_void, *const u8, usize) -> bool) -> bool;
    #[cfg(feature = "embedded")]
    unsafe fn lb_take_download(page: *mut c_void, sink: *mut c_void, emit: unsafe extern "C" fn(*mut c_void, Span, Span, Span)) -> bool;
    #[cfg(feature = "embedded")]
    unsafe fn lb_take_popup_close(page: *mut c_void) -> bool;
    #[cfg(feature = "embedded")]
    unsafe fn lb_web_lock_notice(page: *mut c_void, number: u32, stolen: bool) -> bool;
    #[cfg(feature = "embedded")]
    unsafe fn lb_extension_reply(page: *mut c_void, slot: u8, serial: u32, text: Span, kind: c_int) -> bool;
    unsafe fn lb_identity(agent: Span, platform: Span, languages: *const Span, count: usize) -> c_int;
    #[cfg(feature = "embedded")]
    unsafe fn lb_emulate(width: u32, height: u32, locale: Span, time_zone: Span) -> c_int;
    #[cfg(feature = "embedded")]
    unsafe fn lb_frame_address(frame: Span, parent: Span) -> c_int;
    unsafe fn lb_address(data: *const u8, length: usize) -> c_int;
    #[cfg(feature = "embedded")]
    unsafe fn lb_https_address(data: *const u8, length: usize) -> c_int;
    #[cfg(feature = "embedded")]
    unsafe fn lb_relayed_address(data: *const u8, length: usize) -> c_int;
    #[cfg(feature = "embedded")]
    unsafe fn lb_address_with_referrer(data: *const u8, length: usize, referrer: Span) -> c_int;
    #[cfg(feature = "embedded")]
    unsafe fn lb_navigate_fragment(page: *mut c_void, address: *const u8, length: usize) -> c_int;
    #[cfg(feature = "embedded")]
    unsafe fn lb_traverse_fragment(page: *mut c_void, address: *const u8, length: usize, delta: i32) -> c_int;
    #[cfg(feature = "embedded")]
    unsafe fn lb_take_navigation(page: *mut c_void, mode: &mut u32, path: *mut u8,
        capacity: usize, written: &mut usize) -> c_int;
    unsafe fn lb_title(page: *mut c_void, output: *mut u8, capacity: usize, written: &mut usize) -> c_int;
    #[cfg(feature = "embedded")]
    unsafe fn lb_post_body(page: *mut c_void, serial: u64, content: &mut u8, data: &mut Span) -> bool;
    unsafe fn lb_take_request(page: *mut c_void, kind: &mut u32, serial: &mut u64, path: *mut u8,
        capacity: usize, written: &mut usize) -> c_int;
    #[cfg(feature = "embedded")]
    unsafe fn lb_next_wake(page: *mut c_void, milliseconds: &mut u32) -> c_int;
    #[cfg(feature = "embedded")]
    unsafe fn lb_poll_audio(output: *mut u8, capacity: usize, delay: &mut u32) -> c_int;
    unsafe fn lb_check_request(page: *mut c_void, serial: u64, active: &mut c_int) -> c_int;
    unsafe fn lb_response(page: *mut c_void, serial: u64, status: c_uint, format: c_uint, body: *const u8, length: usize) -> c_int;
    unsafe fn lb_network_error(page: *mut c_void, serial: u64) -> c_int;
}

fn span(s: &str) -> Span { Span { data: s.as_ptr(), size: s.len() } }

#[cfg(feature = "embedded")]
fn emulate(width: u32, height: u32, locale: &str, time_zone: &str) -> Result<(), Failure> {
    // SAFETY: Only the page thread runs here. The validated packet lends both
    // strings through this call and the engine copies the settings it uses.
    if unsafe { lb_emulate(width, height, span(locale), span(time_zone)) } != 0 {
        return Err(Failure::Unsupported);
    }
    Ok(())
}

pub(crate) fn set_identity(identity: &Identity) -> Result<(), Failure> {
    let languages: Vec<_> = identity.languages().iter().map(|s| span(s)).collect();
    // SAFETY: The page thread owns the loader before opening and between commands.
    // All spans borrow the validated identity until the loader copies the values.
    let status = unsafe {
        lb_identity(span(identity.user_agent()), span(identity.platform()), languages.as_ptr(), languages.len())
    };
    if status != 0 { return Err(Failure::Unsupported); }
    Ok(())
}

#[cfg(feature = "embedded")]
fn extension_blob(page: *mut c_void, id: NonZeroU64, address: &str) -> Result<Reply, Failure> {
    unsafe extern "C" fn copy(output: *mut c_void, data: *const u8, len: usize) -> bool {
        // SAFETY: extension_blob supplies an exclusive output vector during this call.
        let bytes = unsafe { &mut *output.cast::<Vec<u8>>() };
        if len == 0 { return true; }
        if data.is_null() || len > web_protocol::MAX_RESOURCE || bytes.try_reserve_exact(len).is_err() {
            return false;
        }
        // SAFETY: LibWeb holds the local blob for this bounded synchronous callback.
        bytes.extend_from_slice(unsafe { std::slice::from_raw_parts(data, len) });
        true
    }
    let mut body = Vec::new();
    // SAFETY: the open page borrows the URL and exclusive output only for this call.
    if !unsafe { lb_read_extension_blob(page, span(address), std::ptr::from_mut(&mut body).cast(), copy) } { return Err(Failure::Resource); }
    Ok((FromPage::ExtensionBlob { id, bytes: body.len() as u32 }, Some(body)))
}

#[cfg(feature = "embedded")]
fn download(page: *mut c_void, id: NonZeroU64) -> Option<Reply> {
    struct Offer {
        id: NonZeroU64,
        reply: Option<Reply>,
    }

    unsafe extern "C" fn copy(context: *mut c_void, url: Span, name: Span, body: Span) {
        // SAFETY: lb_take_download calls once, synchronously, with the caller's exclusive
        // Offer and the address, name and retained blob borrowed for the duration of copy.
        let offer = unsafe { &mut *context.cast::<Offer>() };
        let read = |span: &Span| {
            if span.size == 0 { return Vec::new(); }
            // SAFETY: these are the three live spans supplied to this callback.
            unsafe { std::slice::from_raw_parts(span.data, span.size) }.to_vec()
        };
        let (Ok(address), Ok(filename), Ok(bytes)) = (String::from_utf8(read(&url)), String::from_utf8(read(&name)), u32::try_from(body.size))
            else { return; };
        let message = FromPage::Download { id: offer.id, address, filename, bytes };
        if message.attachment_len().is_ok() {
            offer.reply = Some((message, Some(read(&body))));
        }
    }

    let mut offer = Offer { id, reply: None };
    // SAFETY: the live page borrows the output and calls copy only before returning.
    while unsafe { lb_take_download(page, std::ptr::from_mut(&mut offer).cast(), copy) } {
        if offer.reply.is_some() { return offer.reply; }
    }
    None
}

impl Host {
    pub(crate) fn prepare(&mut self, socket: &io::Stdin) -> io::Result<(ToPage, Option<Vec<u8>>)> {
        let (ToPage::SetIdentity { id, identity }, None) = packet::request(socket)? else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        if let Err(reason) = set_identity(&identity) { return reject(socket, id, reason); }
        packet::reply(socket, &FromPage::IdentitySet { id }, None)?;
        let (request, Some(data)) = packet::request(socket)? else { return Err(io::ErrorKind::InvalidData.into()); };
        let address = request.address_text(&data).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        if request.id() <= id { return Err(io::ErrorKind::InvalidData.into()); }
        let id = request.id();
        #[cfg(feature = "embedded")]
        let child = self.root == super::super::Root::Frame;
        #[cfg(feature = "embedded")]
        if child && !matches!(request, ToPage::SetAddressWithReferrer { .. }) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let status = match &request {
            #[cfg(feature = "embedded")]
            // SAFETY: the isolated frame copies the two validated spans during this call.
            ToPage::SetAddressWithReferrer { referrer, .. } if child => unsafe {
                lb_frame_address(span(address), span(referrer))
            },
            #[cfg(feature = "embedded")]
            // SAFETY: the initialized top-level document copies the browser URL during this call.
            ToPage::SetAddress { .. } if address.starts_with("https://") => unsafe {
                lb_https_address(address.as_ptr(), address.len())
            },
            #[cfg(feature = "embedded")]
            // SAFETY: the initialized top-level document copies the validated span before returning.
            ToPage::SetRelayedAddress { .. } => unsafe {
                lb_relayed_address(address.as_ptr(), address.len())
            },
            // SAFETY: the host owns the initialized document. The URL is borrowed only for this call.
            ToPage::SetAddress { .. } => unsafe { lb_address(address.as_ptr(), address.len()) },
            #[cfg(feature = "embedded")]
            // SAFETY: the same initial document copies both validated spans before either owner is dropped.
            ToPage::SetAddressWithReferrer { referrer, .. } => unsafe {
                lb_address_with_referrer(address.as_ptr(), address.len(), span(referrer))
            },
            _ => return Err(io::ErrorKind::InvalidData.into()),
        };
        if status != 0 { return reject(socket, id, Failure::Unsupported); }
        packet::reply(socket, &FromPage::AddressSet { id }, None)?;
        let address_id = id;
        let mut last = address_id;
        let mut remaining = web_protocol::MAX_SCRIPT;
        loop {
            let (request, data) = packet::request(socket)?;
            let id = request.id();
            if id <= last { return Err(io::ErrorKind::InvalidData.into()); }
            #[cfg(feature = "embedded")]
            if last == address_id && data.is_none()
                && let ToPage::Emulate { width, height, locale, time_zone, .. } = &request {
                if let Err(reason) = emulate(*width, *height, locale, time_zone) { return reject(socket, id, reason); }
                packet::reply(socket, &FromPage::Emulated { id }, None)?;
                last = id;
                continue;
            }
            #[cfg(feature = "embedded")]
            if let ToPage::EnableExternal { .. } = request {
                if child || self.external_messages || !self.preloads.is_empty() {
                    return reject(socket, id, Failure::Unsupported);
                }
                self.external_messages = true;
                packet::reply(socket, &FromPage::Prepared { id }, None)?;
                last = id;
                continue;
            }
            let world = match request {
                ToPage::Preload { .. } => None,
                ToPage::PreloadWorld { slot, .. } => Some(slot),
                _ => return Ok((request, data)),
            };
            let bytes = data.ok_or(io::ErrorKind::InvalidData)?;
            if let Err(reason) = preload(&mut self.preloads, &mut remaining, world, &bytes) {
                return reject(socket, id, reason);
            }
            packet::reply(socket, &FromPage::Prepared { id }, None)?;
            last = id;
        }
    }

    pub(super) fn open(&mut self, html: &[u8], encoding: super::super::DocumentEncoding) {
        let scripts = std::mem::take(&mut self.preloads);
        let mut spans = Vec::new();
        if self.external_messages {
            // LB_EXTERNAL_WORLD is reserved for this built-in installer.
            spans.push(Preload { source: span(concat!("(", include_str!("extension-send.js"), ")()")), world: u8::MAX });
        }
        spans.extend(scripts.iter().map(|(world, source)| Preload {
            source: span(source),
            world: world.map_or(0, WorldSlot::get),
        }));
        // SAFETY: the sealed HTML, scripts and span array remain readable for this one
        // synchronous open. The facade copies sources and Drop releases the live page.
        self.page = unsafe { lb_open_encoded(html.as_ptr(), html.len(), spans.as_ptr(), spans.len(), encoding as u8) };
    }

    #[cfg(feature = "embedded")]
    fn navigation(&mut self, id: NonZeroU64, path: &mut [u8]) -> Result<Option<FromPage>, Failure> {
        let (mut mode, mut written) = (0, 0);
        // SAFETY: the page is live on this thread and borrows the three disjoint outputs only for this call.
        let status = unsafe { lb_take_navigation(self.page, &mut mode, path.as_mut_ptr(), path.len(), &mut written) };
        super::check(status, written, path.len())?;
        use web_protocol::NavigationMode::{Push, Replace};
        let value = std::str::from_utf8(&path[..written]).map_err(|_| Failure::Internal)?.to_owned();
        Ok(Some(match mode {
            0 if written == 0 => return Ok(None),
            1 => FromPage::Navigate { id, mode: Push, reference: value },
            2 => FromPage::Navigate { id, mode: Replace, reference: value },
            3 => FromPage::NavigateUrl { id, mode: Push, address: value },
            4 => FromPage::NavigateUrl { id, mode: Replace, address: value },
            5 => FromPage::FragmentChanged { id, mode: Push, address: value },
            6 => FromPage::FragmentChanged { id, mode: Replace, address: value },
            _ => return Err(Failure::Internal),
        }))
    }

    pub(super) fn request(&mut self, request: ToPage, data: Option<Vec<u8>>) -> Result<Reply, Failure> {
        let id = request.id();
        let response = match (request, data) {
            #[cfg(feature = "embedded")]
            (ToPage::Emulate { width, height, locale, time_zone, .. }, None) => {
                emulate(width, height, &locale, &time_zone)?;
                FromPage::Emulated { id }
            }
            #[cfg(feature = "embedded")]
            (command @ (ToPage::NavigateFragment { .. } | ToPage::TraverseFragment { .. }), Some(data)) => {
                let address = command.address_text(&data).map_err(|_| Failure::Internal)?;
                // SAFETY: the open page owns the current thread and borrows this URL only for this call.
                let result = unsafe {
                    match command {
                        ToPage::TraverseFragment { delta, .. } => lb_traverse_fragment(self.page, address.as_ptr(), address.len(), delta),
                        _ => lb_navigate_fragment(self.page, address.as_ptr(), address.len()),
                    }
                };
                match result {
                    0 => FromPage::FragmentNavigated { id },
                    1 => return Err(Failure::Unsupported),
                    2 => return Err(Failure::Interrupted),
                    _ => return Err(Failure::Internal),
                }
            }
            (ToPage::SetIdentity { identity, .. }, None) => {
                set_identity(&identity)?;
                FromPage::IdentitySet { id }
            }
            (ToPage::Execute { .. }, Some(bytes)) => {
                let source = script(&bytes)?;
                let span = Span { data: source.as_ptr(), size: source.len() };
                // SAFETY: the live document is exclusive and the source remains valid during execution.
                match unsafe { lb_execute(self.page, span) } {
                    0 => FromPage::Executed { id },
                    2 => return Err(Failure::Exception),
                    _ => return Err(Failure::Internal),
                }
            }
            (ToPage::Title { .. }, None) => {
                let mut text = vec![0; web_protocol::MAX_STRING];
                let mut written = 0;
                // SAFETY: the document is open and both output slots are exclusively writable.
                let status = unsafe { lb_title(self.page, text.as_mut_ptr(), text.len(), &mut written) };
                super::check(status, written, text.len())?;
                let data = super::encode_text(&text[..written])?;
                return Ok((FromPage::Title { id, bytes: data.len() as u32 }, Some(data)));
            }
            #[cfg(feature = "embedded")]
            (ToPage::DeliverClient { source, .. }, Some(body)) => {
                super::super::dedicated::deliver_client(self.page, &source, &body)?;
                FromPage::Completed { id }
            }
            #[cfg(feature = "embedded")]
            (ToPage::ReadExtensionBlob { address, .. }, None) => return extension_blob(self.page, id, &address),
            #[cfg(feature = "embedded")]
            (ToPage::Socket { serial, event, .. }, None) => {
                super::socket::deliver(serial, event)?;
                FromPage::Completed { id }
            }
            #[cfg(feature = "embedded")]
            (ToPage::RemoteFrame { event, .. }, None) => {
                super::super::frame::deliver(event)?;
                FromPage::Completed { id }
            }
            #[cfg(feature = "embedded")]
            (ToPage::WebLock { notice, .. }, None) => {
                let (number, stolen) = match notice {
                    web_protocol::LockNotice::Grant(number) => (number, false),
                    web_protocol::LockNotice::Stolen(number) => (number, true),
                };
                // SAFETY: the renderer owns the open page and dispatch is synchronous.
                if !unsafe { lb_web_lock_notice(self.page, number.get(), stolen) } { return Err(Failure::Internal); }
                FromPage::Completed { id }
            }
            #[cfg(feature = "embedded")]
            (ToPage::ExtensionMessage { message, .. }, None) => {
                let slot = message.slot.map_or(0, WorldSlot::get);
                // SAFETY: the live page and reply are borrowed only until dispatch completes.
                if !unsafe { lb_extension_reply(self.page, slot, message.serial.get(), span(message.payload.text()),
                    super::super::dedicated::extension_kind(&message.payload)) } {
                    return Err(Failure::Internal);
                }
                FromPage::Completed { id }
            }
            #[cfg(feature = "embedded")]
            (ToPage::Worker { serial, event, .. }, None) => {
                super::super::dedicated::deliver(serial, event)?;
                FromPage::Completed { id }
            }
            (ToPage::TakeRequest { .. }, None) => {
                #[cfg(feature = "embedded")]
                if let Some(reply) = download(self.page, id) { return Ok(reply); }
                #[cfg(feature = "embedded")]
                // SAFETY: the worker owns this live top-level document throughout the call.
                if unsafe { lb_take_popup_close(self.page) } { return Ok((FromPage::ClosePopup { id }, None)); }
                #[cfg(feature = "embedded")]
                if let Some(message) = super::super::frame::take(id) { return Ok((message, None)); }
                #[cfg(feature = "embedded")]
                if let Some(message) = super::socket::take(id) { return Ok((message, None)); }
                #[cfg(feature = "embedded")]
                if let Some(message) = super::super::dedicated::take_extension(id)? { return Ok((message, None)); }
                #[cfg(feature = "embedded")]
                if let Some(message) = super::super::dedicated::take(id)? { return Ok((message, None)); }
                let mut path = [0; web_protocol::MAX_PATH];
                #[cfg(feature = "embedded")]
                if let Some(message) = self.navigation(id, &mut path)? { return Ok((message, None)); }
                match Self::take_transfer(self.page, id, &mut path)? {
                    Some(reply) => return Ok(reply),
                    #[cfg(feature = "embedded")]
                    None => {
                        if let Some(message) = super::super::frame::take(id) { return Ok((message, None)); }
                        if let Some(message) = super::socket::take(id) { return Ok((message, None)); }
                        if let Some(message) = super::super::dedicated::take_extension(id)? { return Ok((message, None)); }
                        if let Some(message) = super::super::dedicated::take(id)? { return Ok((message, None)); }
                        if let Some(message) = self.navigation(id, &mut path)? { return Ok((message, None)); }
                        let mut delay = 0;
                        // SAFETY: the live page and delay slot are exclusive for this call.
                        if unsafe { lb_next_wake(self.page, &mut delay) } != 0 { return Err(Failure::Internal); }
                        let mut pcm = [0; web_protocol::AUDIO_BYTES];
                        // SAFETY: The mixer can borrow both slots exclusively until this page poll returns.
                        let audio = unsafe { lb_poll_audio(pcm.as_mut_ptr(), pcm.len(), &mut delay) };
                        match (audio, std::num::NonZeroU32::new(delay)) {
                            (0, None) => FromPage::Idle { id },
                            (0, Some(milliseconds)) => FromPage::WakeAfter { id, milliseconds },
                            (1, Some(milliseconds)) => FromPage::Audio { id, milliseconds, pcm: Box::new(pcm) },
                            _ => return Err(Failure::Internal),
                        }
                    }
                    #[cfg(not(feature = "embedded"))]
                    None => FromPage::Idle { id },
                }
            }
            (request, data) => Self::finish_transfer(self.page, request, data)?,
        };
        Ok((response, None))
    }

    #[cfg(feature = "embedded")]
    pub(crate) fn take_worker_request(id: NonZeroU64) -> Result<Option<FromPage>, Failure> {
        match Self::take_transfer(std::ptr::null_mut(), id, &mut [0; web_protocol::MAX_PATH])? {
            None => Ok(None),
            Some((message, None)) => Ok(Some(message)),
            Some((_, Some(_))) => Err(Failure::Internal),
        }
    }

    fn take_transfer(page: *mut c_void, id: NonZeroU64, path: &mut [u8]) -> Result<Option<Reply>, Failure> {
        let (mut kind, mut serial, mut written) = (u32::MAX, 0, 0);
        // SAFETY: the current agent is live on this thread. Null selects the worker role.
        let status = unsafe { lb_take_request(page, &mut kind, &mut serial, path.as_mut_ptr(), path.len(), &mut written) };
        super::check(status, written, path.len())?;
        let Some(serial) = NonZeroU64::new(serial) else {
            return if written == 0 { Ok(None) } else { Err(Failure::Internal) };
        };
        let reference = std::str::from_utf8(&path[..written]).map_err(|_| Failure::Internal)?;
        let kind = match kind {
            0 => RequestKind::Fetch,
            1 => RequestKind::Style,
            #[cfg(feature = "embedded")]
            3 if !page.is_null() => {
                let mut body = span("");
                let mut media = u8::MAX;
                // SAFETY: lb_take_request just returned this serial on the same page.
                if !unsafe { lb_post_body(page, serial.get(), &mut media, &mut body) } || body.size > web_protocol::MAX_POST {
                    return Err(Failure::Internal);
                }
                let content = web_protocol::PostType::try_from(media).map_err(|_| Failure::Internal)?;
                let mut data = Vec::new();
                if body.size != 0 {
                    // SAFETY: no other page call can run before the pending request's bytes are copied.
                    data.extend_from_slice(unsafe { std::slice::from_raw_parts(body.data, body.size) });
                }
                let message = FromPage::Post { id, serial, reference: reference.into(), content, bytes: data.len() as u32 };
                return Ok(Some((message, Some(data))));
            }
            2 => RequestKind::Script,
            4 if page.is_null() => {
                let message = FromPage::InterceptExtensionRead { id, serial, reference: reference.into() };
                return Ok(Some((message, None)));
            }
            _ => return Err(Failure::Internal),
        };
        Ok(Some((FromPage::Request { id, serial, kind, reference: reference.into() }, None)))
    }

    #[cfg(feature = "embedded")]
    pub(crate) fn worker_response(request: ToPage, data: Option<Vec<u8>>) -> Result<FromPage, Failure> {
        Self::finish_transfer(std::ptr::null_mut(), request, data)
    }

    fn finish_transfer(page: *mut c_void, request: ToPage, data: Option<Vec<u8>>) -> Result<FromPage, Failure> {
        let id = request.id();
        Ok(match (request, data) {
            (ToPage::CheckRequest { serial, .. }, None) => {
                let mut active = 0;
                // SAFETY: the current agent and the output are exclusively borrowed for this call.
                let status = unsafe { lb_check_request(page, serial.get(), &mut active) };
                let state = match (status, active) {
                    (0, 1) => RequestState::Live,
                    (0, 0) => RequestState::Aborted,
                    _ => return Err(Failure::Internal),
                };
                FromPage::RequestState { id, serial, state }
            }
            (message @ ToPage::Response { serial, status, format, .. }, Some(data)) => {
                let (kind, body) = match format {
                    ResponseFormat::Text => (0, message.response_text(&data).map_err(|_| Failure::Internal)?.as_bytes()),
                    ResponseFormat::Wasm => (1, message.wasm_bytes(&data).map_err(|_| Failure::Internal)?),
                    ResponseFormat::Json => (4, message.json_text(&data).map_err(|_| Failure::Internal)?.as_bytes()),
                    ResponseFormat::Png => (3, message.png_bytes(&data).map_err(|_| Failure::Internal)?),
                    ResponseFormat::Location => (2, message.redirect_location(&data).map_err(|_| Failure::Internal)?.as_bytes()),
                };
                // SAFETY: the current agent consumes the borrowed response bytes synchronously.
                if unsafe { lb_response(page, serial.get(), status.into(), kind, body.as_ptr(), body.len()) } != 0 {
                    return Err(Failure::Internal);
                }
                FromPage::Completed { id }
            }
            (ToPage::NetworkError { serial, .. }, None) => {
                // SAFETY: the agent is live and the owning thread has exclusive access.
                if unsafe { lb_network_error(page, serial.get()) } != 0 { return Err(Failure::Internal); }
                FromPage::Completed { id }
            }
            _ => return Err(Failure::Unsupported),
        })
    }
}

fn preload(
    batch: &mut Vec<(Option<WorldSlot>, String)>, remaining: &mut usize, world: Option<WorldSlot>, bytes: &[u8],
) -> Result<(), Failure> {
    if batch.len() >= web_protocol::MAX_PRELOADS || bytes.len() > *remaining {
        return Err(Failure::Limit);
    }
    batch.push((world, script(bytes)?));
    *remaining -= bytes.len();
    Ok(())
}

fn script(bytes: &[u8]) -> Result<String, Failure> {
    let units = Utf16::Script.decode(bytes).map_err(|error| match error {
        web_protocol::Error::AttachmentTooLarge => Failure::Limit,
        _ => Failure::Internal,
    })?;
    String::from_utf16(&units).map_err(|_| Failure::Unsupported)
}

fn reject(socket: &io::Stdin, id: NonZeroU64, reason: Failure) -> io::Result<(ToPage, Option<Vec<u8>>)> {
    packet::reply(socket, &FromPage::Failed { id, reason }, None)?;
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use web_protocol::{MAX_PRELOADS, MAX_SCRIPT};

    #[test]
    fn scripts_are_bounded_in_wire_bytes() {
        let mut batch = Vec::new();
        let mut remaining = MAX_SCRIPT;
        assert_eq!(preload(&mut batch, &mut remaining, None, &0xd800u16.to_le_bytes()), Err(Failure::Unsupported));
        assert!(batch.is_empty());
        assert_eq!(remaining, MAX_SCRIPT);
        let mut input = 0x4e00u16.to_le_bytes().repeat(MAX_SCRIPT / 2);
        assert_eq!(script(&input).unwrap().len(), MAX_SCRIPT / 2 * 3);
        let world = WorldSlot::new(1).unwrap();
        preload(&mut batch, &mut remaining, Some(world), &input).unwrap();
        assert_eq!(batch[0].0, Some(world));
        assert_eq!(remaining, 0);
        assert_eq!(preload(&mut batch, &mut remaining, None, &[0, 0]), Err(Failure::Limit));
        for _ in 1..MAX_PRELOADS {
            preload(&mut batch, &mut remaining, None, &[]).unwrap();
        }
        assert_eq!(preload(&mut batch, &mut remaining, Some(world), &[]), Err(Failure::Limit));
        assert_eq!(batch.len(), MAX_PRELOADS);
        input.extend([0, 0]);
        assert_eq!(script(&input), Err(Failure::Limit));
    }
}
