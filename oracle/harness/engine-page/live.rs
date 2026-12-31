//! One initialized Ladybird document on the page worker's initial thread.
use std::ffi::{c_int, c_void};
use std::io;

use web_protocol::{Failure, FromPage, MouseAction, ToPage, Utf16};

use super::{Reply, packet};

#[cfg(feature = "local-page")]
#[path = "inspection.rs"]
mod inspection;

#[cfg(feature = "local-page")]
#[path = "services.rs"]
pub(super) mod services;

#[cfg(feature = "local-page")]
#[path = "viewport.rs"]
mod viewport;

#[cfg(feature = "requests")]
#[path = "requests.rs"]
mod requests;
#[cfg(feature = "embedded")]
pub(super) use requests::set_identity;

#[cfg(feature = "embedded")]
#[path = "socket-page.rs"]
mod socket;

#[cfg(feature = "requests")]
#[path = "tree.rs"]
mod tree;

#[cfg_attr(all(not(feature = "embedded"), feature = "pixels", feature = "requests"), link(name = "web-probe-local-page"))]
#[cfg_attr(all(feature = "pixels", not(feature = "requests")), link(name = "web-probe-pixels"))]
#[cfg_attr(all(feature = "requests", not(feature = "pixels")), link(name = "web-probe-requests"))]
#[cfg_attr(not(any(feature = "pixels", feature = "requests")), link(name = "web-probe"))]
#[repr(C)]
#[derive(Default)]
struct FramePoint {
    x: u32,
    y: u32,
}

unsafe extern "C" {
    unsafe fn lb_initialize() -> c_int;
    #[cfg(feature = "embedded")]
    unsafe fn lb_initialize_frame() -> c_int;
    #[cfg(not(feature = "requests"))]
    unsafe fn lb_open(html: *const u8, length: usize) -> *mut c_void;
    unsafe fn lb_serialize(page: *mut c_void, output: *mut u8, capacity: usize, written: &mut usize) -> c_int;
    #[cfg(feature = "local-page")]
    unsafe fn lb_query(page: *mut c_void, scope: u32, selector: *const u16, length: usize, node: &mut u32) -> c_int;
    #[cfg(feature = "embedded")]
    unsafe fn lb_resolve_node(page: *mut c_void, node: u32, id: u64) -> c_int;
    #[cfg(not(feature = "local-page"))]
    unsafe fn lb_eval(page: *mut c_void, source: *const u8, length: usize,
        output: *mut u8, capacity: usize, written: &mut usize) -> c_int;
    #[cfg(feature = "embedded")]
    unsafe fn lb_selection(page: *mut c_void, output: *mut u8, capacity: usize, written: &mut usize) -> c_int;
    #[cfg(feature = "embedded")]
    unsafe fn lb_keyboard(page: *mut c_void, phase: u8, key: u8, units: *const u16, length: usize) -> c_int;
    unsafe fn lb_mouse(page: *mut c_void, x: f64, y: f64, action: u32, click_count: u32, point: &mut FramePoint) -> c_int;
    #[cfg(feature = "pixels")]
    unsafe fn lb_render(page: *mut c_void, output: *mut u8, capacity: usize, written: &mut usize) -> c_int;
    #[cfg(feature = "local-page")]
    unsafe fn lb_capture(page: *mut c_void, width: u32, height: u32, output: *mut u8,
        capacity: usize, written: &mut usize) -> c_int;
    #[cfg(feature = "embedded")]
    unsafe fn lb_present(page: *mut c_void, width: u32, height: u32, layer: *mut Placement,
        output: *mut u8, capacity: usize) -> c_int;
    #[cfg(feature = "embedded")]
    unsafe fn lb_render_layer(page: *mut c_void, width: u32, height: u32, whole: bool,
        layer: &mut Placement, output: *mut u8, capacity: usize) -> c_int;
    unsafe fn lb_close(page: *mut c_void);
}

#[cfg(feature = "pixels")]
#[derive(Clone, Copy, PartialEq)]
enum Paint {
    Viewport,
    #[cfg(feature = "local-page")]
    Document,
    #[cfg(feature = "embedded")]
    Window,
}

#[cfg(feature = "embedded")]
#[repr(C)]
struct Placement {
    width: u32,
    height: u32,
    left: i32,
    top: i32,
    visible: u32,
}

pub(super) struct Host {
    #[cfg(feature = "embedded")]
    root: super::Root,
    page: *mut c_void,
    #[cfg(feature = "requests")]
    tree: tree::Tree,
    #[cfg(feature = "requests")]
    preloads: Vec<(Option<web_protocol::WorldSlot>, String)>,
    external_messages: bool,
}

