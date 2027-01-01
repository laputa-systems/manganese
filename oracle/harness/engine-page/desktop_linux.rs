#[path = "address_linux.rs"]
mod address;
#[path = "alsa_linux.rs"]
mod alsa;
#[path = "clipboard_linux.rs"]
mod clipboard;
use address::Address;
use clipboard::Clipboard;
use crate::downloads::Offer;
use crate::extensions::permissions::HostPrompt;
use super::offscreen::ArchiveReply;
use std::fs::File;
use std::io;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use devtools_endpoint::endpoint::{DesktopNavigation, TabCommand};
use devtools_endpoint::registry::TabSelection;
use input_xkb::{Composition, Key, Keyboard, Transition};
use ozone_wayland::{Axis, Event, Surface, Window};
use web_protocol::{KeyboardInput, MouseAction, MouseInput, WheelInput};

use super::{DEFAULT_HEIGHT, DEFAULT_WIDTH, EventPublisher, Tab, background::CopyRequest};

#[derive(PartialEq)]
enum Focus {
    Hidden,
    Submitted(u64),
    Visible,
}

pub(super) struct Desktop {
    window: Window,
    keyboard: Keyboard,
    shortcuts: Vec<u32>,
    address: Option<Address>,
    clipboard: Clipboard,
    paste: Option<PagePaste>,
    playback: Option<alsa::Output>,
    banner: Option<Banner>,
    banner_press: bool,
    pointer: Option<(f64, f64)>,
    target: Option<String>,
    focus: Focus,
    unavailable: bool,
    size: Option<(u32, u32)>,
    dirty: bool,
    sequence: u64,
    waiting: Option<u64>,
    buffers: Vec<(u64, File)>,
}

struct Banner {
    icon: Option<std::rc::Rc<crate::extensions::NotificationIcon>>,
    title: String,
    message: String,
    expires: Instant,
    confirmation: Option<Confirmation>,
}

enum Confirmation {
    Host { request: HostPrompt, loader: String },
    Copy { request: CopyRequest, recipient: smol::channel::WeakSender<String> },
    Upload(address::Upload),
    Save { loader: String, offer: Offer, receipt: Option<ArchiveReply> },
}

impl Banner {
    const HEIGHT: u32 = 84;

    fn paint(&self, pixels: &mut [u8], width: usize, height: u32) {
        let stride = width * 4;
        let area = &mut pixels[height.saturating_sub(Self::HEIGHT) as usize * stride..];
        for (index, row) in area.chunks_exact_mut(stride).enumerate() {
            let color = if index < 4 { [152, 90, 27, 255] }
                else if index < 42 { [247, 235, 216, 255] }
                else { [248, 248, 248, 255] };
            for pixel in row.chunks_exact_mut(4) { pixel.copy_from_slice(&color); }
        }
        let mut left = 14;
        if let Some(icon) = &self.icon {
            left = 56;
            for (y, row) in area.chunks_exact_mut(stride).skip(26).take(32).enumerate() {
                for (x, pixel) in row.chunks_exact_mut(4).skip(12).take(32).enumerate() {
                    let sample = |coordinate| (2 * coordinate + 1) * icon.size / 64;
                    let source = (sample(y) * icon.size + sample(x)) * 4;
                    let rgba = &icon.rgba[source..source + 4];
                    let a = u16::from(rgba[3]);
                    for (channel, value) in pixel[..3].iter_mut().zip(rgba[..3].iter().rev()) {
                        *channel = ((u16::from(*value) * a + u16::from(*channel) * (255 - a) + 127) / 255) as u8;
                    }
                }
            }
        }
        for (rows, line) in area.chunks_mut(42 * stride).zip([&self.title, &self.message]) {
            let text: Vec<_> = line.chars().map(|c| if c.is_ascii_graphic() || c == ' ' { c as u8 } else { b'?' }).collect();
            address::draw_text(rows, width, left, &text);
        }
    }
}

