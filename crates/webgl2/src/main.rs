#![forbid(unsafe_code)]

use std::io::{self, Read, Write};

fn main() -> io::Result<()> {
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
        if length > webgl2::MAX_RECORD {
            return Err(io::Error::other("oversize webgl2 request"));
        }
        let mut request = vec![0; length];
        input.read_exact(&mut request)?;
        let response = webgl2::render(&request).unwrap_or_else(|| vec![0]);
        let length = u32::try_from(response.len()).map_err(io::Error::other)?;
        output.write_all(&length.to_be_bytes())?;
        output.write_all(&response)?;
        output.flush()?;
    }
    Ok(())
}
