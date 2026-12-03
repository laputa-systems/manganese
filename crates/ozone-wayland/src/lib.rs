use std::collections::{HashMap, VecDeque};
use std::error::Error;
use std::fs::File;
use std::io;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;

use wayland_client::{Connection, Dispatch, EventQueue, NoopIgnore, QueueHandle};
use wayland_client::globals::{Global, GlobalList, GlobalListHandler};
use wayland_client::protocol::{wl_buffer, wl_callback, wl_compositor, wl_data_device_manager, wl_output, wl_seat, wl_shm, wl_surface};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    Configure { width: i32, height: i32 },
    Frame { time: u32 },
    Released { id: u64 },
    Close,
}

struct Handler;
struct BufferId(u64);

struct State {
    events: VecDeque<Event>,
    size: (i32, i32),
    configured: bool,
    overflowed: bool,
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
    shm: wl_shm::WlShm,
    surface: wl_surface::WlSurface,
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
        let seat = registry.bind_all(1..=5, &qh, |_| NoopIgnore)?;
        if output.is_empty() || seat.is_empty() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "Wayland output or seat missing").into());
        }
        let data_device_manager = registry.bind_singleton(1..=3, &qh, NoopIgnore)?;
        let surface = compositor.create_surface(&qh, NoopIgnore);
        let xdg_surface = wm_base.get_xdg_surface(&surface, &qh, Handler);
        let toplevel = xdg_surface.get_toplevel(&qh, Handler);
        toplevel.set_maximized();
        surface.commit();
        Ok(Self { queue, state: State { events: VecDeque::new(), size: (0, 0), configured: false, overflowed: false, buffers: HashMap::new() }, globals, shm, surface, xdg_surface, toplevel, wm_base, _output: output, _seat: seat, _data_device_manager: data_device_manager })
    }

    pub fn globals(&self) -> &[Global] { &self.globals }

    pub fn next_event(&mut self) -> Result<Event, Box<dyn Error>> {
        loop {
            if self.state.overflowed { return Err(io::Error::other("Wayland event queue overflow").into()); }
            if let Some(event) = self.state.events.pop_front() { return Ok(event); }
            self.queue.blocking_dispatch(&mut self.state)?;
        }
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
        for (_, buffer) in self.state.buffers.drain() { buffer.destroy(); }
        self.toplevel.destroy();
        self.xdg_surface.destroy();
        self.surface.destroy();
        self.wm_base.destroy();
        let _ = self.queue.flush();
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
        let mut state = State { events: VecDeque::new(), size: (0, 0), configured: false, overflowed: false, buffers: HashMap::new() };
        for _ in 0..257 { state.emit(Event::Close); }
        assert!(state.overflowed);
        assert_eq!(state.events.len(), 256);
    }
}
