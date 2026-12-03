use std::env;
use std::error::Error;
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use ozone_wayland::{Axis, AxisSource, Event, PopupPosition, Surface, Window};
use wayland_protocols::xdg::shell::client::xdg_positioner;

fn main() -> Result<(), Box<dyn Error>> {
    let runtime = PathBuf::from(env::var_os("XDG_RUNTIME_DIR").ok_or("missing runtime directory")?);
    let socket = runtime.join(env::var_os("WAYLAND_DISPLAY").ok_or("missing display")?);
    let mut window = Window::connect(UnixStream::connect(socket)?)?;
    let mut names: Vec<_> = window.globals().iter().map(|global| global.interface.as_str()).collect();
    names.sort_unstable();
    let expected = ["wl_compositor", "wl_data_device_manager", "wl_output", "wl_seat", "wl_shm", "wl_subcompositor", "xdg_wm_base"];
    if names != expected { return Err(format!("unexpected globals {names:?}").into()); }
    let mut pointer_serial = None;
    let mut keyboard_focus = false;
    let mut modifiers = false;
    let mut repeat = false;
    let mut keymap = false;
    let mut selection = None;
    let mut size = None;
    let mut output_geometry = false;
    let mut output_mode = false;
    let version_two = window.globals().iter().any(|global| global.interface == "wl_output" && global.version >= 2);
    let mut output_scale = false;
    let mut output_done = false;
    while size.is_none() || !output_geometry || !output_mode || (version_two && !(output_scale && output_done)) {
        match window.next_event()? {
            Event::Configure { width, height } => size = Some((width, height)),
            Event::OutputGeometry { x: 0, y: 0, physical_width: 0, physical_height: 0, subpixel: 0, transform: 0, ref make, ref model, .. } if make == "tinyland" && model == "virtio-gpu" => output_geometry = true,
            Event::OutputMode { width: 2, height: 1, refresh_millihz: 60000, current: true, preferred: true, .. } => output_mode = true,
            Event::OutputScale { scale: 1, .. } => output_scale = true,
            Event::OutputDone { .. } => output_done = true,
            Event::PointerEnter { serial, .. } => pointer_serial = Some(serial),
            Event::Selection { offer: Some(token), mime_types } if mime_types.iter().any(|mime| mime == "text/plain;charset=utf-8") => selection = Some(token),
            Event::KeyboardEnter { .. } => keyboard_focus = true,
            Event::KeyboardModifiers { .. } => modifiers = true,
            Event::KeyboardRepeat { rate: 25, delay: 600 } => repeat = true,
            Event::Keymap { file, size } => { check_keymap(file, size)?; keymap = true; },
            _ => {}
        }
    }
    let (width, height) = size.ok_or("missing configuration")?;
    if (width, height) != (2, 1) { return Err(format!("unexpected size {width}x{height}").into()); }
    let mut file = OpenOptions::new().read(true).write(true).create_new(true).open(runtime.join("pixels"))?;
    file.write_all(&[3, 2, 1, 255, 6, 5, 4, 255])?;
    let mut key = false;
    let mut key_serial = None;
    let mut key_up = false;
    let mut button = false;
    let mut button_up = false;
    let mut motion = false;
    let mut wheel = false;
    let mut pointer_frame = false;
    let mut wheel_source = false;
    let mut wheel_discrete = false;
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
                Event::Frame { surface: Surface::Toplevel, id: 7, .. } => frame = true,
                Event::Close => return Err("unexpected close".into()),
                Event::Key { serial, key: 30, pressed: true } => { key = true; key_serial = Some(serial); },
                Event::Key { key: 30, pressed: false, .. } => key_up = true,
                Event::PointerButton { button: 0x110, pressed: true, .. } => button = true,
                Event::PointerButton { button: 0x110, pressed: false, .. } => button_up = true,
                Event::PointerMotion { x, y, .. } if x == 1.0 && y == 0.0 => motion = true,
                Event::PointerAxis { axis: Axis::Vertical, value, .. } if value != 0.0 => wheel = true,
                Event::PointerFrame if wheel => pointer_frame = true,
                Event::PointerAxisSource { source: AxisSource::Wheel } => wheel_source = true,
                Event::PointerAxisDiscrete { axis: Axis::Vertical, steps: -120 } => wheel_discrete = true,
                Event::PointerEnter { serial, .. } => pointer_serial = Some(serial),
            Event::Selection { offer: Some(token), mime_types } if mime_types.iter().any(|mime| mime == "text/plain;charset=utf-8") => selection = Some(token),
            Event::KeyboardEnter { .. } => keyboard_focus = true,
            Event::KeyboardModifiers { .. } => modifiers = true,
            Event::KeyboardRepeat { rate: 25, delay: 600 } => repeat = true,
            Event::Keymap { file, size } => { check_keymap(file, size)?; keymap = true; },
                _ => {}
            }
        }
        let (mut stream, _) = ack.accept()?;
        let mut byte = [0];
        stream.read_exact(&mut byte)?;
        if byte != [1] { return Err("invalid frame acknowledgment".into()); }
    }
    while !key || !key_up || !button || !button_up || !motion || !wheel || !wheel_source || !wheel_discrete || !pointer_frame || pointer_serial.is_none() || !keyboard_focus || !keymap || !modifiers || !repeat || selection.is_none() {
        match window.next_event()? {
            Event::Key { serial, key: 30, pressed: true } => { key = true; key_serial = Some(serial); },
                Event::Key { key: 30, pressed: false, .. } => key_up = true,
            Event::PointerButton { button: 0x110, pressed: true, .. } => button = true,
                Event::PointerButton { button: 0x110, pressed: false, .. } => button_up = true,
                Event::PointerMotion { x, y, .. } if x == 1.0 && y == 0.0 => motion = true,
                Event::PointerAxis { axis: Axis::Vertical, value, .. } if value != 0.0 => wheel = true,
                Event::PointerFrame if wheel => pointer_frame = true,
                Event::PointerAxisSource { source: AxisSource::Wheel } => wheel_source = true,
                Event::PointerAxisDiscrete { axis: Axis::Vertical, steps: -120 } => wheel_discrete = true,
                Event::PointerEnter { serial, .. } => pointer_serial = Some(serial),
            Event::Selection { offer: Some(token), mime_types } if mime_types.iter().any(|mime| mime == "text/plain;charset=utf-8") => selection = Some(token),
            Event::KeyboardEnter { .. } => keyboard_focus = true,
            Event::KeyboardModifiers { .. } => modifiers = true,
            Event::KeyboardRepeat { rate: 25, delay: 600 } => repeat = true,
            Event::Keymap { file, size } => { check_keymap(file, size)?; keymap = true; },
            Event::Close => return Err("unexpected close".into()),
            _ => {}
        }
    }
    let (clipboard, destination) = rustix::pipe::pipe()?;
    let mut clipboard = std::fs::File::from(clipboard);
    let destination = std::fs::File::from(destination);
    if window.receive_selection(selection.ok_or("missing selection")?, "text/plain;charset=utf-8", &clipboard).is_ok() { return Err("read-only pipe accepted".into()); }
    window.receive_selection(selection.ok_or("missing selection")?, "text/plain;charset=utf-8", &destination)?;
    drop(destination);
    let mut text = String::new();
    clipboard.read_to_string(&mut text)?;
    if text != "peer clipboard" { return Err("unexpected clipboard text".into()); }
    UnixStream::connect(runtime.join("return.sock"))?.write_all(&[1])?;
    let old_selection = selection.ok_or("missing selection")?;
    let mut next_selection = None;
    let mut cursor_serial = None;
    while next_selection.is_none() || cursor_serial.is_none() {
        match window.next_event()? {
            Event::PointerEnter { serial, .. } => cursor_serial = Some(serial),
            Event::Selection { offer: Some(token), .. } if token != old_selection => next_selection = Some(token),
            _ => {}
        }
    }
    if window.release_selection(next_selection.ok_or("missing replacement selection")?).is_ok() { return Err("current selection released".into()); }
    let (clipboard, destination) = rustix::pipe::pipe()?;
    let mut clipboard = std::fs::File::from(clipboard);
    let destination = std::fs::File::from(destination);
    if window.receive_selection(old_selection, "text/plain;charset=utf-8", &destination).is_ok() { return Err("stale selection accepted".into()); }
    window.release_selection(old_selection)?;
    window.receive_selection(next_selection.ok_or("missing replacement selection")?, "text/plain;charset=utf-8", &destination)?;
    drop(destination);
    let mut text = String::new();
    clipboard.read_to_string(&mut text)?;
    if text != "next clipboard" { return Err("unexpected replacement clipboard text".into()); }
    let cursor_serial = cursor_serial.ok_or("missing pointer serial")?;
    let mut cursor = OpenOptions::new().read(true).write(true).create_new(true).open(runtime.join("cursor"))?;
    cursor.write_all(&[13, 14, 15, 255])?;
    window.set_cursor(cursor_serial, 8, &cursor, 1, 1, (0, 0))?;
    let (mut stream, _) = ack.accept()?;
    let mut byte = [0];
    stream.read_exact(&mut byte)?;
    if byte != [1] { return Err("invalid cursor acknowledgment".into()); }
    window.hide_cursor(cursor_serial)?;
    let (mut stream, _) = ack.accept()?;
    stream.read_exact(&mut byte)?;
    if byte != [1] { return Err("invalid hidden cursor acknowledgment".into()); }
    loop {
        if let Event::Released { id: 8 } = window.next_event()? { break; }
    }
    window.create_popup(popup_position())?;
    loop {
        if let Event::PopupConfigure { x, y, width, height } = window.next_event()? {
            if (x, y, width, height) != (0, 0, 1, 1) { return Err("unexpected popup placement".into()); }
            break;
        }
    }
    let mut popup = OpenOptions::new().read(true).write(true).create_new(true).open(runtime.join("popup"))?;
    popup.write_all(&[20, 21, 22, 255])?;
    window.submit_popup(9, &popup, 1, 1)?;
    let mut popup_released = false;
    let mut popup_frame = false;
    let mut popup_focused = false;
    let mut popup_press = false;
    let mut popup_release = false;
    while !popup_released || !popup_frame || !popup_focused || !popup_press || !popup_release {
        match window.next_event()? {
            Event::Released { id: 9 } => popup_released = true,
            Event::Frame { surface: Surface::Popup, id: 9, .. } => popup_frame = true,
            Event::PointerEnter { surface: Surface::Popup, .. } => popup_focused = true,
            Event::PointerButton { button: 0x111, pressed: true, .. } if popup_focused => popup_press = true,
            Event::PointerButton { button: 0x111, pressed: false, .. } if popup_focused => popup_release = true,
            Event::PopupDone => return Err("popup dismissed before presentation".into()),
            _ => {}
        }
    }
    let (mut stream, _) = ack.accept()?;
    stream.read_exact(&mut byte)?;
    if byte != [1] { return Err("invalid popup acknowledgment".into()); }
    UnixStream::connect(runtime.join("dismiss.sock"))?.write_all(&[1])?;
    loop {
        if let Event::PopupDone = window.next_event()? { break; }
    }
    if window.submit_popup(9, &popup, 1, 1).is_ok() { return Err("dismissed popup accepted a frame".into()); }
    window.close_popup()?;
    let (mut stream, _) = ack.accept()?;
    stream.read_exact(&mut byte)?;
    if byte != [1] { return Err("invalid popup close acknowledgment".into()); }
    loop {
        if let Event::PointerEnter { surface: Surface::Toplevel, .. } = window.next_event()? { break; }
    }
    window.create_popup(popup_position())?;
    loop {
        if let Event::PopupConfigure { x: 0, y: 0, width: 1, height: 1 } = window.next_event()? { break; }
    }
    window.submit_popup(10, &popup, 1, 1)?;
    window.close_popup()?;
    let mut finished = false;
    let mut released = false;
    while !finished || !released {
        match window.next_event()? {
            Event::Frame { surface: Surface::Popup, id: 10, .. } | Event::FrameCancelled { surface: Surface::Popup, id: 10 } => finished = true,
            Event::Released { id: 10 } => released = true,
            _ => {}
        }
    }
    window.submit(10, &file, 1, 1)?;
    let mut finished = false;
    let mut released = false;
    while !finished || !released {
        match window.next_event()? {
            Event::Frame { surface: Surface::Toplevel, id: 10, .. } => finished = true,
            Event::Released { id: 10 } => released = true,
            _ => {}
        }
    }
    let source = window.set_selection(key_serial.ok_or("missing input serial")?, vec!["text/plain;charset=utf-8".into()])?;
    let socket = runtime.join(env::var_os("WAYLAND_DISPLAY").ok_or("missing display")?);
    let mut second = Window::connect(UnixStream::connect(socket)?)?;
    loop {
        if let Event::Configure { width: 2, height: 1 } = second.next_event()? { break; }
    }
    let mut second_file = OpenOptions::new().read(true).write(true).create_new(true).open(runtime.join("second"))?;
    second_file.write_all(&[31, 32, 33, 255])?;
    second.submit(11, &second_file, 1, 1)?;
    let mut shown = false;
    let mut released = false;
    let mut focused = None;
    let mut second_selection = None;
    while !shown || !released || focused.is_none() || second_selection.is_none() {
        match second.next_event()? {
            Event::Frame { surface: Surface::Toplevel, id: 11, .. } => shown = true,
            Event::Released { id: 11 } => released = true,
            Event::KeyboardEnter { surface: Surface::Toplevel, serial } => focused = Some(serial),
            Event::Selection { offer: Some(token), mime_types } if mime_types.iter().any(|mime| mime == "text/plain;charset=utf-8") => second_selection = Some(token),
            _ => {}
        }
    }
    let (clipboard, destination) = rustix::pipe::pipe()?;
    let mut clipboard = std::fs::File::from(clipboard);
    let destination = std::fs::File::from(destination);
    second.receive_selection(second_selection.ok_or("missing client selection")?, "text/plain;charset=utf-8", &destination)?;
    drop(destination);
    let mut primary_left = false;
    loop {
        match window.next_event()? {
            Event::SelectionSend { source: current, mime_type, mut destination } => {
                if current != source || mime_type != "text/plain;charset=utf-8" { return Err("unexpected client selection request".into()); }
                destination.write_all(b"client clipboard")?;
                break;
            }
            Event::KeyboardLeave { surface: Surface::Toplevel, serial } if Some(serial) == focused => primary_left = true,
            _ => {}
        }
    }
    let mut text = String::new();
    clipboard.read_to_string(&mut text)?;
    if text != "client clipboard" { return Err("unexpected client clipboard text".into()); }
    let (mut stream, _) = ack.accept()?;
    stream.read_exact(&mut byte)?;
    if byte != [1] { return Err("invalid second toplevel acknowledgment".into()); }
    while !primary_left {
        if let Event::KeyboardLeave { surface: Surface::Toplevel, serial } = window.next_event()? {
            if Some(serial) == focused { primary_left = true; }
        }
    }
    drop(second);
    let (mut stream, _) = ack.accept()?;
    stream.read_exact(&mut byte)?;
    if byte != [1] { return Err("invalid focus restore acknowledgment".into()); }
    loop {
        if let Event::KeyboardEnter { surface: Surface::Toplevel, .. } = window.next_event()? { break; }
    }
    window.clear_selection(key_serial.ok_or("missing input serial")?)?;
    let mut cancelled = false;
    let mut cleared = false;
    while !cancelled || !cleared {
        match window.next_event()? {
            Event::SelectionCancelled { source: current } if current == source => cancelled = true,
            Event::Selection { offer: None, .. } => cleared = true,
            _ => {}
        }
    }
    Ok(())
}

fn popup_position() -> PopupPosition {
    PopupPosition { size: (1, 1), anchor_rect: (1, 0, 1, 1), anchor: xdg_positioner::Anchor::TopLeft, gravity: xdg_positioner::Gravity::BottomLeft, constraints: xdg_positioner::ConstraintAdjustment::empty() }
}

fn check_keymap(mut file: std::fs::File, size: u32) -> Result<(), Box<dyn Error>> {
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(0))?;
    file.read_to_end(&mut bytes)?;
    if bytes.len() != size as usize || !bytes.starts_with(b"xkb_keymap") {
        return Err(format!("invalid keymap: {} bytes, expected {size}", bytes.len()).into());
    }
    Ok(())
}
