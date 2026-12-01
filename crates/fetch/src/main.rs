use std::io::{self, Read, Write};
use std::process::ExitCode;

use fetch::session::Session;
use fetch::wire;

fn read_exact(reader: &mut impl Read, buffer: &mut [u8]) -> bool {
    let mut filled = 0;
    while filled < buffer.len() {
        match reader.read(&mut buffer[filled..]) {
            Ok(0) => return false,
            Ok(count) => filled += count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return false,
        }
    }
    true
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

fn run() -> io::Result<()> {
    let mut stdin = std::io::stdin().lock();
    let mut stdout = std::io::stdout().lock();
    let mut magic = [0u8; 4];
    if !read_exact(&mut stdin, &mut magic) || &magic != b"MGB1" {
        return Err(io::Error::other("the peer did not start with MGB1"));
    }
    stdout.write_all(b"MGB1")?;
    stdout.flush()?;
    loop {
        let mut header = [0u8; 4];
        let mut filled = 0;
        while filled < 4 {
            match stdin.read(&mut header[filled..]) {
                Ok(0) => {
                    return if filled == 0 { Ok(()) } else { Err(io::Error::other("truncated length header")) };
                }
                Ok(count) => filled += count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        let size = u32::from_be_bytes(header) as usize;
        let mut input = vec![0u8; size];
        if !read_exact(&mut stdin, &mut input) {
            return Err(io::Error::other("truncated record"));
        }
        let output = match wire::decode(&input) {
            Some(ops) => Session::new().execute(ops),
            None => "invalid record\n".to_owned(),
        };
        stdout.write_all(&(output.len() as u32).to_be_bytes())?;
        stdout.write_all(output.as_bytes())?;
        stdout.flush()?;
    }
}
