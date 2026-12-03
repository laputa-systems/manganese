use std::env;
use std::error::Error;
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use ozone_wayland::{Event, Surface, Window};

fn command(runtime: &Path, value: u8) -> Result<(), Box<dyn Error>> {
    let mut socket = UnixStream::connect(runtime.join("local-drag.sock"))?;
    socket.write_all(&[value])?;
    let mut reply = [0];
    socket.read_exact(&mut reply)?;
    if reply != [1] { return Err("invalid local drag acknowledgment".into()); }
    Ok(())
}

fn local_enter(window: &mut Window) -> Result<(), Box<dyn Error>> {
    loop {
        match window.next_event()? {
            Event::DragEnter { surface: Surface::Toplevel, offer: None, mime_types, .. } if mime_types.is_empty() => return Ok(()),
            Event::DragEnter { .. } => return Err("invalid local drag offer".into()),
            Event::DragLeave => return Err("local drag left before entering".into()),
            _ => {}
        }
    }
}

fn foreign_frame(window: &mut Window, file: &std::fs::File, id: u64) -> Result<(), Box<dyn Error>> {
    window.submit(id, file, 2, 1)?;
    loop {
        match window.next_event()? {
            Event::Frame { id: value, .. } if value == id => return Ok(()),
            Event::DragEnter { .. } | Event::DragMotion { .. } | Event::DragDrop | Event::DragLeave => return Err("foreign client received local drag event".into()),
            _ => {}
        }
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let runtime = std::path::PathBuf::from(env::var_os("XDG_RUNTIME_DIR").ok_or("missing runtime directory")?);
    let socket = runtime.join(env::var_os("WAYLAND_DISPLAY").ok_or("missing display")?);
    let mut origin = Window::connect(UnixStream::connect(&socket)?)?;
    loop { if let Event::Configure { .. } = origin.next_event()? { break; } }
    let mut pixels = OpenOptions::new().read(true).write(true).create_new(true).open(runtime.join("local-pixels"))?;
    pixels.write_all(&[42, 43, 44, 255, 42, 43, 44, 255])?;
    origin.submit(1, &pixels, 2, 1)?;
    let serial = loop { if let Event::PointerButton { serial, button: 0x110, pressed: true } = origin.next_event()? { break serial; } };
    origin.start_local_drag(serial)?;
    local_enter(&mut origin)?;
    command(&runtime, 1)?;
    loop { if let Event::DragMotion { .. } = origin.next_event()? { break; } }
    let mut foreign = Window::connect(UnixStream::connect(&socket)?)?;
    loop { if let Event::Configure { .. } = foreign.next_event()? { break; } }
    foreign_frame(&mut foreign, &pixels, 2)?;
    command(&runtime, 0)?;
    loop { if let Event::DragLeave = origin.next_event()? { break; } }
    foreign_frame(&mut foreign, &pixels, 3)?;
    drop(foreign);
    local_enter(&mut origin)?;
    command(&runtime, 2)?;
    let mut dropped = false;
    loop {
        match origin.next_event()? {
            Event::DragDrop => dropped = true,
            Event::DragLeave if dropped => break,
            _ => {}
        }
    }
    command(&runtime, 3)?;
    let serial = loop { if let Event::PointerButton { serial, button: 0x110, pressed: true } = origin.next_event()? { break serial; } };
    origin.start_local_drag(serial)?;
    local_enter(&mut origin)?;
    let mut foreign = Window::connect(UnixStream::connect(&socket)?)?;
    loop { if let Event::Configure { .. } = foreign.next_event()? { break; } }
    foreign_frame(&mut foreign, &pixels, 4)?;
    command(&runtime, 1)?;
    loop { if let Event::DragLeave = origin.next_event()? { break; } }
    command(&runtime, 2)?;
    loop {
        match foreign.next_event()? {
            Event::PointerEnter { surface: Surface::Toplevel, .. } => break,
            Event::DragEnter { .. } | Event::DragMotion { .. } | Event::DragDrop | Event::DragLeave => return Err("foreign client received local drag event".into()),
            _ => {}
        }
    }
    foreign_frame(&mut foreign, &pixels, 5)?;
    drop(foreign);
    loop { if let Event::PointerEnter { surface: Surface::Toplevel, .. } = origin.next_event()? { break; } }
    command(&runtime, 3)?;
    loop { if let Event::PointerButton { button: 0x110, pressed: true, .. } = origin.next_event()? { break; } }
    command(&runtime, 2)?;
    Ok(())
}