impl super::Browser {
    pub(super) fn desktop_requests(&mut self, standalone: bool) {
        let mut audio_loader = None;
        let mut audio_block = None;
        for tab in &mut self.tabs {
            let block = tab.page.audio.take();
            let copy = tab.mailbox.copy.take();
            let host = tab.mailbox.host_prompt.take();
            let download = tab.window_download.take().filter(|_| standalone);
            let Some(desktop) = &mut self.desktop else { continue; };
            if desktop.focus != Focus::Visible { continue; }
            if desktop.target.as_deref() == Some(&tab.frame) && !desktop.unavailable
                && tab.navigation.is_none() && !tab.document.is_closed()
            {
                audio_loader = Some(tab.loader.as_str());
                audio_block = block;
            }
            if let Some(request) = host {
                if request.cancelled() || !self.events.extension_enabled(request.extension()) { continue; }
                let title = format!("Allow {} to read for this session?", request.extension());
                let message = format!("{}    Ctrl+Shift+G to allow    Esc to deny", request.label());
                let _ = desktop.prompt(tab, title, message, Confirmation::Host { request, loader: tab.loader.clone() });
            } else if let Some(request) = copy {
                if !tab.document.url().starts_with("https://") { continue; }
                let Some(extension) = self.extensions.iter().find(|item| item.allows_copy(&tab.mailbox, request.slot))
                    else { continue; };
                let title = format!("Clipboard request from {}", extension.id);
                let message = format!("Ctrl+Shift+C to copy {} bytes    Esc to cancel", request.text.len());
                let Some(recipient) = tab.copy_recipient(request.slot) else { continue; };
                let _ = desktop.prompt(tab, title, message, Confirmation::Copy { request, recipient });
            } else if let Some(offer) = download && let Some(name) = offer.label() {
                let _ = desktop.prompt(tab, format!("Download {name}"),
                    "Ctrl+Shift+S to save in Downloads    Esc to cancel".into(),
                    Confirmation::Save { loader: tab.loader.clone(), offer, receipt: None });
            }
        }
        if let Some(desktop) = &mut self.desktop && let Some(playback) = desktop.playback.as_mut()
            && let Err(error) = playback.update(audio_loader, audio_block.as_deref())
        {
            eprintln!("manganese: ALSA playback disabled: {error}");
            desktop.playback = None;
        }
    }

    pub(super) fn confirm_archive(&mut self, extension: &str, offer: Offer, receipt: ArchiveReply) -> Option<()> {
        let desktop = self.desktop.as_mut()?;
        // The popup can close before the compositor presents the owner tab again.
        let frame = desktop.target.as_deref()?;
        let tab = self.tabs.iter().find(|tab| tab.frame == frame)?;
        let title = format!("{extension}    Ctrl+Shift+S to save in Downloads    Esc to cancel");
        let name = offer.label()?.to_owned();
        desktop.prompt(tab, title, name,
            Confirmation::Save { loader: tab.loader.clone(), offer, receipt: Some(receipt) })
    }

