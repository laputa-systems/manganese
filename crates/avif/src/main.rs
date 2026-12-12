#![forbid(unsafe_code)]

use std::{io::{self, Read, Write}, sync::atomic::AtomicBool};

fn decode(input: &[u8]) -> Option<Vec<u8>> {
    let image = avif::decode(input, &AtomicBool::new(false)).ok()?;
    let layout = match image.chroma {
        avif::Chroma::I444 => 1,
        avif::Chroma::I422 => 2,
        avif::Chroma::I420 => 3,
        avif::Chroma::Monochrome => 4,
    };
    let mut output = Vec::new();
    let mut word = |value: u32| output.extend_from_slice(&value.to_be_bytes());
    for value in [
        image.width, image.height, image.depth, layout, u32::from(image.cicp.primaries),
        u32::from(image.cicp.transfer), u32::from(image.cicp.matrix), u32::from(image.cicp.full_range),
        image.rotation_ccw.map_or(u32::MAX, u32::from),
        image.mirror_axis.map_or(u32::MAX, u32::from),
        image.alpha.as_ref().map_or(0, |alpha| 1 + u32::from(alpha.premultiplied)),
        u32::from(image.aperture.is_some()),
    ] {
        word(value);
    }
    if let Some(aperture) = image.aperture {
        for value in [
            aperture.width.0, aperture.width.1, aperture.height.0, aperture.height.1,
            aperture.horizontal_offset.0 as u32, aperture.horizontal_offset.1,
            aperture.vertical_offset.0 as u32, aperture.vertical_offset.1,
        ] {
            word(value);
        }
    }
    let icc = image.icc.unwrap_or_default();
    word(icc.len() as u32);
    output.extend_from_slice(&icc);
    for plane in image.planes {
        output.extend_from_slice(&plane);
    }
    if let Some(alpha) = image.alpha {
        output.extend_from_slice(&alpha.samples);
    }
    Some(output)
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
        if size > 1 << 20 {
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
