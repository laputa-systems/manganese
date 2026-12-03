use std::env;
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use input_xkb::{Composition, Keyboard, Transition};
use ozone_wayland::{Event, Window};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let runtime = PathBuf::from(env::var_os("XDG_RUNTIME_DIR").ok_or("missing runtime")?);
    let display = env::var_os("WAYLAND_DISPLAY").ok_or("missing display")?;
    let mut window = Window::connect(UnixStream::connect(runtime.join(display))?)?;
    let mut keyboard = Keyboard::default();
    let mut submitted = false;
    let mut pressed = false;
    let mut repeated = 0;
    let mut released = false;
    while !pressed || !released {
        let event = window.next_event()?;
        if let Event::Configure { width, height } = &event {
            if !submitted {
                let mut pixels = OpenOptions::new().read(true).write(true).create_new(true).open(runtime.join("xkb-pixels"))?;
                pixels.write_all(&[3, 2, 1, 255, 6, 5, 4, 255])?;
                window.submit(1, &pixels, *width, *height)?;
                UnixStream::connect(runtime.join("repeat-ready.sock"))?.write_all(&[1])?;
                submitted = true;
            }
        }
        if let Some(key) = keyboard.handle_event(&event)? {
            if key.evdev == 30 {
                if key.keysyms != [0x61] || key.modifiers != 0 || !key.repeats { return Err(format!("unexpected key {key:?}").into()); }
                match key.transition {
                    Transition::Pressed if key.text == "a" => {
                        keyboard.handle_event(&Event::KeyboardModifiers { serial: 0, depressed: 1, latched: 0, locked: 0, group: 0 })?;
                        let shifted = keyboard.handle_event(&event)?.ok_or("missing shifted key")?;
                        if shifted.keysyms != [0x41] || shifted.text != "A" || shifted.modifiers != 1 { return Err(format!("unexpected shifted key {shifted:?}").into()); }
                        keyboard.handle_event(&Event::KeyboardModifiers { serial: 0, depressed: 0, latched: 0, locked: 2, group: 0 })?;
                        let locked = keyboard.handle_event(&event)?.ok_or("missing locked key")?;
                        if locked.keysyms != [0x41] || locked.text != "A" || locked.modifiers != 2 { return Err(format!("unexpected locked key {locked:?}").into()); }
                        keyboard.handle_event(&Event::KeyboardModifiers { serial: 0, depressed: 0, latched: 0, locked: 0, group: 0 })?;
                        check_compose(&runtime, &event)?;
                        pressed = true;
                    },
                    Transition::Repeated if pressed && key.text == "a" => {
                        repeated += 1;
                        if repeated == 2 { UnixStream::connect(runtime.join("repeat.sock"))?.write_all(&[1])?; }
                    }
                    Transition::Released if repeated >= 2 && key.text.is_empty() => released = true,
                    _ => return Err(format!("unexpected transition {key:?}").into()),
                }
            }
        }
    }
    if keyboard.repeat() != Some(input_xkb::Repeat { rate: 25, delay: 600 }) { return Err("unexpected repeat settings".into()); }
    Ok(())
}

fn check_compose(runtime: &std::path::Path, event: &Event) -> Result<(), Box<dyn std::error::Error>> {
    let map = b"xkb_keymap { xkb_keycodes { <a> = 38; }; xkb_symbols { key <a> { symbols[Group1] = [ dead_acute ], symbols[Group2] = [ e ], symbols[Group3] = [ Cyrillic_ya ], symbols[Group4] = [ b ] }; }; };\0";
    let mut file = OpenOptions::new().read(true).write(true).create_new(true).open(runtime.join("compose-keymap"))?;
    file.write_all(map)?;
    let mut keyboard = Keyboard::default();
    keyboard.handle_event(&Event::Keymap { file, size: map.len() as u32 })?;
    keyboard.set_compose_table(b"<dead_acute> <e> : \"\xc3\xa9\" eacute\n")?;
    let dead = keyboard.handle_event(event)?.ok_or("missing dead key")?;
    if dead.composition != Composition::Pending || !dead.text.is_empty() { return Err(format!("unexpected dead key {dead:?}").into()); }
    keyboard.handle_event(&Event::KeyboardModifiers { serial: 0, depressed: 0, latched: 0, locked: 0, group: 1 })?;
    let composed = keyboard.handle_event(event)?.ok_or("missing composed key")?;
    if composed.composition != Composition::Composed || composed.text != "é" { return Err(format!("unexpected composition {composed:?}").into()); }
    keyboard.handle_event(&Event::KeyboardModifiers { serial: 0, depressed: 0, latched: 0, locked: 0, group: 2 })?;
    let cyrillic = keyboard.handle_event(event)?.ok_or("missing Cyrillic key")?;
    if cyrillic.text != "я" || cyrillic.group != 2 || cyrillic.composition != Composition::None { return Err(format!("unexpected Cyrillic key {cyrillic:?}").into()); }
    keyboard.handle_event(&Event::KeyboardModifiers { serial: 0, depressed: 0, latched: 0, locked: 0, group: 0 })?;
    keyboard.handle_event(event)?;
    keyboard.handle_event(&Event::KeyboardModifiers { serial: 0, depressed: 0, latched: 0, locked: 0, group: 3 })?;
    let cancelled = keyboard.handle_event(event)?.ok_or("missing cancelled key")?;
    if cancelled.composition != Composition::Cancelled || !cancelled.text.is_empty() { return Err(format!("unexpected cancellation {cancelled:?}").into()); }
    let after = keyboard.handle_event(event)?.ok_or("missing key after cancellation")?;
    if after.text != "b" || after.composition != Composition::None { return Err(format!("unexpected key after cancellation {after:?}").into()); }
    Ok(())
}
