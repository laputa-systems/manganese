use std::fs::File;
use std::io;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

use input_xkb::{Key, Keyboard, Transition};
use ozone_wayland::{Axis, Event, Surface, Window};
use web_protocol::{KeyboardInput, MouseAction, MouseInput, WheelInput};

use super::{DEFAULT_HEIGHT, DEFAULT_WIDTH, EventPublisher, Tab};
use crate::browser::Capture;

#[derive(PartialEq)]
enum Focus {
    Hidden,
    Submitted(u64),
    Visible,
}

pub(super) struct Desktop {
    window: Window,
    keyboard: Keyboard,
    pointer: Option<(f64, f64)>,
    target: Option<String>,
    focus: Focus,
    size: Option<(u32, u32)>,
    dirty: bool,
    sequence: u64,
    waiting: Option<u64>,
    buffers: Vec<(u64, File)>,
}

fn wayland(error: Box<dyn std::error::Error>) -> io::Error {
    io::Error::other(format!("Wayland: {error}"))
}

fn key_input(key: Key) -> Option<KeyboardInput> {
    let ch = match key.keysyms.as_slice() {
        [0xff0d] if key.modifiers == 0 => '\r',
        [code @ (0x61..=0x7a | 0x30..=0x39 | 0x20)] if key.modifiers == 0 => char::from_u32(*code)?,
        // XKB has consumed the modifiers for text outside the protocol's unmodified key set.
        _ if key.remaining_modifiers == 0 && !key.text.is_empty()
            && !key.text.chars().any(char::is_control)
            && key.transition != Transition::Released => return Some(KeyboardInput::Text(key.text)),
        _ => return None,
    };
    Some(match key.transition {
        Transition::Pressed | Transition::Repeated => KeyboardInput::Down(ch),
        Transition::Released => KeyboardInput::Up(ch),
    })
}

fn dimensions(width: i32, height: i32) -> io::Result<(u32, u32)> {
    let w = if width == 0 { DEFAULT_WIDTH } else { width as u32 };
    let h = if height == 0 { DEFAULT_HEIGHT } else { height as u32 };
    if u64::from(w) * u64::from(h) > web_protocol::MAX_PIXELS as u64 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Wayland surface exceeds the page limit"));
    }
    Ok((w, h))
}

fn page_reply<T>(result: io::Result<T>, tab: &Tab, requests: &super::NavigationReceiver) -> io::Result<Option<T>> {
    match result {
        Err(error) if error.kind() == io::ErrorKind::ConnectionAborted
            && (requests.is_shutdown() || tab.document.is_closed()) => Ok(None),
        other => other.map(Some),
    }
}

