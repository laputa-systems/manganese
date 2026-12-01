use std::io::{Read, Write};

use cookies::Session;

fn read_exact(reader: &mut impl Read, buffer: &mut [u8]) -> bool {
    let mut filled = 0;
    while filled < buffer.len() {
        match reader.read(&mut buffer[filled..]) {
            Ok(0) => return false,
            Ok(count) => filled += count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return false,
        }
    }
    true
}

fn main() {
    let mut stdin = std::io::stdin().lock();
    let mut stdout = std::io::stdout().lock();
    let mut magic = [0u8; 4];
    if !read_exact(&mut stdin, &mut magic) || &magic != b"MGB1" {
        std::process::exit(1);
    }
    if stdout.write_all(b"MGB1").and_then(|()| stdout.flush()).is_err() {
        std::process::exit(1);
    }
    loop {
        let mut header = [0u8; 4];
        let mut filled = 0;
        while filled < 4 {
            match stdin.read(&mut header[filled..]) {
                Ok(0) => {
                    if filled == 0 {
                        return;
                    }
                    std::process::exit(1);
                }
                Ok(count) => filled += count,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => std::process::exit(1),
            }
        }
        let size = u32::from_be_bytes(header) as usize;
        let mut input = vec![0u8; size];
        if !read_exact(&mut stdin, &mut input) {
            std::process::exit(1);
        }
        let Some(mut session) = Session::try_new() else {
            eprintln!("cookies: cannot create a scratch cookie store");
            std::process::exit(1);
        };
        let output = session.execute(&input);
        let length = (output.len() as u32).to_be_bytes();
        if stdout.write_all(&length).and_then(|()| stdout.write_all(output.as_bytes())).and_then(|()| stdout.flush()).is_err() {
            std::process::exit(1);
        }
    }
}
