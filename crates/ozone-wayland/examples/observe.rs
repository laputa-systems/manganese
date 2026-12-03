use std::error::Error;
use std::fs;
use std::io::Write;
use std::mem::MaybeUninit;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use rustix::fs::inotify::{self, CreateFlags, Reader, WatchFlags};

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args_os().skip(1);
    let output = PathBuf::from(args.next().ok_or("missing output directory")?);
    let runtime = PathBuf::from(args.next().ok_or("missing runtime directory")?);
    let watch = inotify::init(CreateFlags::empty())?;
    inotify::add_watch(&watch, &output, WatchFlags::MOVED_TO)?;
    let mut buffer = [MaybeUninit::uninit(); 1024];
    let mut reader = Reader::new(watch, &mut buffer);
    for expected in [[1, 2, 3, 255, 4, 5, 6, 255], [7, 8, 9, 255, 0, 0, 0, 255]] {
        loop {
            match fs::read(output.join("frame.rgba")) {
                Ok(frame) if frame == expected => break,
                Ok(_) => {},
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {},
                Err(error) => return Err(error.into()),
            }
            reader.next()?;
        }
        UnixStream::connect(runtime.join("ack.sock"))?.write_all(&[1])?;
    }
    loop {
        match fs::read(output.join("cursor.rgba")) {
            Ok(cursor) if cursor == [13, 14, 15, 255] => break,
            Ok(_) => return Err("unexpected cursor pixels".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {},
            Err(error) => return Err(error.into()),
        }
        reader.next()?;
    }
    UnixStream::connect(runtime.join("ack.sock"))?.write_all(&[1])?;
    loop {
        if fs::read(output.join("cursor.rgba"))?.is_empty() { break; }
        reader.next()?;
    }
    UnixStream::connect(runtime.join("ack.sock"))?.write_all(&[1])?;
    for expected in [[22, 21, 20, 255, 0, 0, 0, 255], [7, 8, 9, 255, 0, 0, 0, 255], [33, 32, 31, 255, 0, 0, 0, 255], [7, 8, 9, 255, 0, 0, 0, 255]] {
        loop {
            if fs::read(output.join("frame.rgba"))? == expected { break; }
            reader.next()?;
        }
        UnixStream::connect(runtime.join("ack.sock"))?.write_all(&[1])?;
    }
    Ok(())
}


