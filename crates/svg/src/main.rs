mod worker;
use std::io::{self, Read, Write};

fn main() -> io::Result<()> {
    let mut args = std::env::args_os().skip(1);
    if let Some(arg) = args.next() {
        if arg == "--render" && args.next().is_none() {
            return worker::run();
        }
        return Err(io::Error::other("expected an MGB1 stream or --render"));
    }
    let worker = std::env::current_exe()?;
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut header = [0; 4];
    input.read_exact(&mut header)?;
    if &header != b"MGB1" {
        return Err(io::Error::other("invalid MGB1 header"));
    }
    output.write_all(&header)?;
    output.flush()?;
    while input.read(&mut header[..1])? != 0 {
        input.read_exact(&mut header[1..])?;
        let length = u32::from_be_bytes(header) as usize;
        if length > svg::MAX_INPUT {
            return Err(io::Error::other("oversize svg request"));
        }
        let mut request = vec![0; length];
        input.read_exact(&mut request)?;
        let bytes = match svg::render(&worker, &request) {
            Ok(image) => {
                let mut bytes = Vec::with_capacity(image.premultiplied_rgba.len() + 1);
                bytes.push(1);
                bytes.extend(image.premultiplied_rgba);
                bytes
            }
            Err(e) if e.kind() == io::ErrorKind::InvalidData => vec![0],
            Err(e) => return Err(e),
        };
        output.write_all(&(bytes.len() as u32).to_be_bytes())?;
        output.write_all(&bytes)?;
        output.flush()?;
    }
    Ok(())
}
