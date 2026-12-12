use glyph_outlines::{Face, GlyphId, Hinting, Point, Segment, Tag};
use std::io::{self, Read, Write};

const MAX_RECORD: usize = 1 << 20;

fn record(input: &[u8]) -> Option<Vec<u8>> {
    let (header, trailing) = input.split_at_checked(10)?;
    let mode = match header[0] {
        0 => Hinting::None,
        1 => Hinting::Light,
        2 => Hinting::Normal,
        3 => Hinting::Lcd,
        4 => Hinting::VerticalLcd,
        5 => Hinting::Monochrome,
        _ => return None,
    };
    let glyph = GlyphId::from(u16::from_be_bytes(header[1..3].try_into().ok()?));
    let face_index = u16::from_be_bytes(header[3..5].try_into().ok()?);
    let pixels = f32::from_be_bytes(header[5..9].try_into().ok()?);
    if !(1.0..=256.0).contains(&pixels) {
        return None;
    }
    let (coordinates, font) = trailing.split_at_checked(usize::from(header[9]) * 8)?;
    let (coordinates, _) = coordinates.as_chunks::<8>();
    let variations: Vec<_> = coordinates.iter().map(|&[a, b, c, d, v0, v1, v2, v3]| {
        (Tag::new(&[a, b, c, d]), f32::from_be_bytes([v0, v1, v2, v3]))
    }).collect();
    let face = Face::try_new(font, u32::from(face_index)).ok()?;
    let scaler = face.scale(pixels, &variations, mode).ok()?;
    let outline = scaler.outline(glyph).ok()?;
    let metrics = scaler.metrics();

    let mut output = vec![1, u8::from(outline.has_overlaps), u8::from(outline.adjusted_advance.is_some())];
    for value in [
        scaler.linear_advance(glyph).unwrap_or_default(),
        outline.adjusted_advance.unwrap_or_default(),
        metrics.ascent,
        metrics.descent,
        metrics.leading,
    ] {
        output.extend(value.to_be_bytes());
    }
    for segment in outline.segments {
        match segment {
            Segment::Move(end) => append(&mut output, 0, &[end]),
            Segment::Line(end) => append(&mut output, 1, &[end]),
            Segment::Quad(control, end) => append(&mut output, 2, &[control, end]),
            Segment::Cubic(first, second, end) => append(&mut output, 4, &[first, second, end]),
            Segment::Close => append(&mut output, 5, &[]),
        }
    }
    Some(output)
}

fn append(output: &mut Vec<u8>, verb: u8, points: &[Point]) {
    output.push(verb);
    for point in points {
        output.extend(point.x.to_be_bytes());
        output.extend(point.y.to_be_bytes());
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
