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
        if length > 128 * 1024 {
            return Err(io::Error::other("oversize compositor request"));
        }
        let mut request = vec![0; length];
        input.read_exact(&mut request)?;
        let response = std::str::from_utf8(&request).ok()
            .and_then(|text| compositor::render_request(text).ok());
        let mut bytes = vec![u8::from(response.is_some())];
        if let Some(pixels) = response {
            bytes.extend(pixels);
        }
        output.write_all(&(bytes.len() as u32).to_be_bytes())?;
        output.write_all(&bytes)?;
        output.flush()?;
    }
    Ok(())
}