impl Drop for Host {
    fn drop(&mut self) {
        #[cfg(feature = "embedded")]
        {
            super::dedicated::release();
            socket::release();
        }
        // SAFETY: the initial thread owns the sole handle until drop. The
        // facade accepts null if opening the document failed or was skipped.
        unsafe { lb_close(self.page) }
    }
}

impl Host {
    #[cfg(feature = "pixels")]
    fn pixels(&mut self, id: std::num::NonZeroU64, width: u32, height: u32, paint: Paint) -> Result<(FromPage, Vec<u8>), Failure> {
        let frame = FromPage::Frame { id, width, height };
        let mut rgba = buffer(&frame)?;
        #[cfg(feature = "embedded")]
        if let Some(viewport) = super::frame::child_viewport() {
            let mut layer = Placement { width: viewport.width(), height: viewport.height(), left: 0, top: 0, visible: 0 };
            // SAFETY: this page owns the live document. The facade checks the full buffer
            // extent before replay and borrows both outputs exclusively until it returns.
            let status = unsafe {
                match paint {
                    Paint::Window => lb_present(self.page, width, height, &mut layer, rgba.as_mut_ptr(), rgba.len()),
                    _ => lb_render_layer(self.page, width, height, paint == Paint::Document,
                                         &mut layer, rgba.as_mut_ptr(), rgba.len()),
                }
            };
            check(status, 0, rgba.len())?;
            return match layer.visible {
                0 => {
                    compose(status, rgba.len(), &mut rgba)?;
                    Ok((frame, rgba))
                }
                1 => {
                    let layer = web_protocol::FrameLayer { width, height, left: layer.left, top: layer.top };
                    Ok((FromPage::Layer { id, layer }, rgba))
                }
                _ => Err(Failure::Internal),
            };
        }
        let mut written = 0;
        // SAFETY: dispatch owns the open document and the exclusive buffer for
        // the checked frame size. A null layer requests a single opaque viewport.
        let status = unsafe {
            match paint {
                Paint::Viewport => lb_render(self.page, rgba.as_mut_ptr(), rgba.len(), &mut written),
                #[cfg(feature = "local-page")]
                Paint::Document => lb_capture(self.page, width, height, rgba.as_mut_ptr(), rgba.len(), &mut written),
                #[cfg(feature = "embedded")]
                Paint::Window => {
                    written = rgba.len();
                    lb_present(self.page, width, height, std::ptr::null_mut(), rgba.as_mut_ptr(), rgba.len())
                }
            }
        };
        compose(status, written, &mut rgba)?;
        Ok((frame, rgba))
    }

    pub(super) fn initialize(root: super::Root) -> io::Result<Self> {
        // SAFETY: a fresh single-threaded worker initializes one root before any page input.
        let status = unsafe {
            match root {
                super::Root::Top => lb_initialize(),
                #[cfg(feature = "embedded")]
                super::Root::Frame => lb_initialize_frame(),
            }
        };
        if status != 0 { return Err(io::Error::other("page initialization failed")); }
        #[cfg(feature = "local-page")]
        services::install()?;
        #[cfg(feature = "embedded")]
        {
            socket::install();
            super::frame::install();
            if root == super::Root::Top { super::dedicated::install(); }
        }
        Ok(Self {
            #[cfg(feature = "embedded")]
            root,
            page: std::ptr::null_mut(),
            #[cfg(feature = "requests")]
            tree: tree::Tree::default(),
            #[cfg(feature = "requests")]
            preloads: Vec::new(),
            external_messages: false,
        })
    }

    fn serialize(&self) -> Result<Vec<u8>, Failure> {
        let mut output = vec![0; web_protocol::MAX_DOM];
        let mut written = 0;
        // SAFETY: the document remains open, both outputs are exclusive and
        // the facade is given the exact length of the writable byte buffer.
        let status = unsafe { lb_serialize(self.page, output.as_mut_ptr(), output.len(), &mut written) };
        check(status, written, output.len())?;
        output.truncate(written);
        std::str::from_utf8(&output).map_err(|_| Failure::Internal)?;
        Ok(output)
    }

    #[cfg(not(feature = "local-page"))]
    fn string_result(&mut self, source: &str) -> Result<Vec<u8>, Failure> {
        let mut output = vec![0; web_protocol::MAX_STRING];
        let mut written = 0;
        // SAFETY: the live document is exclusively borrowed, the source and
        // writable buffers are disjoint and remain valid until the call returns.
        let status = unsafe {
            lb_eval(self.page, source.as_ptr(), source.len(), output.as_mut_ptr(), output.len(), &mut written)
        };
        check(status, written, output.len())?;
        encode_text(&output[..written])
    }

