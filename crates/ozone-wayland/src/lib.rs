mod repeat;

use std::collections::{HashMap, VecDeque};
use std::error::Error;
use std::fs::File;
use std::io;
use std::time::Instant;
use std::os::fd::AsFd;
use std::os::unix::fs::FileTypeExt;
use std::os::unix::net::UnixStream;

use wayland_client::{Connection, Dispatch, EventQueue, NoopIgnore, Proxy, QueueHandle};
use wayland_client::globals::{Global, GlobalList, GlobalListHandler};
use wayland_client::protocol::{wl_buffer, wl_callback, wl_compositor, wl_data_device, wl_data_device_manager, wl_data_offer, wl_data_source, wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface};
use wayland_protocols::xdg::shell::client::{xdg_popup, xdg_positioner, xdg_surface, xdg_toplevel, xdg_wm_base};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis { Horizontal, Vertical }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AxisSource { Wheel, Finger, Continuous, WheelTilt }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface { Toplevel, Popup }

/// Keep the icon file unchanged and untruncated until its buffer is released.
#[derive(Debug)]
pub struct DragIcon<'a> {
    pub buffer_id: u64,
    pub file: &'a File,
    pub size: (i32, i32),
}

#[derive(Debug)]
pub struct PopupPosition {
    pub size: (i32, i32),
    pub anchor_rect: (i32, i32, i32, i32),
    pub anchor: xdg_positioner::Anchor,
    pub gravity: xdg_positioner::Gravity,
    pub constraints: xdg_positioner::ConstraintAdjustment,
}

#[derive(Debug)]
pub enum Event {
    Configure { width: i32, height: i32 },
    /// Subpixel layout and transform are the unsigned protocol values from wl_output.geometry.
    OutputGeometry { name: u32, x: i32, y: i32, physical_width: i32, physical_height: i32, subpixel: u32, make: String, model: String, transform: u32 },
    OutputMode { name: u32, width: i32, height: i32, refresh_millihz: i32, current: bool, preferred: bool },
    OutputScale { name: u32, scale: i32 },
    OutputDone { name: u32 },
    Frame { surface: Surface, id: u64, time: u32 },
    FrameCancelled { surface: Surface, id: u64 },
    Released { id: u64 },
    Close,
    PopupConfigure { x: i32, y: i32, width: i32, height: i32 },
    PopupDone,
    /// A replacement does not release the previous offer; release it after its transfers end.
    Selection { offer: Option<u64>, mime_types: Vec<String> },
    /// Write the requested bytes and close the destination to finish the transfer.
    SelectionSend { source: u64, mime_type: String, destination: File },
    SelectionCancelled { source: u64 },
    DragCancelled { source: u64 },
    DragDropPerformed { source: u64 },
    DragFinished { source: u64 },
    DragSend { source: u64, mime_type: String, destination: File },
    DragEnter { serial: u32, surface: Surface, x: f64, y: f64, offer: Option<u64>, mime_types: Vec<String> },
    DragMotion { time: u32, x: f64, y: f64 },
    DragLeave,
    DragDrop,
    Key { serial: u32, key: u32, pressed: bool },
    /// Held key repeated after synchronizing pending input with the compositor.
    KeyRepeated { key: u32 },
    /// XKB keymap file and byte length; the file offset is unspecified.
    Keymap { file: File, size: u32 },
    PointerButton { serial: u32, button: u32, pressed: bool },
    PointerMotion { time: u32, x: f64, y: f64 },
    PointerAxis { time: u32, axis: Axis, value: f64 },
    PointerAxisSource { source: AxisSource },
    PointerAxisDiscrete { axis: Axis, steps: i32 },
    PointerAxisStop { time: u32, axis: Axis },
    PointerFrame,
    PointerEnter { surface: Surface, serial: u32, x: f64, y: f64 },
    PointerLeave { surface: Surface, serial: u32 },
    KeyboardEnter { surface: Surface, serial: u32 },
    KeyboardLeave { surface: Surface, serial: u32 },
    KeyboardModifiers { serial: u32, depressed: u32, latched: u32, locked: u32, group: u32 },
    KeyboardRepeat { rate: i32, delay: i32 },
}

struct Handler;
struct OutputHandler { name: u32 }
struct BufferId(u64);
struct FrameHandler { id: u64, generation: u64 }

struct PendingFrame { surface: Surface, generation: u64 }
struct PopupHandler;

#[derive(Clone, Copy)]
enum SourceKind { Selection, Drag }

struct Source { proxy: wl_data_source::WlDataSource, mime_types: Vec<String>, token: u64, kind: SourceKind }

struct Offer { proxy: wl_data_offer::WlDataOffer, mime_types: Vec<String>, token: u64 }

struct Popup {
    surface: wl_surface::WlSurface,
    xdg_surface: xdg_surface::XdgSurface,
    role: xdg_popup::XdgPopup,
}

struct State {
    repeat: repeat::Repeat,
    events: VecDeque<Event>,
    size: (i32, i32),
    configured: bool,
    overflowed: bool,
    invalid_event: bool,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,
    toplevel_surface: Option<wl_surface::WlSurface>,
    popup_surface: Option<wl_surface::WlSurface>,
    popup_geometry: (i32, i32, i32, i32),
    popup_configured: bool,
    buffers: HashMap<u64, wl_buffer::WlBuffer>,
    pending_frames: HashMap<u64, PendingFrame>,
    next_frame_generation: u64,
    offers: HashMap<wayland_client::backend::ObjectId, Offer>,
    selection: Option<wayland_client::backend::ObjectId>,
    next_offer: u64,
    sources: HashMap<wayland_client::backend::ObjectId, Source>,
    next_source: u64,
    drag_active: bool,
    drag_entered: bool,
    drag_offer: Option<wayland_client::backend::ObjectId>,
    drop_offer: Option<wayland_client::backend::ObjectId>,
}

