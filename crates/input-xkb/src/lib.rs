//! Interprets Wayland keyboard events using a compositor-provided XKB keymap.
//!
//! Feed each event from a window to [`Keyboard::handle_event`]. A key result
//! contains its symbols, effective modifiers and text. Install locale compose
//! rules with [`Keyboard::set_compose_table`] before processing key presses.
//!
//! ```no_run
//! # fn consume(window: &mut ozone_wayland::Window) -> Result<(), Box<dyn std::error::Error>> {
//! let mut keyboard = input_xkb::Keyboard::default();
//! loop {
//!     let event = window.next_event()?;
//!     if let Some(key) = keyboard.handle_event(&event)? {
//!         println!("{}", key.text);
//!     }
//! }
//! # }
//! ```
use std::io;
use std::os::unix::fs::FileExt;
use kbvm::{Components, GroupIndex, Keycode, ModifierMask};
use kbvm::lookup::LookupTable;
use kbvm::xkb::compose::{ComposeTable, FeedResult, State};
use kbvm::xkb::diagnostic::Severity;
use ozone_wayland::Event;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Transition { Pressed, Repeated, Released }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Composition { None, Pending, Composed, Cancelled }

#[derive(Debug, Eq, PartialEq)]
pub struct Key {
    pub evdev: u32,
    pub transition: Transition,
    pub keysyms: Vec<u32>,
    pub text: String,
    pub modifiers: u32,
    pub remaining_modifiers: u32,
    pub group: u32,
    pub repeats: bool,
    pub composition: Composition,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Repeat { pub rate: i32, pub delay: i32 }

#[derive(Default)]
pub struct Keyboard {
    lookup: Option<LookupTable>,
    components: Components,
    repeat: Option<Repeat>,
    compose: Option<(ComposeTable, State)>,
}

impl Keyboard {
    /// Returns the most recent compositor repeat rate and delay, if supplied.
    pub fn repeat(&self) -> Option<Repeat> { self.repeat }

    /// Installs XCompose rules supplied by the caller, replacing and resetting the previous table.
    ///
    /// The supplied rules may contain XCompose includes and must come from a trusted source.
    ///
    /// # Errors
    ///
    /// Returns an error when the rules cannot be parsed. The previous table remains installed.
    pub fn set_compose_table(&mut self, rules: &[u8]) -> io::Result<()> {
        let mut builder = kbvm::xkb::Context::builder();
        builder.clear();
        let context = builder.build();
        let mut builder = context.compose_table_builder();
        builder.locale("C.UTF-8");
        builder.buffer(rules);
        let mut diagnostics = Vec::new();
        let table = builder.build(&mut diagnostics).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid compose table"))?;
        if let Some(error) = diagnostics.iter().find(|d| d.kind().severity() >= Severity::Error) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("invalid compose table: {error}")));
        }
        let state = table.create_state();
        self.compose = Some((table, state));
        Ok(())
    }

    /// Updates keyboard state and resolves key events using the current keymap.
    ///
    /// # Errors
    ///
    /// Returns an error for a malformed or unreadable keymap, a key before a keymap,
    /// or a keycode that cannot be converted to an XKB keycode.
    pub fn handle_event(&mut self, event: &Event) -> io::Result<Option<Key>> {
        match event {
            Event::Keymap { file, size } => {
                let size = *size as usize;
                if size == 0 || size > 16 * 1024 * 1024 {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid keymap size"));
                }
                let mut bytes = vec![0; size];
                file.read_exact_at(&mut bytes, 0)?;
                if bytes.pop() != Some(0) {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "unterminated keymap"));
                }
                let mut builder = kbvm::xkb::Context::builder();
                builder.clear();
                let context = builder.build();
                let mut diagnostics = Vec::new();
                let map = context.keymap_from_bytes(&mut diagnostics, None, &bytes)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, format!("invalid keymap: {error:?}")))?;
                self.lookup = Some(map.to_builder().build_lookup_table());
                self.components = Components::default();
                if let Some((table, state)) = &mut self.compose { *state = table.create_state(); }
                Ok(None)
            }
            Event::KeyboardModifiers { depressed, latched, locked, group, .. } => {
                self.components.mods_pressed = ModifierMask(*depressed);
                self.components.mods_latched = ModifierMask(*latched);
                self.components.mods_locked = ModifierMask(*locked);
                self.components.group_locked = GroupIndex(*group);
                self.components.update_effective();
                Ok(None)
            }
            Event::KeyboardLeave { .. } => {
                if let Some((table, state)) = &mut self.compose { *state = table.create_state(); }
                Ok(None)
            }
            Event::KeyboardRepeat { rate, delay } => {
                self.repeat = Some(Repeat { rate: *rate, delay: *delay });
                Ok(None)
            }
            Event::Key { key, .. } | Event::KeyRepeated { key } => {
                let transition = match event {
                    Event::KeyRepeated { .. } => Transition::Repeated,
                    Event::Key { pressed: false, .. } => Transition::Released,
                    _ => Transition::Pressed,
                };
                let pressed = transition != Transition::Released;
                let lookup = self.lookup.as_ref().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "key before keymap"))?;
                if key.checked_add(8).is_none() {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid evdev keycode"));
                }
                let resolved = lookup.lookup(self.components.group, self.components.mods, Keycode::from_evdev(*key));
                let mut keysyms = Vec::new();
                let mut text = String::new();
                let remaining_modifiers = resolved.remaining_mods().0;
                let repeats = resolved.repeats();
                for symbol in resolved {
                    keysyms.push(symbol.keysym().0);
                    if pressed { if let Some(c) = symbol.char() { text.push(c); } }
                }
                let mut composition = Composition::None;
                if pressed && keysyms.len() == 1 {
                    if let Some((table, state)) = &mut self.compose {
                        match table.feed(state, kbvm::Keysym(keysyms[0])) {
                            Some(FeedResult::Pending) => { text.clear(); composition = Composition::Pending; }
                            Some(FeedResult::Aborted) => { text.clear(); composition = Composition::Cancelled; }
                            Some(FeedResult::Composed { string, keysym }) => {
                                text.clear();
                                if let Some(value) = string { text.push_str(value); }
                                else if let Some(value) = keysym.and_then(|sym| sym.char()) { text.push(value); }
                                composition = Composition::Composed;
                            }
                            None => {}
                        }
                    }
                }
                Ok(Some(Key { evdev: *key, transition, keysyms, text, modifiers: self.components.mods.0, remaining_modifiers, group: self.components.group.0, repeats, composition }))
            }
            _ => Ok(None),
        }
    }
}