    pub(super) fn notify(&mut self, package: &str, notice: web_protocol::BasicNotification, last: &mut u64) -> Option<String> {
        let extension = self.extensions.iter().find(|entry| entry.id == package)?;
        let icon = extension.notification_icons.iter().find(|icon| icon.url == notice.icon_url)?;
        let id = last.checked_add(1)?;
        if let Some(desktop) = &mut self.desktop {
            if desktop.awaiting_confirmation() { return None; }
            desktop.banner = Some(Banner {
                icon: Some(icon.clone()),
                title: format!("Extension {package}  |  {}", notice.title),
                message: notice.message,
                expires: Instant::now() + Duration::from_secs(5),
                confirmation: None,
            });
            desktop.dirty = true;
        }
        *last = id;
        Some(format!(r#""{id}""#))
    }
}

fn wayland(error: Box<dyn std::error::Error>) -> io::Error {
    io::Error::other(format!("Wayland: {error}"))
}

fn navigation(key: &Key) -> Option<DesktopNavigation> {
    match (key.modifiers & !(2 | 16), key.keysyms.as_slice()) {
        (8, [0xff51]) => Some(DesktopNavigation::Back),
        (8, [0xff53]) => Some(DesktopNavigation::Forward),
        (0, [0xffc2]) | (4, [0x52 | 0x72]) => Some(DesktopNavigation::Reload { bypass: false }),
        (4, [0xffc2]) | (5, [0x52 | 0x72]) => Some(DesktopNavigation::Reload { bypass: true }),
        _ => None,
    }
}

fn shortcut(key: &Key) -> Option<TabCommand> {
    // XKB Shift and Control occupy bits 0 and 2. Ignore Caps Lock and Num Lock.
    let command = match (key.modifiers & !(2 | 16), key.keysyms.as_slice()) {
        (0, [0xff1b]) => TabCommand::DismissPopup,
        (5, [0x45 | 0x65]) => TabCommand::OpenAction,
        (4, [0x74 | 0x54]) => TabCommand::New,
        (4, [0x77 | 0x57]) => TabCommand::Close,
        (4, [0xff09 | 0xff56]) => TabCommand::Select(TabSelection::Next),
        (4, [0xff55]) | (5, [0xfe20 | 0xff09]) => TabCommand::Select(TabSelection::Previous),
        (4, [n @ 0x31..=0x38]) => TabCommand::Select(TabSelection::Index((*n - 0x31) as usize)),
        (4, [0x39]) => TabCommand::Select(TabSelection::Last),
        _ => return None,
    };
    Some(command)
}

struct PagePaste {
    loader: String,
    key: std::num::NonZeroU32,
    reader: clipboard::Paste,
}

fn focused_key(tab: &mut Tab, selector: &str) -> Option<std::num::NonZeroU32> {
    let selector: Vec<_> = selector.encode_utf16().collect();
    let index = tab.page.query_selector(0, &selector).ok()??;
    Some(tab.page.snapshot().ok()?.get(index as usize)?.key)
}

const PASTE_TARGET: &str = ":focus:not(iframe):not(frame)";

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

// Keep the emulated CSS viewport at scale one. The window clips large
// viewports and fills uncovered space without changing page coordinates.
fn window_pixels(mut pixels: Vec<u8>, viewport: (u32, u32), surface: (u32, u32)) -> Vec<u8> {
    // wl_shm ARGB8888 is little-endian BGRA on this target.
    for pixel in pixels.chunks_exact_mut(4) { pixel.swap(0, 2); }
    if viewport == surface { return pixels; }
    let stride = surface.0 as usize * 4;
    let mut output = vec![255; stride * surface.1 as usize];
    for (row, destination) in pixels.chunks_exact(viewport.0 as usize * 4).zip(output.chunks_exact_mut(stride)) {
        let count = row.len().min(stride);
        destination[..count].copy_from_slice(&row[..count]);
    }
    output
}

impl Drop for Desktop {
    fn drop(&mut self) {
        // Closing during a remote frame can truncate the compositor stream.
        // An occluded surface may never receive its frame callback.
        let Some(pending) = self.waiting else { return; };
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
        while std::time::Instant::now() < deadline {
            let Ok(mut events) = self.window.poll_events() else { return; };
            if events.any(|event| matches!(event, Event::Frame { surface: Surface::Toplevel, id, .. }
                | Event::FrameCancelled { surface: Surface::Toplevel, id } if id == pending)) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(4));
        }
    }
}

impl Desktop {
    pub(super) fn connect(playback: Option<crate::cli::PlaybackDevice>) -> io::Result<Self> {
        let display = std::env::var_os("WAYLAND_DISPLAY").filter(|s| !s.is_empty())
            .ok_or_else(|| io::Error::other("--wayland requires WAYLAND_DISPLAY"))?;
        let mut path = PathBuf::from(display);
        if !path.is_absolute() {
            let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)
                .filter(|dir| dir.is_absolute()).ok_or_else(|| io::Error::other("missing Wayland runtime directory"))?;
            path = dir.join(path);
        }
        let window = Window::connect(UnixStream::connect(path)?).map_err(wayland)?;
        let mut keyboard = Keyboard::default();
        match std::fs::read("/usr/share/X11/locale/en_US.UTF-8/Compose") {
            Ok(rules) => keyboard.set_compose_table(&rules)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        Ok(Self {
            window, keyboard, shortcuts: Vec::new(), address: None, clipboard: Clipboard::default(), paste: None,
            playback: playback.map(alsa::Output::new),
            banner: None, banner_press: false, pointer: None, target: None, focus: Focus::Hidden,
            unavailable: false, size: None, dirty: false, sequence: 0, waiting: None, buffers: Vec::new(),
        })
    }

