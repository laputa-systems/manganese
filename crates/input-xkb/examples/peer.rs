use std::env;
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use input_xkb::{Keyboard, Transition};
use ozone_wayland::{Event, Window};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let runtime = PathBuf::from(env::var_os("XDG_RUNTIME_DIR").ok_or("missing runtime")?);
    let display = env::var_os("WAYLAND_DISPLAY").ok_or("missing display")?;
    let mut window = Window::connect(UnixStream::connect(runtime.join(display))?)?;
    let mut keyboard = Keyboard::default();
    let mut submitted = false;
    let mut pressed = false;
    let mut released = false;
    while !pressed || !released {
        let event = window.next_event()?;
        if let Event::Configure { width, height } = &event {
            if !submitted {
                let mut pixels = OpenOptions::new().read(true).write(true).create_new(true).open(runtime.join("xkb-pixels"))?;
                pixels.write_all(&[3, 2, 1, 255, 6, 5, 4, 255])?;
                window.submit(1, &pixels, *width, *height)?;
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
                        pressed = true;
                    },
                    Transition::Released if key.text.is_empty() => released = true,
                    _ => return Err(format!("unexpected transition {key:?}").into()),
                }
            }
        }
    }
    if keyboard.repeat() != Some(input_xkb::Repeat { rate: 25, delay: 600 }) { return Err("unexpected repeat settings".into()); }
    Ok(())
}