    fn script_source(bytes: &[u8]) -> Result<String, Failure> {
        let units = Utf16::Script.decode(bytes).map_err(|_| Failure::Internal)?;
        let source = String::from_utf16(&units).map_err(|_| Failure::Unsupported)?;
        if source.len() > web_protocol::MAX_SCRIPT { return Err(Failure::Limit); }
        Ok(source)
    }

    fn dispatch(&mut self, request: ToPage, data: Option<Vec<u8>>) -> Result<Reply, Failure> {
        if self.page.is_null() { return Err(Failure::Internal); }
        #[cfg(feature = "local-page")]
        let by_value = matches!(&request, ToPage::EvaluateByValue { .. } | ToPage::EvaluateWorldByValue { .. });
        match (request, data) {
            (ToPage::Evaluate { id, .. } | ToPage::EvaluateByValue { id, .. }, Some(bytes)) => {
                let source = Self::script_source(&bytes)?;
                #[cfg(feature = "local-page")]
                { self.inspect(id, inspection::Inspection::Immediate { source: &source, by_value, world: inspection::World::Main }) }
                #[cfg(not(feature = "local-page"))]
                {
                    let result = self.string_result(&source)?;
                    let value = web_protocol::Primitive::String { bytes: result.len() as u32 };
                    Ok((FromPage::Evaluated { id, value }, Some(result)))
                }
            }
            #[cfg(feature = "embedded")]
            (ToPage::InstallExtension { id, slot, .. }, Some(bytes)) => {
                self.install_extension(id, slot, &Self::script_source(&bytes)?)
            }
            #[cfg(feature = "embedded")]
            (ToPage::EvaluateExtension { id, slot, .. }, Some(bytes)) => {
                let source = Self::script_source(&bytes)?;
                self.inspect(id, inspection::Inspection::Extension(slot, &source))
            }
            #[cfg(feature = "embedded")]
            (ToPage::CreateWorld { id, slot }, None) => self.create_world(id, slot),
            #[cfg(feature = "embedded")]
            (ToPage::EvaluateWorld { id, slot, .. } | ToPage::EvaluateWorldByValue { id, slot, .. }, Some(bytes)) => {
                let source = Self::script_source(&bytes)?;
                self.inspect(id, inspection::Inspection::Immediate { source: &source, by_value, world: inspection::World::Inspector(slot) })
            }
            #[cfg(feature = "embedded")]
            (op @ (ToPage::Retain { .. } | ToPage::CallFunction { .. }), Some(bytes)) => self.inspect_object(&op, &bytes),
            #[cfg(feature = "embedded")]
            (ToPage::ReleaseObject { id, object }, None) => self.release_object(id, object),
            #[cfg(feature = "embedded")]
            (ToPage::AwaitValue { id, .. }, Some(bytes)) => {
                let source = Self::script_source(&bytes)?;
                self.inspect(id, inspection::Inspection::Await(&source))
            }
            #[cfg(feature = "embedded")]
            (ToPage::PollEvaluation { id, evaluation }, None) =>
                self.inspect(id, inspection::Inspection::Poll(evaluation)),
            #[cfg(feature = "embedded")]
            (ToPage::CancelEvaluation { id, evaluation }, None) => self.cancel_evaluation(id, evaluation),
            #[cfg(feature = "embedded")]
            (ToPage::SelectFile { id, key, filename, .. }, Some(bytes)) => {
                self.select_file(key, &filename, &bytes)?;
                Ok((FromPage::Completed { id }, None))
            }
            #[cfg(feature = "local-page")]
            (ToPage::Query { id, scope, .. }, Some(bytes)) => {
                let selector = Utf16::Selector.decode(&bytes).map_err(|_| Failure::Internal)?;
                let mut node = 0;
                // SAFETY: the active page, borrowed selector and exclusive output live for the whole call.
                let status = unsafe { lb_query(self.page, scope, selector.as_ptr(), selector.len(), &mut node) };
                check(status, 0, 0)?;
                if node as usize >= web_protocol::MAX_NODES { return Err(Failure::Limit); }
                Ok((FromPage::Selected { id, node: std::num::NonZeroU32::new(node) }, None))
            }
            #[cfg(feature = "local-page")]
            (request @ (ToPage::Viewport { .. } | ToPage::Scroll { .. } | ToPage::Reveal { .. }
                | ToPage::Wheel { .. } | ToPage::ContentQuads { .. } | ToPage::Capture { .. }), None) =>
                self.geometry(request),
            #[cfg(feature = "embedded")]
            (request @ ToPage::Boxes { .. }, None) => self.geometry(request),
            #[cfg(feature = "embedded")]
            (ToPage::ResolveNode { id, node }, None) => {
                // SAFETY: the owning thread borrows the live page exclusively.
                let status = unsafe { lb_resolve_node(self.page, node, id.get()) };
                if status == 6 { return Err(Failure::Limit); }
                check(status, 0, 0)?;
                Ok((FromPage::Retained { id, kind: web_protocol::ObjectKind::Node }, None))
            }
            #[cfg(feature = "embedded")]
            (ToPage::CopySelection { id }, None) => {
                let mut output = vec![0; web_protocol::MAX_INSERT_TEXT];
                let mut written = 0;
                // SAFETY: the exclusive page and output buffer are live through the synchronous copy.
                let status = unsafe { lb_selection(self.page, output.as_mut_ptr(), output.len(), &mut written) };
                if status == 3 { return Err(Failure::Unsupported); }
                check(status, written, output.len())?;
                output.truncate(written);
                let text = String::from_utf8(output).map_err(|_| Failure::Internal)?;
                Ok((FromPage::SelectionText { id, text }, None))
            }
            #[cfg(feature = "embedded")]
            (ToPage::Keyboard { id, input }, None) => {
                use web_protocol::KeyboardInput;
                let (phase, key, units) = match input {
                    KeyboardInput::Text(text) => (0, '\0', Some(text.encode_utf16().collect::<Vec<_>>())),
                    KeyboardInput::Paste(text) => (7, '\0', Some(text.encode_utf16().collect::<Vec<_>>())),
                    KeyboardInput::RawDown(c) => (1, c, None),
                    KeyboardInput::Down(c) => (2, c, None),
                    KeyboardInput::Character(c) => (3, c, None),
                    KeyboardInput::Up(c) => (4, c, None),
                    KeyboardInput::SelectAllDown => (5, 'a', None),
                    KeyboardInput::SelectAllUp => (6, 'a', None),
                    KeyboardInput::ShiftRawDown(c) => (1, c, None),
                    KeyboardInput::ShiftCharacter(c) => (3, c, None),
                    KeyboardInput::ShiftUp(c) => (4, c, None),
                };
                let key = u8::try_from(key).map_err(|_| Failure::Unsupported)?;
                let (data, len) = units.as_ref().map_or((std::ptr::null(), 0), |text| (text.as_ptr(), text.len()));
                // SAFETY: decoding checked the key and size. The active page is
                // exclusive on this thread and units are live through dispatch.
                match unsafe { lb_keyboard(self.page, phase, key, data, len) } {
                    0 => Ok((FromPage::KeyboardProcessed { id }, None)),
                    1 | 2 => Err(Failure::Unsupported),
                    _ => Err(Failure::Internal),
                }
            }
            (ToPage::Mouse { id, width, height, input }, None) => {
                #[cfg(feature = "local-page")]
                self.viewport(width, height)?;
                #[cfg(not(feature = "local-page"))]
                if (width, height) != (800, 600) { return Err(Failure::Unsupported); }
                let (action, count) = match input.action() {
                    MouseAction::Move => (0, 0),
                    MouseAction::Press { click_count } => (1, click_count),
                    MouseAction::Release { click_count } => (2, click_count),
                };
                let mut point = FramePoint::default();
                // SAFETY: the active document and child point are exclusively borrowed for this turn.
                let status = unsafe { lb_mouse(self.page, input.x(), input.y(), action, count.into(), &mut point) };
                match status {
                    0 => Ok((FromPage::MouseProcessed { id }, None)),
                    3 => Ok((FromPage::FrameInput { id, x: point.x, y: point.y }, None)),
                    1 | 2 => Err(Failure::Unsupported),
                    _ => Err(Failure::Internal),
                }
            }
            #[cfg(feature = "pixels")]
            (view @ (ToPage::Render { id, width, height } | ToPage::Present { id, width, height }), None) => {
                let paint = match view {
                    ToPage::Render { .. } => Paint::Viewport,
                    #[cfg(feature = "embedded")]
                    ToPage::Present { .. } => Paint::Window,
                    _ => return Err(Failure::Unsupported),
                };
                #[cfg(feature = "local-page")]
                let metrics = self.viewport(width, height)?;
                #[cfg(not(feature = "local-page"))]
                if (width, height) != (800, 600) { return Err(Failure::Unsupported); }
                let (frame, mut rgba) = self.pixels(id, width, height, paint)?;
                #[cfg(feature = "local-page")]
                viewport::gutters(&mut rgba, width, height, metrics);
                Ok((frame, Some(rgba)))
            }
            #[cfg(feature = "embedded")]
            (ToPage::Accessibility { id }, None) => self.accessibility(id),
            #[cfg(feature = "embedded")]
            (ToPage::LocalFrames { id }, None) => {
                // SAFETY: this host owns the current page and no script can reenter the visitor.
                unsafe { super::frame::inventory(self.page, id) }
            }
            #[cfg(feature = "requests")]
            (request @ (ToPage::Counters { .. } | ToPage::HeapUsage { .. } | ToPage::CollectGarbage { .. }
                | ToPage::ObserveChanges { .. } | ToPage::Snapshot { .. } | ToPage::DrainChanges { .. } | ToPage::DisableChanges { .. }), None) =>
                self.read_document(request),
            (ToPage::Serialize { id } | ToPage::OuterHtml { id, node: 0 }, None) => {
                let dom = self.serialize()?;
                Ok((FromPage::Serialized { id, bytes: dom.len() as u32 }, Some(dom)))
            }
            #[cfg(feature = "requests")]
            (request, data) => self.request(request, data),
            #[cfg(not(feature = "requests"))]
            _ => Err(Failure::Unsupported),
        }
    }

