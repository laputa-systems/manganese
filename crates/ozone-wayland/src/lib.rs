use std::collections::{HashMap, VecDeque};
use std::error::Error;
use std::fs::File;
use std::io;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;

use wayland_client::{Connection, Dispatch, EventQueue, NoopIgnore, QueueHandle};
use wayland_client::globals::{Global, GlobalList, GlobalListHandler};
use wayland_client::protocol::{wl_buffer, wl_callback, wl_compositor, wl_data_device_manager, wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis { Horizontal, Vertical }

#[derive(Debug)]
pub enum Event {
    Configure { width: i32, height: i32 },
    Frame { time: u32 },
    Released { id: u64 },
    Close,
    Key { key: u32, pressed: bool },
    /// XKB keymap file and byte length; the file offset is unspecified.
    Keymap { file: File, size: u32 },
    PointerButton { button: u32, pressed: bool },
    PointerMotion { time: u32, x: f64, y: f64 },
    PointerAxis { time: u32, axis: Axis, value: f64 },
    PointerFrame,
    PointerEnter { serial: u32, x: f64, y: f64 },
    PointerLeave { serial: u32 },
    KeyboardEnter { serial: u32 },
    KeyboardLeave { serial: u32 },
    KeyboardModifiers { serial: u32, depressed: u32, latched: u32, locked: u32, group: u32 },
    KeyboardRepeat { rate: i32, delay: i32 },
}

struct Handler;
struct BufferId(u64);

struct State {
    events: VecDeque<Event>,
    size: (i32, i32),
    configured: bool,
    overflowed: bool,
    invalid_event: bool,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,
    buffers: HashMap<u64, wl_buffer::WlBuffer>,
}

impl State {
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
    xdg_surface: xdg_surface::XdgSurface,
    toplevel: xdg_toplevel::XdgToplevel,
    wm_base: xdg_wm_base::XdgWmBase,
    _output: Vec<wl_output::WlOutput>,
    _seat: Vec<wl_seat::WlSeat>,
    _data_device_manager: wl_data_device_manager::WlDataDeviceManager,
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
        let output = registry.bind_all(1..=2, &qh, |_| NoopIgnore)?;
        let seat = registry.bind_all(3..=5, &qh, |_| Handler)?;
        if output.is_empty() || seat.len() != 1 {
            return Err(io::Error::new(io::ErrorKind::NotFound, "Wayland output missing or seat count unsupported").into());
        }
        let data_device_manager = registry.bind_singleton(1..=3, &qh, NoopIgnore)?;
        let surface = compositor.create_surface(&qh, NoopIgnore);
        let xdg_surface = wm_base.get_xdg_surface(&surface, &qh, Handler);
        let toplevel = xdg_surface.get_toplevel(&qh, Handler);
        toplevel.set_maximized();
        surface.commit();
        Ok(Self { queue, state: State { events: VecDeque::new(), size: (0, 0), configured: false, overflowed: false, invalid_event: false, keyboard: None, pointer: None, buffers: HashMap::new() }, globals, compositor, shm, surface, cursor: None, xdg_surface, toplevel, wm_base, _output: output, _seat: seat, _data_device_manager: data_device_manager })
    }

    pub fn globals(&self) -> &[Global] { &self.globals }

    pub fn next_event(&mut self) -> Result<Event, Box<dyn Error>> {
        loop {
            if self.state.invalid_event { return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid Wayland input state").into()); }
            if self.state.overflowed { return Err(io::Error::other("Wayland event queue overflow").into()); }
            if let Some(event) = self.state.events.pop_front() { return Ok(event); }
            self.queue.blocking_dispatch(&mut self.state)?;
        }
    }

    /// The caller must keep the backing file unchanged and untruncated until `Released`.
    pub fn set_cursor(&mut self, serial: u32, id: u64, file: &File, width: i32, height: i32, hotspot: (i32, i32)) -> Result<(), Box<dyn Error>> {
        let length = width.checked_mul(4).and_then(|stride| stride.checked_mul(height))
            .filter(|_| width > 0 && height > 0)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid cursor dimensions"))?;
        let pointer = self.state.pointer.as_ref().ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "pointer unavailable"))?;
        if self.state.buffers.contains_key(&id) || file.metadata()?.len() < length as u64 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "buffer busy or backing file too short").into());
        }
        let qh = self.queue.handle();
        let cursor = self.cursor.get_or_insert_with(|| self.compositor.create_surface(&qh, NoopIgnore));
        let pool = self.shm.create_pool(file.as_fd(), length, &qh, NoopIgnore);
        let buffer = pool.create_buffer(0, width, height, width * 4, wl_shm::Format::Argb8888, &qh, BufferId(id));
        pool.destroy();
        pointer.set_cursor(serial, Some(cursor), hotspot.0, hotspot.1);
        cursor.attach(Some(&buffer), 0, 0);
        cursor.damage(0, 0, width, height);
        cursor.commit();
        self.state.buffers.insert(id, buffer);
        self.queue.flush()?;
        Ok(())
    }

    pub fn hide_cursor(&mut self, serial: u32) -> Result<(), Box<dyn Error>> {
        let pointer = self.state.pointer.as_ref().ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "pointer unavailable"))?;
        pointer.set_cursor(serial, None, 0, 0);
        self.queue.flush()?;
        Ok(())
    }

    /// The caller must keep the backing file unchanged and untruncated until `Released`.
    pub fn submit(&mut self, id: u64, file: &File, width: i32, height: i32) -> Result<(), Box<dyn Error>> {
        let length = width.checked_mul(4).and_then(|stride| stride.checked_mul(height))
            .filter(|_| width > 0 && height > 0)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid buffer dimensions"))?;
        if !self.state.configured || self.state.buffers.contains_key(&id) || file.metadata()?.len() < length as u64 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "surface unconfigured, buffer busy, or backing file too short").into());
        }
        let qh = self.queue.handle();
        let pool = self.shm.create_pool(file.as_fd(), length, &qh, NoopIgnore);
        let buffer = pool.create_buffer(0, width, height, width * 4, wl_shm::Format::Argb8888, &qh, BufferId(id));
        pool.destroy();
        self.surface.attach(Some(&buffer), 0, 0);
        self.surface.damage(0, 0, width, height);
        self.surface.frame(&qh, Handler);
        self.surface.commit();
        self.state.buffers.insert(id, buffer);
        Ok(())
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        if let Some(pointer) = self.state.pointer.take() { pointer.release(); }
        if let Some(keyboard) = self.state.keyboard.take() { keyboard.release(); }
        for (_, buffer) in self.state.buffers.drain() { buffer.destroy(); }
        self.toplevel.destroy();
        self.xdg_surface.destroy();
        self.surface.destroy();
        if let Some(cursor) = self.cursor.take() { cursor.destroy(); }
        self.wm_base.destroy();
        let _ = self.queue.flush();
    }
}

