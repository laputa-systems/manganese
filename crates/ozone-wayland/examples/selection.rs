//! Read the selection from the private Tinyland fixture after mapping a second client.
use std::env;
use std::error::Error;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use ozone_wayland::{Event, Window};

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    let runtime = PathBuf::from(args.next().ok_or("expected a private Tinyland directory")?);
    if args.next().is_some() { return Err("expected one directory".into()); }
    let mut window = Window::connect(UnixStream::connect(runtime.join("wayland-test"))?)?;
    while !matches!(window.next_event()?, Event::Configure { .. }) {}
    let path = runtime.join("selection-pixel");
    let mut pixel = File::options().create_new(true).read(true).write(true).open(&path)?;
    fs::remove_file(path)?;
    pixel.write_all(&[0, 0, 0, 255])?;
    window.submit(1, &pixel, 1, 1)?;
    loop {
        if let Event::Selection { offer: Some(token), .. } = window.next_event()? {
            let (input, output) = io::pipe()?;
            window.receive_selection(token, "text/plain;charset=utf-8", &File::from(std::os::fd::OwnedFd::from(output)))?;
            io::copy(&mut input.take(4097), &mut io::stdout())?;
            return Ok(());
        }
    }
}