    pub(super) fn serve(mut self, socket: &io::Stdin, commit: ToPage, html: &[u8], encoding: super::DocumentEncoding) -> io::Result<()> {
        let id = commit.id();
        {
            #[cfg(feature = "local-page")]
            let _turn = services::Turn::begin(&commit)?;
            // SAFETY: initialize succeeded, the sealed fixture remains readable
            // for this one open and the returned handle is released by Drop.
            #[cfg(not(feature = "requests"))]
            {
                let super::DocumentEncoding::Utf8 = encoding;
                self.page = unsafe { lb_open(html.as_ptr(), html.len()) };
            }
            #[cfg(feature = "requests")]
            self.open(html, encoding);
        }
        let mut last = id;
        let mut reply = if self.page.is_null() { Err(Failure::Internal) } else {
            self.serialize().map(|dom| (FromPage::Loaded { id, bytes: dom.len() as u32 }, Some(dom)))
        };
        loop {
            let (message, attachment) = reply.unwrap_or_else(|reason| (FromPage::Failed { id: last, reason }, None));
            packet::reply(socket, &message, attachment.as_deref())?;
            drop(attachment);
            let (request, data) = packet::request(socket)?;
            if request.id() <= last { return Err(io::ErrorKind::InvalidData.into()); }
            last = request.id();
            if let ToPage::Stop { id } = request {
                drop(self);
                return packet::reply(socket, &FromPage::Stopped { id }, None);
            }
            #[cfg(feature = "local-page")]
            let _turn = services::Turn::begin(&request)?;
            reply = self.dispatch(request, data);
        }
    }
}

