use std::env;
use std::error::Error;
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use ozone_wayland::{Event, Window};

fn main() -> Result<(), Box<dyn Error>> {
    let runtime = PathBuf::from(env::var_os("XDG_RUNTIME_DIR").ok_or("missing runtime directory")?);
    let socket = runtime.join(env::var_os("WAYLAND_DISPLAY").ok_or("missing display")?);
    let mut window = Window::connect(UnixStream::connect(socket)?)?;
    let names: Vec<_> = window.globals().iter().map(|global| global.interface.as_str()).collect();
    for name in ["wl_compositor", "wl_shm", "wl_output", "wl_seat", "wl_data_device_manager", "xdg_wm_base"] {
        if !names.contains(&name) { return Err(format!("missing global {name}").into()); }
    }
    let (width, height) = loop {
        if let Event::Configure { width, height } = window.next_event()? { break (width, height); }
    };
    if (width, height) != (2, 1) { return Err(format!("unexpected size {width}x{height}").into()); }
    let mut file = OpenOptions::new().read(true).write(true).create_new(true).open(runtime.join("pixels"))?;
    file.write_all(&[3, 2, 1, 255, 6, 5, 4, 255])?;
    window.submit(7, &file, width, height)?;
    let mut released = false;
    let mut frame = false;
    while !released || !frame {
        match window.next_event()? {
            Event::Released { id: 7 } => released = true,
            Event::Frame { .. } => frame = true,
            Event::Close => return Err("unexpected close".into()),
            _ => {}
        }
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !runtime.join("observed").exists() {
        if std::time::Instant::now() >= deadline { return Err("frame was not observed".into()); }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    Ok(())
}