impl State {
    fn next_frame(&mut self) -> Result<u64, io::Error> {
        let generation = self.next_frame_generation.checked_add(1).ok_or_else(|| io::Error::other("frame generation exhausted"))?;
        self.next_frame_generation = generation;
        Ok(generation)
    }

    fn finish_frame(&mut self, id: u64, generation: u64) -> Option<Surface> {
        if self.pending_frames.get(&id).is_some_and(|frame| frame.generation == generation) {
            self.pending_frames.remove(&id).map(|frame| frame.surface)
        } else {
            None
        }
    }

    fn buffer_busy(&self, id: u64) -> bool {
        self.buffers.contains_key(&id) || self.pending_frames.contains_key(&id)
    }

    fn surface(&mut self, surface: &wl_surface::WlSurface) -> Option<Surface> {
        if self.toplevel_surface.as_ref() == Some(surface) { Some(Surface::Toplevel) }
        else if self.popup_surface.as_ref() == Some(surface) { Some(Surface::Popup) }
        else { self.invalid_event = true; None }
    }

    fn check_events(&self) -> io::Result<()> {
        if self.invalid_event { return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid Wayland event")); }
        if self.overflowed { return Err(io::Error::other("Wayland event queue overflow")); }
        Ok(())
    }

    fn emit(&mut self, event: Event) {
        if self.events.len() == 256 {
            self.overflowed = true;
        } else if !self.overflowed {
            self.events.push_back(event);
        }
    }
}

impl GlobalListHandler for State {}

pub struct Window {
    queue: EventQueue<State>,
    state: State,
    globals: Vec<Global>,
    compositor: wl_compositor::WlCompositor,
    shm: wl_shm::WlShm,
    surface: wl_surface::WlSurface,
    cursor: Option<wl_surface::WlSurface>,
    drag_icon: Option<wl_surface::WlSurface>,
    popup: Option<Popup>,
    xdg_surface: xdg_surface::XdgSurface,
    toplevel: xdg_toplevel::XdgToplevel,
    wm_base: xdg_wm_base::XdgWmBase,
    _output: Vec<wl_output::WlOutput>,
    _seat: Vec<wl_seat::WlSeat>,
    data_device: wl_data_device::WlDataDevice,
    data_device_manager: wl_data_device_manager::WlDataDeviceManager,
}

impl Window {
    pub fn connect(socket: UnixStream) -> Result<Self, Box<dyn Error>> {
        let connection = Connection::from_socket(socket)?;
        let queue = connection.new_event_queue();
        let qh = queue.handle();
        let registry = GlobalList::init(&connection, &qh)?;
        let globals = registry.clone_list();
        let compositor: wl_compositor::WlCompositor = registry.bind_singleton(1..=4, &qh, NoopIgnore)?;
        let shm = registry.bind_singleton(1..=1, &qh, NoopIgnore)?;
        let wm_base: xdg_wm_base::XdgWmBase = registry.bind_singleton(1..=1, &qh, Handler)?;
        let output = registry.bind_all(1..=2, &qh, |global| OutputHandler { name: global.name })?;
        let seat = registry.bind_all(3..=5, &qh, |_| Handler)?;
        if output.is_empty() || seat.len() != 1 {
            return Err(io::Error::new(io::ErrorKind::NotFound, "Wayland output missing or seat count unsupported").into());
        }
        let data_device_manager: wl_data_device_manager::WlDataDeviceManager = registry.bind_singleton(2..=3, &qh, NoopIgnore)?;
        let data_device = data_device_manager.get_data_device(&seat[0], &qh, Handler);
        let surface = compositor.create_surface(&qh, NoopIgnore);
        let xdg_surface = wm_base.get_xdg_surface(&surface, &qh, Handler);
        let toplevel = xdg_surface.get_toplevel(&qh, Handler);
        toplevel.set_maximized();
        surface.commit();
        Ok(Self { queue, state: State { repeat: repeat::Repeat::default(), events: VecDeque::new(), size: (0, 0), configured: false, overflowed: false, invalid_event: false, keyboard: None, pointer: None, toplevel_surface: Some(surface.clone()), popup_surface: None, popup_geometry: (0, 0, 0, 0), popup_configured: false, buffers: HashMap::new(), pending_frames: HashMap::new(), next_frame_generation: 0, offers: HashMap::new(), selection: None, next_offer: 0, sources: HashMap::new(), next_source: 0, drag_active: false, drag_entered: false, drag_offer: None, drop_offer: None }, globals, compositor, shm, surface: surface.clone(), cursor: None, drag_icon: None, popup: None, xdg_surface, toplevel, wm_base, _output: output, _seat: seat, data_device, data_device_manager })
    }

    /// Set a selection using an input serial from the focused seat.
    ///
    /// # Errors
    /// Returns an error if the source or MIME limits are exceeded, the list or a MIME
    /// type is empty, source tokens are exhausted, or the request cannot be flushed.
    pub fn set_selection(&mut self, serial: u32, mime_types: Vec<String>) -> Result<u64, Box<dyn Error>> {
        if self.state.sources.len() >= 32 || mime_types.is_empty() || mime_types.len() > 32 || mime_types.iter().any(|mime| mime.is_empty() || mime.len() > 4096) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid selection source").into());
        }
        let token = self.state.next_source.checked_add(1).ok_or_else(|| io::Error::other("selection source token exhausted"))?;
        let qh = self.queue.handle();
        let proxy = self.data_device_manager.create_data_source(&qh, Handler);
        for mime in &mime_types { proxy.offer(mime); }
        self.data_device.set_selection(Some(&proxy), serial);
        self.state.next_source = token;
        self.state.sources.insert(proxy.id().clone(), Source { proxy, mime_types, token, kind: SourceKind::Selection });
        self.queue.flush()?;
        Ok(token)
    }