fn encode_text(bytes: &[u8]) -> Result<Vec<u8>, Failure> {
    let text = std::str::from_utf8(bytes).map_err(|_| Failure::Internal)?;
    let units: Vec<_> = text.encode_utf16().collect();
    Utf16::String.encode(&units).map_err(|_| Failure::Limit)
}

#[cfg(feature = "pixels")]
fn buffer(frame: &FromPage) -> Result<Vec<u8>, Failure> {
    let size = frame.attachment_len().map_err(|_| Failure::Limit)?.ok_or(Failure::Internal)?;
    Ok(vec![0; size])
}

#[cfg(feature = "pixels")]
fn compose(status: c_int, written: usize, rgba: &mut [u8]) -> Result<(), Failure> {
    check(status, written, rgba.len())?;
    if written != rgba.len() { return Err(Failure::Internal); }
    // The facade supplies premultiplied bytes. The page canvas is opaque white.
    for pixel in rgba.chunks_exact_mut(4) {
        let background = 255 - pixel[3];
        for channel in &mut pixel[..3] {
            *channel = channel.checked_add(background).ok_or(Failure::Internal)?;
        }
        pixel[3] = 255;
    }
    Ok(())
}

fn check(status: c_int, written: usize, capacity: usize) -> Result<(), Failure> {
    match status {
        0 if written <= capacity => Ok(()),
        2 => Err(Failure::Unsupported),
        3 => Err(Failure::Limit),
        _ => Err(Failure::Internal),
    }
}
