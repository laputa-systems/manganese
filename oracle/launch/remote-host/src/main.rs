mod repeat;
mod local_drag;

use std::env;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::{Command, Stdio};
use tinyland_remote::{read_compositor, write_host, Button, CompositorMessage, HostMessage, Size};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let dir = std::path::PathBuf::from(args.next().ok_or("missing run directory")?);
    let command = args.next().ok_or("missing command")?;
    let input_fixture = env::var_os("MANGANESE_PEER_INPUT").is_some();
    let mut return_pointer = if input_fixture {
        let runtime = std::path::PathBuf::from(env::var_os("XDG_RUNTIME_DIR").ok_or("missing runtime directory")?);
        Some(UnixListener::bind(runtime.join("return.sock"))?)
    } else { None };
    let mut dismiss_popup = if input_fixture {
        let runtime = std::path::PathBuf::from(env::var_os("XDG_RUNTIME_DIR").ok_or("missing runtime directory")?);
        Some(UnixListener::bind(runtime.join("dismiss.sock"))?)
    } else { None };
    let drag_mode = env::var_os("MANGANESE_DRAG_WITNESS");
    let drag_control = if drag_mode.as_deref() == Some(std::ffi::OsStr::new("positive")) {
        let runtime = std::path::PathBuf::from(env::var_os("XDG_RUNTIME_DIR").ok_or("missing runtime directory")?);
        Some(UnixListener::bind(runtime.join("drag.sock"))?)
    } else { None };
    let mut drag_step = 0;
    let desktop = env::var_os("MANGANESE_PEER_DESKTOP").is_some();
    let mut local_drag = if desktop || drag_mode.as_deref().is_some_and(|mode| mode == "local" || mode == "browser") {
        let runtime = std::path::PathBuf::from(env::var_os("XDG_RUNTIME_DIR").ok_or("missing runtime directory")?);
        let mut peer = local_drag::Peer::bind(&runtime)?;
        if desktop { peer.mapped(); }
        Some(peer)
    } else { None };
    let mut repeat = if env::var_os("MANGANESE_PEER_REPEAT").is_some() {
        let runtime = std::path::PathBuf::from(env::var_os("XDG_RUNTIME_DIR").ok_or("missing runtime directory")?);
        Some(repeat::Peer::bind(&runtime)?)
    } else { None };
    let mut child = Command::new(command).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    let mut input = child.stdout.take().ok_or("missing stdout")?;
    let mut output = child.stdin.take().ok_or("missing stdin")?;
    let mut size: Option<Size> = None;
    let mut frame = Vec::new();
    let mut inject_input = input_fixture && repeat.is_none();
    let mut inject_drag = drag_mode.is_some();
    let mut popup_input = inject_input;
    loop {
        if let Some(peer) = &mut repeat { peer.wait_for_compositor(&input, &mut output)?; }
        if let Some(peer) = &mut local_drag { peer.wait_for_compositor(&input, &mut output)?; }
        let Some(message) = read_compositor(&mut input, size)? else { break };
        let serial = match message {
            CompositorMessage::Ready { size: s } => { size = Some(s); frame = vec![0; s.pixel_len()]; continue; }
            CompositorMessage::Frame { serial, pixels } => { frame = pixels; serial }
            CompositorMessage::Damage { serial, rects } => {
                let s = size.ok_or("damage before ready")?;
                for (r, pixels) in rects {
                    let stride = r.width as usize * 4;
                    for y in 0..r.height as usize {
                        let dest = ((r.y as usize + y) * s.width() as usize + r.x as usize) * 4;
                        frame[dest..dest + stride].copy_from_slice(&pixels[y * stride..(y + 1) * stride]);
                    }
                }
                serial
            }
            CompositorMessage::Cursor { hotspot_x, hotspot_y, width, height, pixels } => {
                if input_fixture && repeat.is_none() {
                    if (hotspot_x, hotspot_y, width, height) != (0, 0, 1, 1) && (hotspot_x, hotspot_y, width, height) != (0, 0, 0, 0) { return Err("unexpected cursor geometry".into()); }
                    fs::write(dir.join("cursor.tmp"), pixels)?;
                    fs::rename(dir.join("cursor.tmp"), dir.join("cursor.rgba"))?;
                }
                continue;
            },
        };
        match write_host(&mut output, &HostMessage::Presented { serial }).and_then(|()| output.flush()) {
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => break,
            result => result?,
        }
        if inject_drag && frame.starts_with(&[42, 43, 44, 255]) {
            write_host(&mut output, &HostMessage::Pointer { source: 1, x: 0, y: 0 })?;
            write_host(&mut output, &HostMessage::Button { source: 1, button: Button::Left, pressed: true })?;
            output.flush()?;
            inject_drag = false;
        }
        if inject_input && frame.chunks_exact(4).any(|pixel| pixel[..3] != [0, 0, 0]) {
            for message in [
                HostMessage::Pointer { source: 1, x: 1, y: 0 },
                HostMessage::Button { source: 1, button: Button::Left, pressed: true },
                HostMessage::Key { source: 1, code: 30, pressed: true },
                HostMessage::Key { source: 1, code: 30, pressed: false },
                HostMessage::Button { source: 1, button: Button::Left, pressed: false },
                HostMessage::Wheel { source: 1, horizontal: 0, vertical: 120 },
                HostMessage::Clipboard { source: 1, text: "peer clipboard".into() },
            ] { write_host(&mut output, &message)?; }
            output.flush()?;
            inject_input = false;
        }
        if popup_input && frame.starts_with(&[20, 21, 22, 255]) {
            for message in [
                HostMessage::Pointer { source: 1, x: 0, y: 0 },
                HostMessage::Button { source: 1, button: Button::Right, pressed: true },
                HostMessage::Button { source: 1, button: Button::Right, pressed: false },
            ] { write_host(&mut output, &message)?; }
            output.flush()?;
            popup_input = false;
        }
        let s = size.ok_or("frame before ready")?;
        if let Some(peer) = &mut local_drag {
            let browser = drag_mode.as_deref() == Some(std::ffi::OsStr::new("browser"));
            let pixel = (384 * s.width() as usize + 256) * 4;
            if (browser && frame.get(pixel..pixel + 3) == Some(&[136, 102, 85])) ||
                (!browser && frame.chunks_exact(4).any(|pixel| pixel[..3] != [0, 0, 0])) { peer.mapped(); }
        }
        if let Some(peer) = &mut repeat {
            if frame.chunks_exact(4).any(|pixel| pixel[..3] != [0, 0, 0]) { peer.mapped(s); }
        }
        let mut rgba = frame.clone();
        for pixel in rgba.chunks_exact_mut(4) { pixel.swap(0, 2); pixel[3] = 255; }
        fs::write(dir.join("frame.tmp"), &rgba)?;
        fs::rename(dir.join("frame.tmp"), dir.join("frame.rgba"))?;
        fs::write(dir.join("frame-size"), format!("{} {}\n", s.width(), s.height()))?;
        if let Some(listener) = drag_control.as_ref() {
            if drag_step == 0 && frame.starts_with(&[42, 43, 44, 255]) {
                let (mut ready, _) = listener.accept()?;
                let mut byte = [0];
                ready.read_exact(&mut byte)?;
                if byte != [1] { return Err("invalid drag motion synchronization".into()); }
                write_host(&mut output, &HostMessage::Pointer { source: 1, x: 1, y: 0 })?;
                output.flush()?;
                drag_step = 1;
            } else if drag_step == 1 && frame.len() >= 8 && frame[4..8] == [50, 51, 52, 255] {
                let runtime = std::path::PathBuf::from(env::var_os("XDG_RUNTIME_DIR").ok_or("missing runtime directory")?);
                UnixStream::connect(runtime.join("icon.sock"))?.write_all(&[1])?;
                let (mut ready, _) = listener.accept()?;
                let mut byte = [0];
                ready.read_exact(&mut byte)?;
                if byte != [2] { return Err("invalid drag drop synchronization".into()); }
                write_host(&mut output, &HostMessage::Button { source: 1, button: Button::Left, pressed: false })?;
                output.flush()?;
                drag_step = 2;
            } else if drag_step == 2 && frame == [42, 43, 44, 255, 42, 43, 44, 255] {
                let runtime = std::path::PathBuf::from(env::var_os("XDG_RUNTIME_DIR").ok_or("missing runtime directory")?);
                UnixStream::connect(runtime.join("icon.sock"))?.write_all(&[2])?;
                drag_step = 3;
            }
        }
        if frame.starts_with(&[20, 21, 22, 255]) {
            if let Some(listener) = dismiss_popup.take() {
                let (mut ready, _) = listener.accept()?;
                let mut byte = [0];
                ready.read_exact(&mut byte)?;
                if byte != [1] { return Err("invalid popup synchronization".into()); }
                for message in [
                    HostMessage::Pointer { source: 1, x: 1, y: 0 },
                    HostMessage::Button { source: 1, button: Button::Left, pressed: true },
                    HostMessage::Button { source: 1, button: Button::Left, pressed: false },
                    HostMessage::Pointer { source: 1, x: 0, y: 0 },
                ] { write_host(&mut output, &message)?; }
                output.flush()?;
            }
        }
        if frame.starts_with(&[9, 8, 7, 255]) {
            if let Some(listener) = return_pointer.take() {
                let (mut ready, _) = listener.accept()?;
                let mut byte = [0];
                ready.read_exact(&mut byte)?;
                if byte != [1] { return Err("invalid pointer synchronization".into()); }
                write_host(&mut output, &HostMessage::Clipboard { source: 1, text: "next clipboard".into() })?;
                write_host(&mut output, &HostMessage::Pointer { source: 1, x: 0, y: 0 })?;
                output.flush()?;
            }
        }
    }
    drop(output);
    let status = child.wait()?;
    if status.success() && repeat.is_some_and(|peer| !peer.finished()) { return Err("repeat fixture ended before release".into()); }
    std::process::exit(status.code().unwrap_or(1));
}