    /// Start a Copy drag using the serial from the active pointer-button grab.
    pub fn start_drag(&mut self, serial: u32, mime_types: Vec<String>, icon: Option<DragIcon<'_>>) -> Result<u64, Box<dyn Error>> {
        if self.state.drag_active || self.state.sources.len() >= 32 || mime_types.is_empty() || mime_types.len() > 32 || mime_types.iter().any(|mime| mime.is_empty() || mime.len() > 4096) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid drag source").into());
        }
        let token = self.state.next_source.checked_add(1).ok_or_else(|| io::Error::other("source token exhausted"))?;
        let icon_buffer = match &icon {
            Some(icon) => Some(self.create_buffer(icon.buffer_id, icon.file, icon.size.0, icon.size.1)?),
            None => None,
        };
        let qh = self.queue.handle();
        let proxy = self.data_device_manager.create_data_source(&qh, Handler);
        for mime in &mime_types { proxy.offer(mime); }
        proxy.set_actions(wl_data_device_manager::DndAction::Copy);
        let icon_surface = icon.as_ref().map(|_| self.drag_icon.get_or_insert_with(|| self.compositor.create_surface(&qh, NoopIgnore)).clone());
        self.data_device.start_drag(Some(&proxy), &self.surface, icon_surface.as_ref(), serial);
        if let (Some(icon), Some(surface), Some(buffer)) = (icon, icon_surface, icon_buffer) {
            surface.attach(Some(&buffer), 0, 0);
            surface.damage(0, 0, icon.size.0, icon.size.1);
            surface.commit();
            self.state.buffers.insert(icon.buffer_id, buffer);
        }
        self.state.next_source = token;
        self.state.sources.insert(proxy.id().clone(), Source { proxy, mime_types, token, kind: SourceKind::Drag });
        self.state.drag_active = true;
        self.queue.flush()?;
        Ok(token)
    }

    /// Start a drag whose data remains within this Wayland connection.
    /// A release outside this connection ends the drag without a completion event.
    ///
    /// # Errors
    /// Returns an error if a sourced drag is active or the request cannot be flushed.
    pub fn start_local_drag(&mut self, serial: u32) -> Result<(), Box<dyn Error>> {
        if self.state.drag_active { return Err(io::Error::new(io::ErrorKind::InvalidInput, "drag source already active").into()); }
        self.data_device.start_drag(None, &self.surface, None, serial);
        self.queue.flush()?;
        Ok(())
    }

    pub fn accept_drag(&mut self, token: u64, serial: u32, mime_type: &str) -> Result<(), Box<dyn Error>> {
        let id = self.state.drag_offer.as_ref().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no drag offer"))?;
        let offer = self.state.offers.get(id).filter(|offer| offer.token == token).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "drag offer no longer current"))?;
        if !offer.mime_types.iter().any(|value| value == mime_type) { return Err(io::Error::new(io::ErrorKind::InvalidInput, "drag MIME type unavailable").into()); }
        offer.proxy.accept(serial, Some(mime_type));
        offer.proxy.set_actions(wl_data_device_manager::DndAction::Copy, wl_data_device_manager::DndAction::Copy);
        self.queue.flush()?;
        Ok(())
    }

    pub fn receive_drag(&mut self, token: u64, mime_type: &str, destination: &File) -> Result<(), Box<dyn Error>> {
        if !destination.metadata()?.file_type().is_fifo() { return Err(io::Error::new(io::ErrorKind::InvalidInput, "drag destination must be a pipe").into()); }
        let flags = rustix::fs::fcntl_getfl(destination)?;
        if !flags.intersects(rustix::fs::OFlags::WRONLY | rustix::fs::OFlags::RDWR) { return Err(io::Error::new(io::ErrorKind::InvalidInput, "drag destination is not writable").into()); }
        let id = self.state.drop_offer.as_ref().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no dropped offer"))?;
        let offer = self.state.offers.get(id).filter(|offer| offer.token == token).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "dropped offer missing"))?;
        if !offer.mime_types.iter().any(|value| value == mime_type) { return Err(io::Error::new(io::ErrorKind::InvalidInput, "drag MIME type unavailable").into()); }
        offer.proxy.receive(mime_type, destination.as_fd());
        self.queue.flush()?;
        Ok(())
    }

    pub fn finish_drag(&mut self, token: u64) -> Result<(), Box<dyn Error>> {
        let id = self.state.drop_offer.as_ref().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no dropped offer"))?;
        let offer = self.state.offers.get(id).filter(|offer| offer.token == token).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "dropped offer missing"))?;
        offer.proxy.finish();
        let id = id.clone();
        self.state.drop_offer = None;
        if let Some(offer) = self.state.offers.remove(&id) { offer.proxy.destroy(); }
        self.queue.flush()?;
        Ok(())
    }

    /// Clear the selection using an input serial from the focused seat.
    ///
    /// # Errors
    /// Returns an error if the request cannot be flushed.
    pub fn clear_selection(&mut self, serial: u32) -> Result<(), Box<dyn Error>> {
        self.data_device.set_selection(None, serial);
        self.queue.flush()?;
        Ok(())
    }

    /// Start a transfer into a writable pipe. Tinyland can cancel it when the selection changes.
    ///
    /// # Errors
    /// Returns an error if the pipe cannot be inspected or written, the token is stale,
    /// the offer lacks the requested MIME type, or the Wayland request cannot be flushed.
    pub fn receive_selection(&mut self, token: u64, mime_type: &str, destination: &File) -> Result<(), Box<dyn Error>> {
        if !destination.metadata()?.file_type().is_fifo() { return Err(io::Error::new(io::ErrorKind::InvalidInput, "selection destination must be a pipe").into()); }
        let flags = rustix::fs::fcntl_getfl(destination)?;
        if !flags.intersects(rustix::fs::OFlags::WRONLY | rustix::fs::OFlags::RDWR) { return Err(io::Error::new(io::ErrorKind::InvalidInput, "selection destination is not writable").into()); }
        let id = self.state.selection.as_ref().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no current selection"))?;
        let offer = self.state.offers.get(id).filter(|offer| offer.token == token).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "selection offer is no longer current"))?;
        if !offer.mime_types.iter().any(|value| value == mime_type) { return Err(io::Error::new(io::ErrorKind::InvalidInput, "selection MIME type unavailable").into()); }
        offer.proxy.receive(mime_type, destination.as_fd());
        self.queue.flush()?;
        Ok(())
    }

    /// Release a no-longer-current offer after its transfers have finished.
    ///
    /// # Errors
    /// Returns an error if the token is unknown, its offer is still current,
    /// or the destroy request cannot be flushed.
    pub fn release_selection(&mut self, token: u64) -> Result<(), Box<dyn Error>> {
        let id = self.state.offers.iter().find_map(|(id, offer)| (offer.token == token).then_some(id.clone()))
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "selection offer missing"))?;
        if self.state.selection.as_ref() == Some(&id) { return Err(io::Error::new(io::ErrorKind::InvalidInput, "selection is still current").into()); }
        if let Some(offer) = self.state.offers.remove(&id) { offer.proxy.destroy(); }
        self.queue.flush()?;
        Ok(())
    }

    pub fn globals(&self) -> &[Global] { &self.globals }

    /// Flush outgoing requests and drain a batch without waiting for input.
    /// The owner must poll again to receive new events and key repeats.
    ///
    /// # Errors
    /// Returns an error if flushing requests, reading the display,
    /// dispatching pending events or validating the event batch fails.
    pub fn poll_events(&mut self) -> Result<impl Iterator<Item = Event> + '_, Box<dyn Error>> {
        self.queue.flush()?;
        if let Some(guard) = self.queue.prepare_read() {
            match guard.read() {
                Err(wayland_client::backend::WaylandError::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {}
                result => { result?; }
            }
        }
        self.queue.dispatch_pending(&mut self.state)?;
        if let Some(key) = self.state.repeat.commit(Instant::now()) {
            self.state.emit(Event::KeyRepeated { key });
        }
        self.state.check_events()?;
        Ok(self.state.events.drain(..))
    }

    pub fn next_event(&mut self) -> Result<Event, Box<dyn Error>> {
        loop {
            self.state.check_events()?;
            if let Some(event) = self.state.events.pop_front() { return Ok(event); }
            let Some(deadline) = self.state.repeat.deadline() else {
                self.queue.blocking_dispatch(&mut self.state)?;
                continue;
            };
            if self.queue.dispatch_pending(&mut self.state)? != 0 { continue; }
            let now = Instant::now();
            if now >= deadline {
                self.queue.roundtrip(&mut self.state)?;
                if self.state.repeat.deadline() != Some(deadline) { continue; }
                if let Some(key) = self.state.repeat.commit(Instant::now()) {
                    self.state.emit(Event::KeyRepeated { key });
                }
                continue;
            }
            self.queue.flush()?;
            if let Some(guard) = self.queue.prepare_read() {
                let fd = guard.connection_fd();
                let mut descriptors = [rustix::event::PollFd::new(&fd, rustix::event::PollFlags::IN)];
                let timeout = (deadline - now).try_into()?;
                match rustix::event::poll(&mut descriptors, Some(&timeout)) {
                    Ok(0) | Err(rustix::io::Errno::INTR) => continue,
                    Ok(_) => match guard.read() {
                        Err(wayland_client::backend::WaylandError::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {}
                        result => { result?; }
                    },
                    Err(error) => return Err(error.into()),
                }
            }
        }
    }

    /// The caller must keep the backing file unchanged and untruncated until `Released`.
    pub fn set_cursor(&mut self, serial: u32, id: u64, file: &File, width: i32, height: i32, hotspot: (i32, i32)) -> Result<(), Box<dyn Error>> {
        let pointer = self.state.pointer.as_ref().ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "pointer unavailable"))?;
        let buffer = self.create_buffer(id, file, width, height)?;
        let qh = self.queue.handle();
        let cursor = self.cursor.get_or_insert_with(|| self.compositor.create_surface(&qh, NoopIgnore));
        pointer.set_cursor(serial, Some(cursor), hotspot.0, hotspot.1);
        cursor.attach(Some(&buffer), 0, 0);
        cursor.damage(0, 0, width, height);
        cursor.commit();
        self.state.buffers.insert(id, buffer);
        self.queue.flush()?;
        Ok(())
    }

    pub fn create_popup(&mut self, placement: PopupPosition) -> Result<(), Box<dyn Error>> {
        let (width, height) = placement.size;
        let anchor = placement.anchor_rect;
        if self.popup.is_some() || !self.state.configured || width <= 0 || height <= 0 || anchor.2 <= 0 || anchor.3 <= 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid popup state or geometry").into());
        }
        let qh = self.queue.handle();
        let positioner = self.wm_base.create_positioner(&qh, NoopIgnore);
        positioner.set_size(width, height);
        positioner.set_anchor_rect(anchor.0, anchor.1, anchor.2, anchor.3);
        positioner.set_anchor(placement.anchor);
        positioner.set_gravity(placement.gravity);
        positioner.set_constraint_adjustment(placement.constraints);
        let surface = self.compositor.create_surface(&qh, NoopIgnore);
        let xdg_surface = self.wm_base.get_xdg_surface(&surface, &qh, PopupHandler);
        let role = xdg_surface.get_popup(Some(&self.xdg_surface), &positioner, &qh, PopupHandler);
        positioner.destroy();
        surface.commit();
        self.state.popup_configured = false;
        self.state.popup_surface = Some(surface.clone());
        self.popup = Some(Popup { surface, xdg_surface, role });
        Ok(())
    }

    pub fn close_popup(&mut self) -> Result<(), Box<dyn Error>> {
        if let Some(popup) = self.popup.take() {
            popup.role.destroy();
            popup.xdg_surface.destroy();
            popup.surface.destroy();
            self.state.popup_configured = false;
            self.queue.roundtrip(&mut self.state)?;
            self.state.popup_surface = None;
            let cancelled: Vec<_> = self.state.pending_frames.iter().filter_map(|(&id, frame)| (frame.surface == Surface::Popup).then_some(id)).collect();
            for id in cancelled {
                self.state.pending_frames.remove(&id);
                self.state.emit(Event::FrameCancelled { surface: Surface::Popup, id });
            }
        }
        Ok(())
    }

    /// The caller must keep the backing file unchanged and untruncated until `Released`.
    pub fn submit_popup(&mut self, id: u64, file: &File, width: i32, height: i32) -> Result<(), Box<dyn Error>> {
        let generation = self.state.next_frame()?;
        let popup = self.popup.as_ref().filter(|_| self.state.popup_configured)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "popup not configured"))?;
        let buffer = self.create_buffer(id, file, width, height)?;
        let qh = self.queue.handle();
        popup.surface.attach(Some(&buffer), 0, 0);
        popup.surface.damage(0, 0, width, height);
        popup.surface.frame(&qh, FrameHandler { id, generation });
        self.state.pending_frames.insert(id, PendingFrame { surface: Surface::Popup, generation });
        popup.surface.commit();
        self.state.buffers.insert(id, buffer);
        Ok(())
    }

    pub fn hide_cursor(&mut self, serial: u32) -> Result<(), Box<dyn Error>> {
        let pointer = self.state.pointer.as_ref().ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "pointer unavailable"))?;
        pointer.set_cursor(serial, None, 0, 0);
        self.queue.flush()?;
        Ok(())
    }

    fn create_buffer(&self, id: u64, file: &File, width: i32, height: i32) -> Result<wl_buffer::WlBuffer, Box<dyn Error>> {
        let length = width.checked_mul(4).and_then(|stride| stride.checked_mul(height))
            .filter(|_| width > 0 && height > 0)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid buffer dimensions"))?;
        if self.state.buffer_busy(id) || file.metadata()?.len() < length as u64 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "buffer busy or backing file too short").into());
        }
        let qh = self.queue.handle();
        let pool = self.shm.create_pool(file.as_fd(), length, &qh, NoopIgnore);
        let buffer = pool.create_buffer(0, width, height, width * 4, wl_shm::Format::Argb8888, &qh, BufferId(id));
        pool.destroy();
        Ok(buffer)
    }

    /// The caller must keep the backing file unchanged and untruncated until `Released`.
    pub fn submit(&mut self, id: u64, file: &File, width: i32, height: i32) -> Result<(), Box<dyn Error>> {
        if !self.state.configured {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "surface unconfigured").into());
        }
        let generation = self.state.next_frame()?;
        let buffer = self.create_buffer(id, file, width, height)?;
        let qh = self.queue.handle();
        self.surface.attach(Some(&buffer), 0, 0);
        self.surface.damage(0, 0, width, height);
        self.surface.frame(&qh, FrameHandler { id, generation });
        self.state.pending_frames.insert(id, PendingFrame { surface: Surface::Toplevel, generation });
        self.surface.commit();
        self.state.buffers.insert(id, buffer);
        Ok(())
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        self.data_device.release();
        for (_, offer) in self.state.offers.drain() { offer.proxy.destroy(); }
        for (_, source) in self.state.sources.drain() { source.proxy.destroy(); }
        if let Some(pointer) = self.state.pointer.take() { pointer.release(); }
        if let Some(keyboard) = self.state.keyboard.take() { keyboard.release(); }
        for (_, buffer) in self.state.buffers.drain() { buffer.destroy(); }
        if let Some(popup) = self.popup.take() {
            popup.role.destroy();
            popup.xdg_surface.destroy();
            popup.surface.destroy();
        }
        self.toplevel.destroy();
        self.xdg_surface.destroy();
        self.surface.destroy();
        if let Some(cursor) = self.cursor.take() { cursor.destroy(); }
        if let Some(icon) = self.drag_icon.take() { icon.destroy(); }
        self.wm_base.destroy();
        let _ = self.queue.flush();
    }
}

