use std::io;
use std::os::unix::fs::FileExt;
use kbvm::{Components, GroupIndex, Keycode, ModifierMask};
use kbvm::lookup::LookupTable;
use ozone_wayland::Event;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Transition { Pressed, Released }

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
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Repeat { pub rate: i32, pub delay: i32 }

#[derive(Default)]
pub struct Keyboard {
    lookup: Option<LookupTable>,
    components: Components,
    repeat: Option<Repeat>,
}

impl Keyboard {
    pub fn repeat(&self) -> Option<Repeat> { self.repeat }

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
            Event::KeyboardRepeat { rate, delay } => {
                self.repeat = Some(Repeat { rate: *rate, delay: *delay });
                Ok(None)
            }
            Event::Key { key, pressed, .. } => {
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
                    if *pressed { if let Some(c) = symbol.char() { text.push(c); } }
                }
                Ok(Some(Key { evdev: *key, transition: if *pressed { Transition::Pressed } else { Transition::Released }, keysyms, text, modifiers: self.components.mods.0, remaining_modifiers, group: self.components.group.0, repeats }))
            }
            _ => Ok(None),
        }
    }
}