impl Desktop {
    pub(super) fn connect() -> io::Result<Self> {
        let display = std::env::var_os("WAYLAND_DISPLAY").filter(|s| !s.is_empty())
            .ok_or_else(|| io::Error::other("--wayland requires WAYLAND_DISPLAY"))?;
        let mut path = PathBuf::from(display);
        if !path.is_absolute() {
            let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)
                .filter(|dir| dir.is_absolute()).ok_or_else(|| io::Error::other("missing Wayland runtime directory"))?;
            path = dir.join(path);
        }
        let window = Window::connect(UnixStream::connect(path)?).map_err(wayland)?;
        Ok(Self {
            window, keyboard: Keyboard::default(), pointer: None, target: None, focus: Focus::Hidden,
            size: None, dirty: false, sequence: 0, waiting: None, buffers: Vec::new(),
        })
    }

    pub(super) fn navigated(&mut self, frame: &str) {
        if self.target.as_deref() == Some(frame) {
            self.focus = Focus::Hidden;
            self.dirty = true;
        }
    }

    pub(super) fn changed(&mut self, frame: &str) {
        if self.target.as_deref() == Some(frame) { self.dirty = true; }
    }

    pub(super) fn pump(&mut self, tabs: &mut [Tab], publisher: &EventPublisher,
                       requests: &super::NavigationReceiver) -> io::Result<bool> {
        if publisher.sync_foreground(&mut self.target) {
            self.focus = Focus::Hidden;
            self.dirty = true;
        }
        let mut current = tabs.iter_mut().find(|tab| {
            Some(tab.frame.as_str()) == self.target.as_deref() && !tab.document.is_closed()
        });
        let mut input = false;
        for event in self.window.poll_events().map_err(wayland)? {
            let key = self.keyboard.handle_event(&event)?.and_then(key_input);
            let visible = current.as_deref_mut().filter(|_| self.focus == Focus::Visible);
            let action = match event {
                Event::Close => return Ok(false),
                Event::Configure { width, height } => {
                    self.size = Some(dimensions(width, height)?);
                    self.dirty = true;
                    continue;
                }
                Event::Frame { surface: Surface::Toplevel, id, .. } => {
                    if self.waiting == Some(id) { self.waiting = None; }
                    if self.focus == Focus::Submitted(id) { self.focus = Focus::Visible; }
                    continue;
                }
                Event::FrameCancelled { surface: Surface::Toplevel, id } => {
                    if self.waiting == Some(id) { self.waiting = None; }
                    if self.focus == Focus::Submitted(id) {
                        self.focus = Focus::Hidden;
                        self.dirty = true;
                    }
                    continue;
                }
                Event::Released { id } => {
                    self.buffers.retain(|(buffer, _)| *buffer != id);
                    continue;
                }
                Event::PointerEnter { surface: Surface::Toplevel, x, y, .. }
                | Event::PointerMotion { x, y, .. } => {
                    self.pointer = Some((x, y));
                    MouseAction::Move
                }
                Event::PointerLeave { .. } => { self.pointer = None; continue; }
                Event::PointerButton { button: 0x110, pressed, .. } => {
                    if pressed { MouseAction::Press { click_count: 1 } }
                    else { MouseAction::Release { click_count: 1 } }
                }
                Event::PointerAxis { axis, value, .. } => {
                    if let (Some((x, y)), Some(tab)) = (self.pointer, visible) {
                        let (dx, dy) = match axis {
                            Axis::Horizontal => (value, 0.0),
                            Axis::Vertical => (0.0, value),
                        };
                        let wheel = WheelInput::new(x, y, dx, dy).map_err(io::Error::other)?;
                        input |= page_reply(tab.page.wheel(tab.width, tab.height, wheel), tab, requests)?.is_some();
                    }
                    continue;
                }
                _ => {
                    if let (Some(key), Some(tab)) = (key, visible) {
                        input |= page_reply(tab.page.keyboard(key), tab, requests)?.is_some();
                    }
                    continue;
                }
            };
            if let (Some((x, y)), Some(tab)) = (self.pointer, visible) {
                let mouse = MouseInput::new(x, y, action).map_err(io::Error::other)?;
                input |= page_reply(tab.page.mouse(tab.width, tab.height, mouse), tab, requests)?.is_some();
            }
        }
        if input && let Some(tab) = current.as_deref_mut() {
            self.dirty = true;
            if page_reply(tab.poll_requests(publisher), tab, requests)?.is_none() { return Ok(true); }
        }
        let Some((width, height)) = self.size else { return Ok(true); };
        if self.dirty && self.waiting.is_none() && self.buffers.len() < 2 {
            let pixels = if let Some(tab) = current {
                tab.width = width;
                tab.height = height;
                let frame = tab.page.pixels(width, height, Capture::Viewport, tab.child.surface());
                let Some((w, h, mut pixels)) = page_reply(frame, tab, requests)? else { return Ok(true); };
                if (w, h) != (width, height) { return Err(io::ErrorKind::InvalidData.into()); }
                // wl_shm ARGB8888 is little-endian BGRA on this target.
                for pixel in pixels.chunks_exact_mut(4) { pixel.swap(0, 2); }
                pixels
            } else {
                vec![255; width as usize * height as usize * 4]
            };
            let file = crate::packet::seal(&pixels)?;
            self.sequence = self.sequence.checked_add(1).ok_or(io::ErrorKind::InvalidData)?;
            self.window.submit(self.sequence, &file, width as i32, height as i32).map_err(wayland)?;
            self.buffers.push((self.sequence, file));
            self.waiting = Some(self.sequence);
            if self.focus == Focus::Hidden { self.focus = Focus::Submitted(self.sequence); }
            self.dirty = false;
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configure_keeps_the_unspecified_dimension_within_the_frame_limit() {
        assert_eq!(dimensions(0, 0).unwrap(), (800, 600));
        assert_eq!(dimensions(0, 480).unwrap(), (800, 480));
        assert_eq!(dimensions(1024, 0).unwrap(), (1024, 600));
        assert!(dimensions(-1, 600).is_err());
        assert!(dimensions(8192, 8192).is_err());
    }
}