impl Dispatch<wl_output::WlOutput, State> for OutputHandler {
    fn event(&self, state: &mut State, _: &wl_output::WlOutput, event: wl_output::Event, _: &Connection, _: &QueueHandle<State>) {
        match event {
            wl_output::Event::Geometry { x, y, physical_width, physical_height, subpixel, make, model, transform } => {
                if physical_width < 0 || physical_height < 0 || make.len() > 4096 || model.len() > 4096 { state.invalid_event = true; }
                else { state.emit(Event::OutputGeometry { name: self.name, x, y, physical_width, physical_height, subpixel: subpixel.0, make, model, transform: transform.0 }); }
            }
            wl_output::Event::Mode { flags, width, height, refresh } => {
                if width <= 0 || height <= 0 || refresh < 0 { state.invalid_event = true; }
                else { state.emit(Event::OutputMode { name: self.name, width, height, refresh_millihz: refresh, current: flags.contains(wl_output::Mode::Current), preferred: flags.contains(wl_output::Mode::Preferred) }); }
            }
            wl_output::Event::Scale { factor } => {
                if factor <= 0 { state.invalid_event = true; }
                else { state.emit(Event::OutputScale { name: self.name, scale: factor }); }
            }
            wl_output::Event::Done => state.emit(Event::OutputDone { name: self.name }),
            _ => {}
        }
    }
}
impl Dispatch<wl_data_device::WlDataDevice, State> for Handler {
    fn event(&self, state: &mut State, _: &wl_data_device::WlDataDevice, event: wl_data_device::Event, _: &Connection, _: &QueueHandle<State>) {
        match event {
            wl_data_device::Event::DataOffer { id } => {
                if state.offers.len() >= 32 { id.destroy(); state.invalid_event = true; }
                else if let Some(token) = state.next_offer.checked_add(1) {
                    state.next_offer = token;
                    state.offers.insert(id.id().clone(), Offer { proxy: id, mime_types: Vec::new(), token });
                } else { id.destroy(); state.invalid_event = true; }
            }
            wl_data_device::Event::Selection { id } => {
                state.selection = id.map(|offer| offer.id().clone());
                let (offer, mime_types) = match state.selection.as_ref() {
                    Some(id) => match state.offers.get(id) {
                        Some(offer) => (Some(offer.token), offer.mime_types.clone()),
                        None => { state.invalid_event = true; return; }
                    },
                    None => (None, Vec::new()),
                };
                state.emit(Event::Selection { offer, mime_types });
            }
            wl_data_device::Event::Enter { serial, surface, x, y, id } => {
                if state.drag_entered { state.invalid_event = true; return; }
                let Some(surface) = state.surface(&surface) else { return };
                state.drag_offer = id.map(|offer| offer.id().clone());
                let (token, mime_types) = match state.drag_offer.as_ref() {
                    Some(id) => match state.offers.get(id) {
                        Some(offer) => (Some(offer.token), offer.mime_types.clone()),
                        None => { state.invalid_event = true; return; }
                    },
                    None => (None, Vec::new()),
                };
                state.drag_entered = true;
                state.emit(Event::DragEnter { serial, surface, x, y, offer: token, mime_types });
            }
            wl_data_device::Event::Motion { time, x, y } => {
                if !state.drag_entered { state.invalid_event = true; }
                else { state.emit(Event::DragMotion { time, x, y }); }
            },
            wl_data_device::Event::Drop => {
                if state.drop_offer.is_some() { state.invalid_event = true; return; }
                state.drop_offer = state.drag_offer.clone();
                if !state.drag_entered { state.invalid_event = true; }
                else { state.emit(Event::DragDrop); }
            }
            wl_data_device::Event::Leave => {
                state.drag_entered = false;
                if let Some(id) = state.drag_offer.take() {
                    if state.drop_offer.as_ref() != Some(&id) {
                        if let Some(offer) = state.offers.remove(&id) { offer.proxy.destroy(); }
                    }
                }
                state.emit(Event::DragLeave);
            },
            _ => {}
        }
    }
    wayland_client::event_created_child!(State, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, Handler),
    ]);
}
impl Dispatch<wl_data_source::WlDataSource, State> for Handler {
    fn event(&self, state: &mut State, proxy: &wl_data_source::WlDataSource, event: wl_data_source::Event, _: &Connection, _: &QueueHandle<State>) {
        match event {
            wl_data_source::Event::Send { mime_type, fd } => {
                let destination = File::from(fd);
                let valid_fd = destination.metadata().is_ok_and(|metadata| metadata.file_type().is_fifo())
                    && rustix::fs::fcntl_getfl(&destination).is_ok_and(|flags| flags.intersects(rustix::fs::OFlags::WRONLY | rustix::fs::OFlags::RDWR));
                match state.sources.get(proxy.id()) {
                    Some(source) if valid_fd && source.mime_types.contains(&mime_type) => match source.kind {
                        SourceKind::Selection => state.emit(Event::SelectionSend { source: source.token, mime_type, destination }),
                        SourceKind::Drag => state.emit(Event::DragSend { source: source.token, mime_type, destination }),
                    },
                    _ => state.invalid_event = true,
                }
            }
            wl_data_source::Event::Cancelled => {
                if let Some(source) = state.sources.remove(proxy.id()) {
                    source.proxy.destroy();
                    match source.kind {
                        SourceKind::Selection => state.emit(Event::SelectionCancelled { source: source.token }),
                        SourceKind::Drag => { state.drag_active = false; state.emit(Event::DragCancelled { source: source.token }); },
                    }
                } else { state.invalid_event = true; }
            }
            wl_data_source::Event::DndDropPerformed => {
                match state.sources.get(proxy.id()) {
                    Some(source) if matches!(source.kind, SourceKind::Drag) => state.emit(Event::DragDropPerformed { source: source.token }),
                    _ => state.invalid_event = true,
                }
            }
            wl_data_source::Event::DndFinished => {
                if let Some(source) = state.sources.remove(proxy.id()) {
                    source.proxy.destroy();
                    state.drag_active = false;
                    state.emit(Event::DragFinished { source: source.token });
                } else { state.invalid_event = true; }
            }
            _ => {}
        }
    }
}
impl Dispatch<wl_data_offer::WlDataOffer, State> for Handler {
    fn event(&self, state: &mut State, offer: &wl_data_offer::WlDataOffer, event: wl_data_offer::Event, _: &Connection, _: &QueueHandle<State>) {
        if let wl_data_offer::Event::Offer { mime_type } = event {
            match state.offers.get_mut(&offer.id()) {
                Some(offer) if offer.mime_types.len() < 32 && mime_type.len() <= 4096 => offer.mime_types.push(mime_type),
                _ => state.invalid_event = true,
            }
        }
    }
}
impl Dispatch<xdg_popup::XdgPopup, State> for PopupHandler {
    fn event(&self, state: &mut State, _: &xdg_popup::XdgPopup, event: xdg_popup::Event, _: &Connection, _: &QueueHandle<State>) {
        match event {
            xdg_popup::Event::Configure { x, y, width, height } => state.popup_geometry = (x, y, width, height),
            xdg_popup::Event::PopupDone => { state.popup_configured = false; state.emit(Event::PopupDone); },
            _ => {}
        }
    }
}
impl Dispatch<xdg_surface::XdgSurface, State> for PopupHandler {
    fn event(&self, state: &mut State, proxy: &xdg_surface::XdgSurface, event: xdg_surface::Event, _: &Connection, _: &QueueHandle<State>) {
        if let xdg_surface::Event::Configure { serial } = event {
            proxy.ack_configure(serial);
            state.popup_configured = true;
            let (x, y, width, height) = state.popup_geometry;
            state.emit(Event::PopupConfigure { x, y, width, height });
        }
    }
}
impl Dispatch<wl_seat::WlSeat, State> for Handler {
    fn event(&self, state: &mut State, seat: &wl_seat::WlSeat, event: wl_seat::Event, _: &Connection, qh: &QueueHandle<State>) {
        if let wl_seat::Event::Capabilities { capabilities } = event {
            if capabilities.contains(wl_seat::Capability::Keyboard) && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, Handler));
            } else if !capabilities.contains(wl_seat::Capability::Keyboard) {
                state.repeat.stop();
                if let Some(keyboard) = state.keyboard.take() { keyboard.release(); }
            }
            if capabilities.contains(wl_seat::Capability::Pointer) && state.pointer.is_none() {
                state.pointer = Some(seat.get_pointer(qh, Handler));
            } else if !capabilities.contains(wl_seat::Capability::Pointer) {
                if let Some(pointer) = state.pointer.take() { pointer.release(); }
            }
        }
    }
}
impl Dispatch<wl_keyboard::WlKeyboard, State> for Handler {
    fn event(&self, state: &mut State, _: &wl_keyboard::WlKeyboard, event: wl_keyboard::Event, _: &Connection, _: &QueueHandle<State>) {
        match event {
            wl_keyboard::Event::Keymap { format, fd, size } => {
                if format == wl_keyboard::KeymapFormat::XkbV1 && size > 0 && size <= 16 * 1024 * 1024 {
                    state.emit(Event::Keymap { file: File::from(fd), size });
                } else {
                    state.invalid_event = true;
                }
            },
            wl_keyboard::Event::Key { serial, key, state: key_state, .. } => match key_state {
                wl_keyboard::KeyState::Pressed => { state.repeat.update(key, true, Instant::now()); state.emit(Event::Key { serial, key, pressed: true }); }
                wl_keyboard::KeyState::Released => { state.repeat.update(key, false, Instant::now()); state.emit(Event::Key { serial, key, pressed: false }); }
                _ => state.invalid_event = true,
            },
            wl_keyboard::Event::Modifiers { serial, mods_depressed, mods_latched, mods_locked, group } => state.emit(Event::KeyboardModifiers { serial, depressed: mods_depressed, latched: mods_latched, locked: mods_locked, group }),
            wl_keyboard::Event::RepeatInfo { rate, delay } if rate >= 0 && delay >= 0 => { state.repeat.configure(rate, delay); state.emit(Event::KeyboardRepeat { rate, delay }); }
            wl_keyboard::Event::Enter { serial, surface, .. } => { if let Some(surface) = state.surface(&surface) { state.emit(Event::KeyboardEnter { surface, serial }); } },
            wl_keyboard::Event::Leave { serial, surface } => { state.repeat.stop(); if let Some(surface) = state.surface(&surface) { state.emit(Event::KeyboardLeave { surface, serial }); } },
            _ => {}
        }
    }
}
impl Dispatch<wl_pointer::WlPointer, State> for Handler {
    fn event(&self, state: &mut State, _: &wl_pointer::WlPointer, event: wl_pointer::Event, _: &Connection, _: &QueueHandle<State>) {
        match event {
            wl_pointer::Event::Button { serial, button, state: button_state, .. } => match button_state {
                wl_pointer::ButtonState::Pressed => state.emit(Event::PointerButton { serial, button, pressed: true }),
                wl_pointer::ButtonState::Released => state.emit(Event::PointerButton { serial, button, pressed: false }),
                _ => state.invalid_event = true,
            },
            wl_pointer::Event::Axis { time, axis, value } => match axis {
                wl_pointer::Axis::HorizontalScroll => state.emit(Event::PointerAxis { time, axis: Axis::Horizontal, value }),
                wl_pointer::Axis::VerticalScroll => state.emit(Event::PointerAxis { time, axis: Axis::Vertical, value }),
                _ => state.invalid_event = true,
            },
            wl_pointer::Event::AxisSource { axis_source } => match axis_source {
                wl_pointer::AxisSource::Wheel => state.emit(Event::PointerAxisSource { source: AxisSource::Wheel }),
                wl_pointer::AxisSource::Finger => state.emit(Event::PointerAxisSource { source: AxisSource::Finger }),
                wl_pointer::AxisSource::Continuous => state.emit(Event::PointerAxisSource { source: AxisSource::Continuous }),
                wl_pointer::AxisSource::WheelTilt => state.emit(Event::PointerAxisSource { source: AxisSource::WheelTilt }),
                _ => state.invalid_event = true,
            },
            wl_pointer::Event::AxisDiscrete { axis, discrete } => match axis {
                wl_pointer::Axis::HorizontalScroll => state.emit(Event::PointerAxisDiscrete { axis: Axis::Horizontal, steps: discrete }),
                wl_pointer::Axis::VerticalScroll => state.emit(Event::PointerAxisDiscrete { axis: Axis::Vertical, steps: discrete }),
                _ => state.invalid_event = true,
            },
            wl_pointer::Event::AxisStop { time, axis } => match axis {
                wl_pointer::Axis::HorizontalScroll => state.emit(Event::PointerAxisStop { time, axis: Axis::Horizontal }),
                wl_pointer::Axis::VerticalScroll => state.emit(Event::PointerAxisStop { time, axis: Axis::Vertical }),
                _ => state.invalid_event = true,
            },
            wl_pointer::Event::Frame => state.emit(Event::PointerFrame),
            wl_pointer::Event::Motion { time, surface_x, surface_y } => state.emit(Event::PointerMotion { time, x: surface_x, y: surface_y }),
            wl_pointer::Event::Enter { serial, surface, surface_x, surface_y } => { if let Some(surface) = state.surface(&surface) { state.emit(Event::PointerEnter { surface, serial, x: surface_x, y: surface_y }); } },
            wl_pointer::Event::Leave { serial, surface } => { if let Some(surface) = state.surface(&surface) { state.emit(Event::PointerLeave { surface, serial }); } },
            _ => {}
        }
    }
}
impl Dispatch<xdg_wm_base::XdgWmBase, State> for Handler {
    fn event(&self, _: &mut State, proxy: &xdg_wm_base::XdgWmBase, event: xdg_wm_base::Event, _: &Connection, _: &QueueHandle<State>) {
        if let xdg_wm_base::Event::Ping { serial } = event { proxy.pong(serial); }
    }
}
impl Dispatch<xdg_toplevel::XdgToplevel, State> for Handler {
    fn event(&self, state: &mut State, _: &xdg_toplevel::XdgToplevel, event: xdg_toplevel::Event, _: &Connection, _: &QueueHandle<State>) {
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } => state.size = (width, height),
            xdg_toplevel::Event::Close => state.emit(Event::Close),
            _ => {}
        }
    }
}
impl Dispatch<xdg_surface::XdgSurface, State> for Handler {
    fn event(&self, state: &mut State, proxy: &xdg_surface::XdgSurface, event: xdg_surface::Event, _: &Connection, _: &QueueHandle<State>) {
        if let xdg_surface::Event::Configure { serial } = event {
            proxy.ack_configure(serial);
            state.configured = true;
            state.emit(Event::Configure { width: state.size.0, height: state.size.1 });
        }
    }
}
impl Dispatch<wl_callback::WlCallback, State> for FrameHandler {
    fn event(&self, state: &mut State, _: &wl_callback::WlCallback, event: wl_callback::Event, _: &Connection, _: &QueueHandle<State>) {
        if let wl_callback::Event::Done { callback_data } = event {
            if let Some(surface) = state.finish_frame(self.id, self.generation) {
                state.emit(Event::Frame { surface, id: self.id, time: callback_data });
            }
        }
    }
}
impl Dispatch<wl_buffer::WlBuffer, State> for BufferId {
    fn event(&self, state: &mut State, _: &wl_buffer::WlBuffer, event: wl_buffer::Event, _: &Connection, _: &QueueHandle<State>) {
        if let wl_buffer::Event::Release = event {
            if let Some(buffer) = state.buffers.remove(&self.0) { buffer.destroy(); }
            state.emit(Event::Released { id: self.0 });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_flood_fails_at_a_bounded_queue() {
        let mut state = State { repeat: repeat::Repeat::default(), events: VecDeque::new(), size: (0, 0), configured: false, overflowed: false, invalid_event: false, keyboard: None, pointer: None, toplevel_surface: None, popup_surface: None, popup_geometry: (0, 0, 0, 0), popup_configured: false, buffers: HashMap::new(), pending_frames: HashMap::new(), next_frame_generation: 0, offers: HashMap::new(), selection: None, next_offer: 0, sources: HashMap::new(), next_source: 0, drag_active: false, drag_entered: false, drag_offer: None, drop_offer: None };
        for _ in 0..257 { state.emit(Event::Close); }
        assert!(state.overflowed);
        assert_eq!(state.events.len(), 256);
    }

    #[test]
    fn cancelled_popup_callback_cannot_retire_reused_identifier() {
        let mut state = State { repeat: repeat::Repeat::default(), events: VecDeque::new(), size: (0, 0), configured: false, overflowed: false, invalid_event: false, keyboard: None, pointer: None, toplevel_surface: None, popup_surface: None, popup_geometry: (0, 0, 0, 0), popup_configured: false, buffers: HashMap::new(), pending_frames: HashMap::new(), next_frame_generation: 0, offers: HashMap::new(), selection: None, next_offer: 0, sources: HashMap::new(), next_source: 0, drag_active: false, drag_entered: false, drag_offer: None, drop_offer: None };
        state.pending_frames.insert(7, PendingFrame { surface: Surface::Popup, generation: 1 });
        state.pending_frames.remove(&7);
        state.pending_frames.insert(7, PendingFrame { surface: Surface::Toplevel, generation: 2 });
        assert_eq!(state.finish_frame(7, 1), None);
        assert!(state.buffer_busy(7));
        assert_eq!(state.finish_frame(7, 2), Some(Surface::Toplevel));
        assert!(!state.buffer_busy(7));
    }

    #[test]
    fn released_buffer_remains_busy_until_frame_completion() {
        let mut state = State { repeat: repeat::Repeat::default(), events: VecDeque::new(), size: (0, 0), configured: false, overflowed: false, invalid_event: false, keyboard: None, pointer: None, toplevel_surface: None, popup_surface: None, popup_geometry: (0, 0, 0, 0), popup_configured: false, buffers: HashMap::new(), pending_frames: HashMap::new(), next_frame_generation: 0, offers: HashMap::new(), selection: None, next_offer: 0, sources: HashMap::new(), next_source: 0, drag_active: false, drag_entered: false, drag_offer: None, drop_offer: None };
        state.pending_frames.insert(7, PendingFrame { surface: Surface::Toplevel, generation: 1 });
        assert!(state.buffer_busy(7));
        state.pending_frames.remove(&7);
        assert!(!state.buffer_busy(7));
    }
}
