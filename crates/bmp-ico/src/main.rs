use std::io::{self, Read, Write};

use bmp_ico::{Decoder, Format, Limits, Reception};

const LIMITS: Limits = Limits { input_bytes: 1 << 20, frame_pixels: 1 << 20, frames: 64 };

fn decode(input: &[u8]) -> Option<Vec<u8>> {
    let format = match *input.first()? {
        0 => Format::Bmp,
        1 => Format::IcoOrCur,
        _ => return None,
    };
    let count = *input.get(1)? as usize;
    if !(1..=16).contains(&count) {
        return None;
    }
    let (offsets, data) = input.get(2..)?.split_at_checked(count * 4)?;
    let mut decoder = Decoder::new(format, LIMITS);
    let mut output = Vec::new();
    let mut prev = 0;
    for (index, &offset) in offsets.as_chunks::<4>().0.iter().enumerate() {
        let end = u32::from_be_bytes(offset) as usize;
        let reception = if index + 1 == count { Reception::Complete } else { Reception::More };
        let progress = decoder.feed(data.get(prev..end)?, reception).ok()?;
        let (w, h) = progress.size.map_or((0, 0), |size| (size.width, size.height));
        let (x, y) = progress.hotspot.map_or((u32::MAX, u32::MAX), |(x, y)| (u32::from(x), u32::from(y)));
        for number in [u32::from(progress.failed), w, h, progress.frame_count as u32, x, y, progress.frames.len() as u32] {
            output.extend_from_slice(&number.to_be_bytes());
        }
        for frame in progress.frames {
            output.extend_from_slice(&frame.size.width.to_be_bytes());
            output.extend_from_slice(&frame.size.height.to_be_bytes());
            output.extend_from_slice(&frame.bgra);
        }
        prev = end;
    }
    (prev == data.len()).then_some(output)
}

fn main() -> io::Result<()> {
    let (mut input, mut output) = (io::stdin().lock(), io::stdout().lock());
    let mut header = [0; 4];
    input.read_exact(&mut header)?;
    if &header != b"MGB1" {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    output.write_all(&header)?;
    output.flush()?;
    while input.read(&mut header[..1])? == 1 {
        input.read_exact(&mut header[1..])?;
        let size = u32::from_be_bytes(header) as usize;
        if size > LIMITS.input_bytes {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        let mut request = vec![0; size];
        input.read_exact(&mut request)?;
        let result = decode(&request).unwrap_or_default();
        output.write_all(&(result.len() as u32).to_be_bytes())?;
        output.write_all(&result)?;
        output.flush()?;
    }
    Ok(())
}
