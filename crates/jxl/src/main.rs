use std::io::{self, Read, Write};

fn reply(data: &[u8]) -> Vec<u8> {
    let Ok(image) = mn_jxl::decode(data) else { return Vec::new() };
    let mut out = Vec::new();
    for n in [image.width as u32, image.height as u32, image.orientation, image.loops,
              u32::from(image.alpha), image.icc.len() as u32] {
        out.extend(n.to_be_bytes());
    }
    out.extend(&image.icc);
    for frame in &image.frames {
        out.extend(u32::from(frame.partial).to_be_bytes());
        out.extend(frame.duration_us.to_be_bytes());
        out.extend_from_slice(&frame.rgba);
        match image.srgb(frame) {
            Ok(pixels) => {
                out.extend(1u32.to_be_bytes());
                out.extend(pixels);
            }
            Err(_) => out.extend(0u32.to_be_bytes()),
        }
    }
    out
}

fn main() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut word = [0; 4];
    input.read_exact(&mut word)?;
    if &word != b"MGB1" {
        return Err(io::ErrorKind::InvalidData.into());
    }
    output.write_all(&word)?;
    output.flush()?;
    while input.read(&mut word[..1])? != 0 {
        input.read_exact(&mut word[1..])?;
        let len = u32::from_be_bytes(word) as usize;
        if len > 1 << 24 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut data = vec![0; len];
        input.read_exact(&mut data)?;
        let result = reply(&data);
        output.write_all(&(result.len() as u32).to_be_bytes())?;
        output.write_all(&result)?;
        output.flush()?;
    }
    Ok(())
}
