use std::env;
use std::error::Error;
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use ozone_wayland::{DragIcon, Event, Surface, Window};

fn signal(runtime: &std::path::Path, byte: u8) -> Result<(), Box<dyn Error>> {
    UnixStream::connect(runtime.join("drag.sock"))?.write_all(&[byte])?;
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let runtime = PathBuf::from(env::var_os("XDG_RUNTIME_DIR").ok_or("missing runtime directory")?);
    let socket = runtime.join(env::var_os("WAYLAND_DISPLAY").ok_or("missing display")?);
    let mut origin = Window::connect(UnixStream::connect(&socket)?)?;
    loop { if let Event::Configure { .. } = origin.next_event()? { break; } }
    let mut pixels = OpenOptions::new().read(true).write(true).create_new(true).open(runtime.join("origin"))?;
    pixels.write_all(&[42, 43, 44, 255, 42, 43, 44, 255])?;
    origin.submit(1, &pixels, 2, 1)?;
    let serial = loop {
        if let Event::PointerButton { serial, button: 0x110, pressed: true } = origin.next_event()? { break serial; }
    };
    let icon_ack = UnixListener::bind(runtime.join("icon.sock"))?;
    let mut icon = OpenOptions::new().read(true).write(true).create_new(true).open(runtime.join("drag-icon"))?;
    icon.write_all(&[50, 51, 52, 255])?;
    let source = origin.start_drag(serial, vec!["text/plain;charset=utf-8".into()], Some(DragIcon { buffer_id: 2, file: &icon, size: (1, 1) }))?;
    loop {
        match origin.next_event()? {
            Event::DragEnter { surface: Surface::Toplevel, .. } => break,
            Event::DragCancelled { source: id } if id == source => return Err("compositor cancelled drag before target entry".into()),
            _ => {}
        }
    }
    let mut target = Window::connect(UnixStream::connect(&socket)?)?;
    loop { if let Event::Configure { .. } = target.next_event()? { break; } }
    let mut target_pixels = OpenOptions::new().read(true).write(true).create_new(true).open(runtime.join("target"))?;
    target_pixels.write_all(&[42, 43, 44, 255, 42, 43, 44, 255])?;
    target.submit(3, &target_pixels, 2, 1)?;
    let mut released = false;
    let mut focused = false;
    while !released || !focused {
        match target.next_event()? {
            Event::Released { id: 3 } => released = true,
            Event::KeyboardEnter { surface: Surface::Toplevel, .. } => focused = true,
            _ => {}
        }
    }
    signal(&runtime, 1)?;
    let (offer, serial) = loop {
        match target.next_event()? {
            Event::DragEnter { serial, surface: Surface::Toplevel, offer: Some(offer), mime_types, .. } if mime_types.iter().any(|mime| mime == "text/plain;charset=utf-8") => break (offer, serial),
            Event::Close => return Err("target closed during drag".into()),
            _ => {}
        }
    };
    target.accept_drag(offer, serial, "text/plain;charset=utf-8")?;
    let (mut ack, _) = icon_ack.accept()?;
    let mut byte = [0];
    ack.read_exact(&mut byte)?;
    if byte != [1] { return Err("invalid drag icon acknowledgment".into()); }
    signal(&runtime, 2)?;
    loop { if let Event::DragDrop = target.next_event()? { break; } }
    let (read, write) = rustix::pipe::pipe()?;
    let mut read = std::fs::File::from(read);
    let write = std::fs::File::from(write);
    target.receive_drag(offer, "text/plain;charset=utf-8", &write)?;
    drop(write);
    let mut performed = false;
    loop {
        match origin.next_event()? {
            Event::DragDropPerformed { source: id } if id == source => performed = true,
            Event::DragSend { source: id, mime_type, mut destination } if id == source && mime_type == "text/plain;charset=utf-8" => { destination.write_all(b"cross-client drag")?; break; }
            Event::DragCancelled { source: id } if id == source => return Err("compositor cancelled cross-client drag".into()),
            _ => {}
        }
    }
    let mut text = String::new();
    read.read_to_string(&mut text)?;
    if text != "cross-client drag" { return Err("incorrect cross-client drag payload".into()); }
    target.finish_drag(offer)?;
    loop {
        match origin.next_event()? {
            Event::DragDropPerformed { source: id } if id == source => performed = true,
            Event::DragFinished { source: id } if id == source && performed => break,
            Event::DragCancelled { source: id } if id == source => return Err("compositor cancelled completed drag".into()),
            _ => {}
        }
    }
    let (mut ack, _) = icon_ack.accept()?;
    ack.read_exact(&mut byte)?;
    if byte != [2] { return Err("drag icon remained visible after drop".into()); }
    Ok(())
}
