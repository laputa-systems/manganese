use font_sanitize::{MAX_FONT_BYTES, sanitize_face};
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
        if length > MAX_FONT_BYTES + 5 {
            return Err(io::Error::other("oversize font request"));
        }
        let mut record = vec![0; length];
        input.read_exact(&mut record)?;
        let (accepted, font) = match record.split_first_chunk::<5>() {
            Some((&[mode @ (0 | 1), a, b, c, d], data)) => {
                let index = u32::from_be_bytes([a, b, c, d]);
                match sanitize_face(data, index) {
                    Ok(font) if mode == 1 => (1, font),
                    Ok(_) => (1, Vec::new()),
                    Err(_) => (0, Vec::new()),
                }
            }
            _ => (0, Vec::new()),
        };
        let size = u32::try_from(1 + font.len()).map_err(io::Error::other)?;
        output.write_all(&size.to_be_bytes())?;
        output.write_all(&[accepted])?;
        output.write_all(&font)?;
        output.flush()?;
    }
    Ok(())
}
