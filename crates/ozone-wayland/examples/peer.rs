use std::env;
use std::error::Error;
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use ozone_wayland::{Event, Window};

fn main() -> Result<(), Box<dyn Error>> {
    let runtime = PathBuf::from(env::var_os("XDG_RUNTIME_DIR").ok_or("missing runtime directory")?);
    let socket = runtime.join(env::var_os("WAYLAND_DISPLAY").ok_or("missing display")?);
    let mut window = Window::connect(UnixStream::connect(socket)?)?;
    let mut names: Vec<_> = window.globals().iter().map(|global| global.interface.as_str()).collect();
    names.sort_unstable();
    let expected = ["wl_compositor", "wl_data_device_manager", "wl_output", "wl_seat", "wl_shm", "wl_subcompositor", "xdg_wm_base"];
    if names != expected { return Err(format!("unexpected globals {names:?}").into()); }
    let mut keyboard_focus = false;
    let (width, height) = loop {
        match window.next_event()? {
            Event::Configure { width, height } => break (width, height),
            Event::KeyboardEnter { .. } => keyboard_focus = true,
            _ => {}
        }
    };
    if (width, height) != (2, 1) { return Err(format!("unexpected size {width}x{height}").into()); }
    let mut file = OpenOptions::new().read(true).write(true).create_new(true).open(runtime.join("pixels"))?;
    file.write_all(&[3, 2, 1, 255, 6, 5, 4, 255])?;
    let mut key = false;
    let mut key_up = false;
    let mut button = false;
    let mut button_up = false;
    let mut motion = false;
    let ack = UnixListener::bind(runtime.join("ack.sock"))?;
    for buffer_width in [width, 1] {
        if buffer_width == 1 {
            file.seek(SeekFrom::Start(0))?;
            file.write_all(&[9, 8, 7, 255, 12, 11, 10, 255])?;
        }
        window.submit(7, &file, buffer_width, height)?;
        if window.submit(7, &file, buffer_width, height).is_ok() { return Err("busy buffer was accepted".into()); }
        let mut released = false;
        let mut frame = false;
        while !released || !frame {
            match window.next_event()? {
                Event::Released { id: released_id } if released_id == 7 => released = true,
                Event::Frame { .. } => frame = true,
                Event::Close => return Err("unexpected close".into()),
                Event::Key { key: 30, pressed: true } => key = true,
                Event::Key { key: 30, pressed: false } => key_up = true,
                Event::PointerButton { button: 0x110, pressed: true } => button = true,
                Event::PointerButton { button: 0x110, pressed: false } => button_up = true,
                Event::PointerMotion { x, y, .. } if x == 1.0 && y == 0.0 => motion = true,
                Event::KeyboardEnter { .. } => keyboard_focus = true,
                _ => {}
            }
        }
        let (mut stream, _) = ack.accept()?;
        let mut byte = [0];
        stream.read_exact(&mut byte)?;
        if byte != [1] { return Err("invalid frame acknowledgment".into()); }
    }
    while !key || !key_up || !button || !button_up || !motion || !keyboard_focus {
        match window.next_event()? {
            Event::Key { key: 30, pressed: true } => key = true,
                Event::Key { key: 30, pressed: false } => key_up = true,
            Event::PointerButton { button: 0x110, pressed: true } => button = true,
                Event::PointerButton { button: 0x110, pressed: false } => button_up = true,
                Event::PointerMotion { x, y, .. } if x == 1.0 && y == 0.0 => motion = true,
                Event::KeyboardEnter { .. } => keyboard_focus = true,
            Event::Close => return Err("unexpected close".into()),
            _ => {}
        }
    }
    Ok(())
}
