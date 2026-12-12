use font_match::{FontFace, Slant, Style};
use std::io::{self, Read, Write};

fn reply(input: &[u8]) -> Option<FontFace> {
    let (header, text) = input.split_at_checked(5)?;
    if text.len() > 2048 || !text.iter().all(|byte| (32..=126).contains(byte)) {
        return None;
    }
    let text = str::from_utf8(text).ok()?;
    match *header {
        [0, 0, slant @ 0..=2, high, low] => {
            let slant = [Slant::Upright, Slant::Italic, Slant::Oblique][usize::from(slant)];
            font_match::match_family(text, Style::new(u16::from_be_bytes([high, low]), slant)?)
        }
        [1, a, b, c, d] => font_match::fallback_for_char(char::from_u32(u32::from_be_bytes([a, b, c, d]))?, text),
        _ => None,
    }
}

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
    let mut request = [0; 4096];
    while input.read(&mut header[..1])? != 0 {
        input.read_exact(&mut header[1..])?;
        let length = u32::from_be_bytes(header);
        let request = request.get_mut(..length as usize)
            .ok_or_else(|| io::Error::other("oversize font match request"))?;
        input.read_exact(request)?;
        if let Some(face) = reply(request) {
            let length = 5 + face.file_name().len() as u32;
            output.write_all(&length.to_be_bytes())?;
            output.write_all(&[1])?;
            output.write_all(&face.face_index().to_be_bytes())?;
            output.write_all(face.file_name().as_bytes())?;
        } else {
            output.write_all(&1_u32.to_be_bytes())?;
            output.write_all(&[0])?;
        }
        output.flush()?;
    }
    Ok(())
}