impl Dispatch<wl_seat::WlSeat, State> for Handler {
    fn event(&self, state: &mut State, seat: &wl_seat::WlSeat, event: wl_seat::Event, _: &Connection, qh: &QueueHandle<State>) {
        if let wl_seat::Event::Capabilities { capabilities } = event {
            if capabilities.contains(wl_seat::Capability::Keyboard) && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, Handler));
            } else if !capabilities.contains(wl_seat::Capability::Keyboard) {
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
            wl_keyboard::Event::Key { key, state: key_state, .. } => match key_state {
                wl_keyboard::KeyState::Pressed => state.emit(Event::Key { key, pressed: true }),
                wl_keyboard::KeyState::Released => state.emit(Event::Key { key, pressed: false }),
                _ => state.invalid_event = true,
            },
            wl_keyboard::Event::Modifiers { serial, mods_depressed, mods_latched, mods_locked, group } => state.emit(Event::KeyboardModifiers { serial, depressed: mods_depressed, latched: mods_latched, locked: mods_locked, group }),
            wl_keyboard::Event::RepeatInfo { rate, delay } => state.emit(Event::KeyboardRepeat { rate, delay }),
            wl_keyboard::Event::Enter { serial, .. } => state.emit(Event::KeyboardEnter { serial }),
            wl_keyboard::Event::Leave { serial, .. } => state.emit(Event::KeyboardLeave { serial }),
            _ => {}
        }
    }
}
impl Dispatch<wl_pointer::WlPointer, State> for Handler {
    fn event(&self, state: &mut State, _: &wl_pointer::WlPointer, event: wl_pointer::Event, _: &Connection, _: &QueueHandle<State>) {
        match event {
            wl_pointer::Event::Button { button, state: button_state, .. } => match button_state {
                wl_pointer::ButtonState::Pressed => state.emit(Event::PointerButton { button, pressed: true }),
                wl_pointer::ButtonState::Released => state.emit(Event::PointerButton { button, pressed: false }),
                _ => state.invalid_event = true,
            },
            wl_pointer::Event::Axis { time, axis, value } => match axis {
                wl_pointer::Axis::HorizontalScroll => state.emit(Event::PointerAxis { time, axis: Axis::Horizontal, value }),
                wl_pointer::Axis::VerticalScroll => state.emit(Event::PointerAxis { time, axis: Axis::Vertical, value }),
                _ => state.invalid_event = true,
            },
            wl_pointer::Event::Frame => state.emit(Event::PointerFrame),
            wl_pointer::Event::Motion { time, surface_x, surface_y } => state.emit(Event::PointerMotion { time, x: surface_x, y: surface_y }),
            wl_pointer::Event::Enter { serial, surface_x, surface_y, .. } => state.emit(Event::PointerEnter { serial, x: surface_x, y: surface_y }),
            wl_pointer::Event::Leave { serial, .. } => state.emit(Event::PointerLeave { serial }),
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
impl Dispatch<wl_callback::WlCallback, State> for Handler {
    fn event(&self, state: &mut State, _: &wl_callback::WlCallback, event: wl_callback::Event, _: &Connection, _: &QueueHandle<State>) {
        if let wl_callback::Event::Done { callback_data } = event { state.emit(Event::Frame { time: callback_data }); }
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
        let mut state = State { events: VecDeque::new(), size: (0, 0), configured: false, overflowed: false, invalid_event: false, keyboard: None, pointer: None, buffers: HashMap::new() };
        for _ in 0..257 { state.emit(Event::Close); }
        assert!(state.overflowed);
        assert_eq!(state.events.len(), 256);
    }
}
