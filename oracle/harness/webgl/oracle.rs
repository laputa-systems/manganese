#![forbid(unsafe_code)]

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;

fn main() -> io::Result<()> {
    let path = std::env::var_os("WEBGL_SOCKET").ok_or_else(|| io::Error::other("run through browser.py"))?;
    let mut browser = UnixStream::connect(path)?;
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut word = [0; 4];
    input.read_exact(&mut word)?;
    if &word != b"MGB1" {
        return Err(io::Error::other("invalid MGB1 header"));
    }
    output.write_all(&word)?;
    output.flush()?;
    while input.read(&mut word[..1])? != 0 {
        input.read_exact(&mut word[1..])?;
        let size = u32::from_be_bytes(word);
        if size > 512 {
            return Err(io::Error::other("oversize WebGL request"));
        }
        let mut bytes = vec![0; size as usize];
        input.read_exact(&mut bytes)?;
        let limit = match bytes.first() { Some(&252) => 65536, Some(&251) => 1027, _ => 1025 };
        browser.write_all(&word)?;
        browser.write_all(&bytes)?;
        browser.read_exact(&mut word)?;
        let size = u32::from_be_bytes(word);
        if size > limit {
            return Err(io::Error::other("oversize WebGL result"));
        }
        bytes.resize(size as usize, 0);
        browser.read_exact(&mut bytes)?;
        output.write_all(&word)?;
        output.write_all(&bytes)?;
        output.flush()?;
    }
    Ok(())
}
