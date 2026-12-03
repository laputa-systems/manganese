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
    let mut window = Window::connect(UnixStream::connect(socket)?)?;
    loop {
        if let Event::Configure { .. } = window.next_event()? { break; }
    }
    let mut file = OpenOptions::new().read(true).write(true).create_new(true).open(runtime.join("drag-pixels"))?;
    file.write_all(&[42, 43, 44, 255, 42, 43, 44, 255])?;
    window.submit(1, &file, 2, 1)?;
    let serial = loop {
        if let Event::PointerButton { serial, button: 0x110, pressed: true } = window.next_event()? { break serial; }
    };
    let icon_ack = UnixListener::bind(runtime.join("icon.sock"))?;
    let mut icon = OpenOptions::new().read(true).write(true).create_new(true).open(runtime.join("drag-icon"))?;
    icon.write_all(&[50, 51, 52, 255])?;
    let source = window.start_drag(serial, vec!["text/plain;charset=utf-8".into()], Some(DragIcon { buffer_id: 2, file: &icon, size: (1, 1) }))?;
    let (offer, serial) = loop {
        match window.next_event()? {
            Event::DragEnter { serial, surface: Surface::Toplevel, offer: Some(offer), mime_types, .. } if mime_types.iter().any(|mime| mime == "text/plain;charset=utf-8") => break (offer, serial),
            Event::DragCancelled { source: id } if id == source => return Err("compositor cancelled drag before target entry".into()),
            Event::DragLeave => return Err("compositor left drag before target entry".into()),
            Event::Close => return Err("window closed during drag".into()),
            _ => {}
        }
    };
    window.accept_drag(offer, serial, "text/plain;charset=utf-8")?;
    signal(&runtime, 1)?;
    loop {
        match window.next_event()? {
            Event::DragMotion { x, y, .. } if x == 1.0 && y == 0.0 => break,
            Event::DragCancelled { source: id } if id == source => return Err("compositor cancelled drag before motion".into()),
            _ => {}
        }
    }
    let (mut ack, _) = icon_ack.accept()?;
    let mut byte = [0];
    ack.read_exact(&mut byte)?;
    if byte != [1] { return Err("invalid drag icon acknowledgment".into()); }
    signal(&runtime, 2)?;
    let mut performed = false;
    loop {
        match window.next_event()? {
            Event::DragDropPerformed { source: id } if id == source => performed = true,
            Event::DragDrop => break,
            Event::DragCancelled { source: id } if id == source => return Err("compositor cancelled accepted drag".into()),
            _ => {}
        }
    }
    let (read, write) = rustix::pipe::pipe()?;
    let mut read = std::fs::File::from(read);
    let write = std::fs::File::from(write);
    window.receive_drag(offer, "text/plain;charset=utf-8", &write)?;
    drop(write);
    loop {
        match window.next_event()? {
            Event::DragDropPerformed { source: id } if id == source => performed = true,
            Event::DragSend { source: id, mime_type, mut destination } if id == source && mime_type == "text/plain;charset=utf-8" => { destination.write_all(b"drag payload")?; break; }
            Event::DragCancelled { source: id } if id == source => return Err("compositor cancelled drag transfer".into()),
            _ => {}
        }
    }
    let mut text = String::new();
    read.read_to_string(&mut text)?;
    if text != "drag payload" { return Err("incorrect drag payload".into()); }
    window.finish_drag(offer)?;
    loop {
        match window.next_event()? {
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