    fn prompt(&mut self, tab: &Tab, title: String, message: String, action: Confirmation) -> Option<()> {
        let (width, height) = self.size?;
        if self.target.as_deref() != Some(&tab.frame) || self.address.is_some() || self.unavailable || self.awaiting_confirmation()
            || width < 600 || height < Banner::HEIGHT * 2 || tab.document.is_closed() || tab.navigation.is_some()
            || !address::fits(width as usize, &title) || !address::fits(width as usize, &message) {
            return None;
        }
        self.banner = Some(Banner {
            icon: None, title, message, confirmation: Some(action),
            expires: Instant::now() + Duration::from_secs(7),
        });
        // Accept a shortcut only after the compositor presents the prompt.
        self.focus = Focus::Hidden;
        self.dirty = true;
        Some(())
    }

    fn awaiting_confirmation(&self) -> bool {
        self.banner.as_ref().is_some_and(|banner| banner.confirmation.is_some())
    }

    fn cancel_confirmation(&mut self) {
        if self.awaiting_confirmation() {
            self.banner = None;
            self.dirty = true;
        }
    }

    fn respond(&mut self, key: &Key, event: &Event, tab: &mut Tab, publisher: &EventPublisher) -> bool {
        if key.transition != Transition::Pressed { return false; }
        let Event::Key { serial, .. } = event else { return false; };
        let Some(banner) = self.banner.as_ref() else { return false; };
        let Some(action) = &banner.confirmation else { return false; };
        let confirm = match (action, key.modifiers & !(2 | 16), key.keysyms.as_slice()) {
            (Confirmation::Copy { .. }, 5, [0x43 | 0x63]) | (Confirmation::Save { .. }, 5, [0x53 | 0x73]) => true,
            (Confirmation::Upload(_), 5, [0x55 | 0x75]) => true,
            (Confirmation::Host { .. }, 5, [0x47 | 0x67]) => true,
            (_, _, [0xff1b]) => false,
            _ => return false,
        };
        self.shortcuts.push(key.evdev);
        self.dirty = true;
        let approved = confirm && Instant::now() < banner.expires && tab.navigation.is_none();
        let Some(Banner { confirmation: action, message, .. }) = self.banner.take() else { return false; };
        if approved {
            match action {
                Some(Confirmation::Host { request, loader }) if tab.loader == loader
                    && !tab.document.is_closed() && publisher.extension_enabled(request.extension()) => {
                    if let Some(package) = tab.page.extension_package() { request.approve(package); }
                }
                Some(Confirmation::Upload(upload)) => {
                    if !upload.select(tab, &message) {
                        self.banner = Some(Banner {
                            icon: None, title: "Upload failed".into(), message: "Check the file and focused input".into(),
                            confirmation: None, expires: Instant::now() + Duration::from_secs(5),
                        });
                    }
                }
                Some(Confirmation::Copy { request, recipient }) if !request.answer.is_closed()
                    && recipient.upgrade().is_some_and(|reply| !reply.is_closed()) => {
                    let copied = self.clipboard.copy(&mut self.window, *serial, &request.text);
                    let _ = request.answer.try_send(copied);
                }
                Some(Confirmation::Save { loader, offer, receipt }) if tab.loader == loader
                    && receipt.as_ref().is_none_or(ArchiveReply::open) =>
                {
                    let home = std::env::var_os("HOME").map(PathBuf::from);
                    let saved = home.and_then(|home| offer.save(&home).ok());
                    let (title, message) = match saved {
                        Some(name) => {
                            if let Some(reply) = receipt { reply.complete(); }
                            ("Saved in Downloads", name)
                        }
                        None => ("Download failed", "Cannot save the file in Downloads".into()),
                    };
                    self.banner = Some(Banner {
                        icon: None, title: title.into(), message, confirmation: None,
                        expires: Instant::now() + Duration::from_secs(5),
                    });
                }
                _ => {}
            }
        }
        true
    }

