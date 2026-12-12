use glyph_masks::{MaskFormat, QuarterPixel, SubpixelOffset};
use glyph_outlines::{Face, GlyphId, Hinting, Tag};
use std::io::{self, Read, Write};

const MAX_RECORD: usize = 1 << 20;

fn quarter(value: u8) -> Option<QuarterPixel> {
    match value {
        0 => Some(QuarterPixel::Zero),
        1 => Some(QuarterPixel::OneQuarter),
        2 => Some(QuarterPixel::Half),
        3 => Some(QuarterPixel::ThreeQuarters),
        _ => None,
    }
}

fn record(input: &[u8]) -> Option<Vec<u8>> {
    let (header, trailing) = input.split_at_checked(13)?;
    let format = match header[0] {
        0 => MaskFormat::Monochrome,
        1 => MaskFormat::Grayscale,
        _ => return None,
    };
    let hinting = match (header[1], format) {
        (0, _) => Hinting::None,
        (1..=3, MaskFormat::Monochrome) => Hinting::Monochrome,
        (1, MaskFormat::Grayscale) => Hinting::Light,
        (2..=3, MaskFormat::Grayscale) => Hinting::Normal,
        _ => return None,
    };
    let offset = SubpixelOffset { x: quarter(header[2])?, y: quarter(header[3])? };
    let glyph = GlyphId::from(u16::from_be_bytes(header[4..6].try_into().ok()?));
    let face_index = u16::from_be_bytes(header[6..8].try_into().ok()?);
    let pixels = f32::from_be_bytes(header[8..12].try_into().ok()?);
    if !(1.0..=256.0).contains(&pixels) {
        return None;
    }
    let (coordinates, font) = trailing.split_at_checked(usize::from(header[12]) * 8)?;
    let (coordinates, _) = coordinates.as_chunks::<8>();
    let variations: Vec<_> = coordinates.iter().map(|&[a, b, c, d, v0, v1, v2, v3]| {
        (Tag::new(&[a, b, c, d]), f32::from_be_bytes([v0, v1, v2, v3]))
    }).collect();

    let face = Face::try_new(font, u32::from(face_index)).ok()?;
    let scaler = face.scale(pixels, &variations, hinting).ok()?;
    let mask = glyph_masks::rasterize(&scaler, glyph, format, offset).ok()?;
    let bounds = mask.bounds();
    let mut output = Vec::with_capacity(9 + mask.pixels().len());
    output.push(1);
    output.extend(bounds.left.to_be_bytes());
    output.extend(bounds.top.to_be_bytes());
    output.extend(bounds.width.to_be_bytes());
    output.extend(bounds.height.to_be_bytes());
    output.extend(mask.pixels());
    Some(output)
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
    while input.read(&mut header[..1])? != 0 {
        input.read_exact(&mut header[1..])?;
        let len = u32::from_be_bytes(header) as usize;
        if len > MAX_RECORD {
            return Err(io::Error::other("oversize glyph request"));
        }
        let mut request = vec![0; len];
        input.read_exact(&mut request)?;
        let response = record(&request).unwrap_or_else(|| vec![0]);
        let len = u32::try_from(response.len()).map_err(io::Error::other)?;
        output.write_all(&len.to_be_bytes())?;
        output.write_all(&response)?;
        output.flush()?;
    }
    Ok(())
}
