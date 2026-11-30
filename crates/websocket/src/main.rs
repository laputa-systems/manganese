use std::io::{self, Read, Write};

fn read_exact(input: &mut impl Read, size: usize) -> io::Result<Option<Vec<u8>>> {
    let mut buf = vec![0; size];
    let mut filled = 0;
    while filled < size {
        match input.read(&mut buf[filled..])? {
            0 if filled == 0 => return Ok(None),
            0 => return Err(io::ErrorKind::UnexpectedEof.into()),
            n => filled += n,
        }
    }
    Ok(Some(buf))
}

fn main() -> io::Result<()> {
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout().lock();
    if read_exact(&mut stdin, 4)?.as_deref() != Some(b"MGB1") {
        return Err(io::Error::other("missing MGB1 preamble"));
    }
    stdout.write_all(b"MGB1")?;
    stdout.flush()?;
    while let Some(length) = read_exact(&mut stdin, 4)? {
        let length = u32::from_be_bytes([length[0], length[1], length[2], length[3]]) as usize;
        let input = read_exact(&mut stdin, length)?.ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))?;
        let output = websocket::execute(&input);
        stdout.write_all(&(output.len() as u32).to_be_bytes())?;
        stdout.write_all(&output)?;
        stdout.flush()?;
    }
    Ok(())
}