    pub(super) fn navigated(&mut self, frame: &str) {
        if self.target.as_deref() == Some(frame) {
            self.paste = None;
            self.cancel_confirmation();
            self.address = None;
            self.focus = Focus::Hidden;
            self.dirty = true;
        }
    }

    pub(super) fn changed(&mut self, frame: &str) {
        if self.target.as_deref() == Some(frame) {
            if let Some(address) = &mut self.address { address.frame = None; }
            self.dirty = true;
        }
    }

    fn over_banner(&self) -> bool {
        self.banner.is_some() && self.address.is_none()
            && matches!((self.size, self.pointer), (Some((_, h)), Some((_, y))) if y >= f64::from(h.saturating_sub(Banner::HEIGHT)))
    }

    pub(super) fn pump(&mut self, tabs: &mut [Tab], publisher: &EventPublisher,
                       requests: &super::NavigationReceiver) -> io::Result<bool> {
        if self.banner.as_ref().is_some_and(|banner| Instant::now() >= banner.expires
            || matches!(&banner.confirmation, Some(Confirmation::Host { request, loader })
                if request.cancelled() || !publisher.extension_enabled(request.extension())
                || !tabs.iter().any(|tab| &tab.loader == loader && tab.navigation.is_none() && !tab.document.is_closed()))
            || matches!(&banner.confirmation, Some(Confirmation::Copy { request, recipient })
                if request.answer.is_closed() || recipient.upgrade().is_none_or(|reply| reply.is_closed()))
            || matches!(&banner.confirmation, Some(Confirmation::Save { receipt: Some(reply), .. }) if !reply.open())) {
            self.banner = None;
            self.dirty = true;
        }
        if publisher.sync_foreground(&mut self.target) {
            for tab in &mut *tabs { tab.mailbox.activation = None; }
            self.paste = None;
            self.cancel_confirmation();
            self.address = None;
            self.focus = Focus::Hidden;
            self.dirty = true;
        }
        let mut current = tabs.iter_mut().find(|tab| {
            Some(tab.frame.as_str()) == self.target.as_deref() && !tab.document.is_closed()
        });
        let mut input = false;
        let mut switched = false;
        let batch: Vec<_> = self.window.poll_events().map_err(wayland)?.collect();
        for event in batch {
            if matches!(event, Event::KeyboardLeave { .. } | Event::Selection { .. }
                | Event::PointerButton { pressed: true, .. } | Event::Key { pressed: true, .. })
            {
                self.paste = None;
            }
            if matches!(event, Event::KeyboardLeave { .. }) {
                if let Some(tab) = current.as_deref_mut() { tab.mailbox.activation = None; }
                self.cancel_confirmation();
                if self.address.as_ref().is_some_and(Address::picking) {
                    self.address = None;
                    self.dirty = true;
                }
                self.shortcuts.clear();
            }
            if matches!(event, Event::KeyboardLeave { .. } | Event::Selection { .. })
                && let Some(address) = &mut self.address
            {
                self.dirty |= address.cancel_paste();
            }
            self.clipboard.handle(&event, &mut self.window)?;
            let key = self.keyboard.handle_event(&event)?;
            if let Some(key) = &key {
                if key.transition == Transition::Pressed && key.modifiers & !(2 | 16) == 4
                    && matches!(key.keysyms.as_slice(), [0x51 | 0x71]) { return Ok(false); }
                if let Some(index) = self.shortcuts.iter().position(|code| *code == key.evdev) {
                    if key.transition == Transition::Released { self.shortcuts.swap_remove(index); }
                    continue;
                }
                if key.composition != Composition::None {
                    self.shortcuts.push(key.evdev);
                    if key.composition == Composition::Composed && key.remaining_modifiers == 0
                        && !key.text.is_empty() && key.text.len() <= web_protocol::MAX_INSERT_TEXT
                        && !key.text.chars().any(char::is_control)
                        && self.focus == Focus::Visible && self.address.is_none() && !self.unavailable
                        && !self.awaiting_confirmation() && let Some(tab) = current.as_deref_mut()
                    {
                        input |= page_reply(tab.page.keyboard(KeyboardInput::Text(key.text.clone())), tab, requests)?.is_some();
                    }
                    continue;
                }
                if self.focus == Focus::Visible && let Some(tab) = current.as_deref_mut() {
                    if self.respond(key, &event, tab, publisher) { continue; }
                    if let Some(address) = &mut self.address {
                        if key.transition == Transition::Pressed {
                            self.shortcuts.push(key.evdev);
                            address.cancel_paste();
                            if let Event::Key { serial, .. } = event {
                                address.clipboard(key, serial, &mut self.clipboard, &mut self.window);
                            }
                            if address.picking() && matches!(key.keysyms.as_slice(), [0xff0d | 0xff8d]) {
                                if let Some((width, _)) = self.size
                                    && let Some((title, path, upload)) = address.review(width as usize)
                                {
                                    self.address = None;
                                    self.prompt(tab, title, path, Confirmation::Upload(upload));
                                }
                            } else if address.dismissed(key, tab, publisher) { self.address = None; }
                            self.dirty = true;
                        }
                        continue;
                    }
                    if let Event::Key { serial, pressed: true, .. } = event
                        && key.modifiers & !(2 | 16) == 4 && !self.unavailable
                        && !self.awaiting_confirmation() && tab.navigation.is_none()
                        && let [code @ (0x41 | 0x61 | 0x43 | 0x63 | 0x56 | 0x76)] = key.keysyms.as_slice()
                    {
                        self.shortcuts.push(key.evdev);
                        match *code {
                            0x41 | 0x61 => {
                                for action in [KeyboardInput::SelectAllDown, KeyboardInput::SelectAllUp] {
                                    input |= page_reply(tab.page.keyboard(action), tab, requests)?.is_some();
                                }
                            }
                            0x43 | 0x63 => match page_reply(tab.page.copy_selection(), tab, requests) {
                                Ok(Some(text)) => { self.clipboard.copy(&mut self.window, serial, &text); }
                                Ok(None) => return Ok(true),
                                Err(error) if error.kind() == io::ErrorKind::Unsupported => {}
                                Err(error) => return Err(error),
                            },
                            _ => {
                                if let Some(key) = focused_key(tab, PASTE_TARGET)
                                    && let Some(reader) = self.clipboard.paste(&mut self.window)
                                {
                                    self.paste = Some(PagePaste { loader: tab.loader.clone(), key, reader });
                                }
                            }
                        }
                        continue;
                    }
                    if key.transition == Transition::Pressed && key.modifiers & !(2 | 16) == 5
                        && matches!(key.keysyms.as_slice(), [0x55 | 0x75])
                    {
                        self.shortcuts.push(key.evdev);
                        if !self.unavailable && tab.navigation.is_none() && !self.awaiting_confirmation()
                            && self.size.is_some_and(|(w, h)| w >= 600 && h >= Banner::HEIGHT * 2)
                            && let Some(picker) = Address::picker(tab)
                        {
                            self.address = Some(picker);
                            self.dirty = true;
                        }
                        continue;
                    }
                    if !self.unavailable && tab.navigation.is_none() && key.transition == Transition::Pressed
                        && key.modifiers & !(2 | 16) == 5 && matches!(key.keysyms.as_slice(), [0x53 | 0x73])
                        && publisher.save_command(&tab.frame, &tab.document)
                    {
                        self.shortcuts.push(key.evdev);
                        continue;
                    }
                    if key.transition == Transition::Pressed && let Some(command) = navigation(key) {
                        self.shortcuts.push(key.evdev);
                        publisher.navigate_displayed(&tab.frame, &tab.document, command);
                        continue;
                    }
                    if key.transition == Transition::Pressed && key.modifiers & !(2 | 16) == 4
                        && matches!(key.keysyms.as_slice(), [0x4c | 0x6c])
                    {
                        self.shortcuts.push(key.evdev);
                        self.cancel_confirmation();
                        tab.mailbox.activation = None;
                        self.address = Some(Address::new(tab.document.url()));
                        self.dirty = true;
                        continue;
                    }
                }
                if key.transition == Transition::Pressed && let Some(command) = shortcut(key) {
                    self.shortcuts.push(key.evdev);
                    if self.focus == Focus::Visible {
                        publisher.tab_command(self.target.as_deref(), command);
                        if publisher.sync_foreground(&mut self.target) {
                            if let Some(tab) = current.as_deref_mut() { tab.mailbox.activation = None; }
                            self.cancel_confirmation();
                            self.focus = Focus::Hidden;
                            self.dirty = true;
                            switched = true;
                        }
                    }
                    continue;
                }
            }
            let pressed = key.as_ref().is_some_and(|key| key.transition == Transition::Pressed);
            let key = key.and_then(key_input);
            let visible = current.as_deref_mut().filter(|_| {
                self.focus == Focus::Visible && !self.unavailable && self.address.is_none()
            });
            let action = match event {
                Event::Close => return Ok(false),
                Event::Configure { width, height } => {
                    self.cancel_confirmation();
                    if let Some(address) = &mut self.address { address.frame = None; }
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
                    if self.over_banner() || self.banner_press { continue; }
                    MouseAction::Move
                }
                Event::PointerLeave { .. } => { self.pointer = None; continue; }
                Event::PointerButton { button: 0x110, pressed, .. } => {
                    if !pressed && std::mem::take(&mut self.banner_press) { continue; }
                    if self.over_banner() {
                        if pressed {
                            self.banner_press = true;
                            self.banner = None;
                            self.dirty = true;
                        }
                        continue;
                    }
                    if pressed { MouseAction::Press { click_count: 1 } }
                    else { MouseAction::Release { click_count: 1 } }
                }
                Event::PointerAxis { axis, value, .. } => {
                    if self.over_banner() || self.banner_press { continue; }
                    if let (Some((x, y)), Some(tab)) = (self.pointer, visible)
                        && x < f64::from(tab.width) && y < f64::from(tab.height) {
                        let (dx, dy) = match axis {
                            Axis::Horizontal => (value, 0.0),
                            Axis::Vertical => (0.0, value),
                        };
                        let wheel = WheelInput::new(x, y, dx, dy).map_err(io::Error::other)?;
                        input |= page_reply(tab.dispatch_wheel(wheel), tab, requests)?.is_some();
                    }
                    continue;
                }
                _ => {
                    if let (Some(key), Some(tab)) = (key, visible) {
                        if pressed && matches!(key, KeyboardInput::Down(' ' | '\r')) && !self.awaiting_confirmation()
                            && tab.navigation.is_none() && tab.page.extension_package().is_some()
                        {
                            tab.mailbox.activation = Some(Instant::now());
                        }
                        input |= page_reply(tab.page.keyboard(key), tab, requests)?.is_some();
                    }
                    continue;
                }
            };
            if let (Some((x, y)), Some(tab)) = (self.pointer, visible)
                && x < f64::from(tab.width) && y < f64::from(tab.height) {
                let mouse = MouseInput::new(x, y, action).map_err(io::Error::other)?;
                if matches!(action, MouseAction::Press { .. }) && !self.awaiting_confirmation()
                    && tab.navigation.is_none() && tab.page.extension_package().is_some()
                {
                    tab.mailbox.activation = Some(Instant::now());
                }
                input |= page_reply(tab.dispatch_mouse(mouse), tab, requests)?.is_some();
            }
        }
        if let Some(address) = &mut self.address { self.dirty |= address.poll_paste(); }
        if let Some(mut paste) = self.paste.take()
            && self.focus == Focus::Visible && !self.unavailable && self.address.is_none()
            && !self.awaiting_confirmation() && let Some(tab) = current.as_deref_mut()
            && tab.navigation.is_none() && tab.loader == paste.loader
        {
            match paste.reader.poll() {
                Ok(None) => self.paste = Some(paste),
                Ok(Some(text)) if focused_key(tab, PASTE_TARGET) == Some(paste.key) => {
                    input |= page_reply(tab.page.keyboard(KeyboardInput::Paste(text.to_owned())), tab, requests)?.is_some();
                }
                _ => {}
            }
        }
        if input && let Some(tab) = current.as_deref_mut() {
            self.dirty = true;
            if page_reply(tab.poll_requests(publisher), tab, requests)?.is_none() { return Ok(true); }
        }
        if switched { return Ok(true); }
        let Some((width, height)) = self.size else { return Ok(true); };
        if self.dirty && self.waiting.is_none() && self.buffers.len() < 2 {
            let mut pixels = if let Some(cached) = self.address.as_mut().and_then(|bar| bar.frame.take()) {
                cached
            } else if let Some(tab) = current {
                let viewport = tab.overrides.viewport().unwrap_or((width, height));
                (tab.width, tab.height) = viewport;
                let frame = tab.page.present(tab.width, tab.height, tab.child.surface());
                let unavailable = matches!(&frame, Err(error) if matches!(
                    error.get_ref().and_then(|source| source.downcast_ref::<web_protocol::Failure>()),
                    Some(web_protocol::Failure::Unsupported)
                ));
                if self.unavailable != unavailable {
                    self.unavailable = unavailable;
                    self.focus = Focus::Hidden;
                }
                if unavailable {
                    address::unavailable(width as usize, height as usize)
                } else {
                    let Some((w, h, pixels)) = page_reply(frame, tab, requests)? else { return Ok(true); };
                    if (w, h) != viewport { return Err(io::ErrorKind::InvalidData.into()); }
                    window_pixels(pixels, viewport, (width, height))
                }
            } else {
                vec![255; width as usize * height as usize * 4]
            };
            if let Some(address) = &self.address {
                address.paint(&mut pixels, width as usize);
            } else if let Some(banner) = &self.banner {
                banner.paint(&mut pixels, width as usize, height);
            }
            let file = crate::packet::seal(&pixels)?;
            if let Some(address) = &mut self.address { address.frame = Some(pixels); }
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
    fn emulated_viewport_clips_and_pads_without_stretching() {
        let rgba = vec![1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255];
        assert_eq!(window_pixels(rgba.clone(), (2, 2), (1, 3)),
                   [3, 2, 1, 255, 9, 8, 7, 255, 255, 255, 255, 255]);
        assert_eq!(window_pixels(rgba, (2, 2), (3, 1)),
                   [3, 2, 1, 255, 6, 5, 4, 255, 255, 255, 255, 255]);
    }

    #[test]
    fn notification_text_and_background_stay_inside_the_banner() {
        let banner = Banner { icon: None, title: "Extension".into(), message: "Tea π".into(), expires: Instant::now(), confirmation: None };
        for (w, h) in [(1, 1), (17, 45), (42, 84), (127, 115)] {
            let mut pixels = vec![0; w * h * 4];
            banner.paint(&mut pixels, w, h as u32);
            let first = h.saturating_sub(Banner::HEIGHT as usize) * w * 4;
            assert!(pixels[..first].iter().all(|byte| *byte == 0));
            assert!(pixels[first..].chunks_exact(4).all(|pixel| pixel[3] == 255));
        }
    }

    #[test]
    fn configure_keeps_the_unspecified_dimension_within_the_frame_limit() {
        assert_eq!(dimensions(0, 0).unwrap(), (800, 600));
        assert_eq!(dimensions(0, 480).unwrap(), (800, 480));
        assert_eq!(dimensions(1024, 0).unwrap(), (1024, 600));
        assert!(dimensions(-1, 600).is_err());
        assert!(dimensions(8192, 8192).is_err());
    }
}
