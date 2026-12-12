#![forbid(unsafe_code)]

use std::io::{self, Read, Write};

use color::{AlphaFormat, PixelFormat, PixelLayout, Profile, RenderingIntent, Transform};

const MAX_RECORD: usize = 1 << 20;

fn layout(format: u8, alpha: u8) -> Option<PixelLayout> {
    let format = match format {
        0 => PixelFormat::Rgba8,
        1 => PixelFormat::Bgra8,
        2 => PixelFormat::Rgb8,
        3 => PixelFormat::Bgr8,
        4 => PixelFormat::Gray8,
        5 => PixelFormat::GrayAlpha8,
        6 => PixelFormat::Rgb16Le,
        7 => PixelFormat::Rgba16Le,
        8 => PixelFormat::Rgb16Be,
        9 => PixelFormat::Rgba16Be,
        10 => PixelFormat::RgbF32Le,
        11 => PixelFormat::RgbaF32Le,
        _ => return None,
    };
    let alpha = match alpha {
        0 => AlphaFormat::Opaque,
        1 => AlphaFormat::Unpremultiplied,
        2 => AlphaFormat::Premultiplied,
        _ => return None,
    };
    Some(PixelLayout { format, alpha })
}

fn convert(request: &[u8]) -> Option<Vec<u8>> {
    static SRGB: Profile<'static> = Profile::SRGB;
    let (header, tail) = request.split_at_checked(13)?;
    let src = layout(header[0], header[2])?;
    let dst = layout(header[1], header[3])?;
    let intent = match header[4] {
        0 => None,
        1 => Some(RenderingIntent::Perceptual),
        2 => Some(RenderingIntent::RelativeColorimetric),
        3 => Some(RenderingIntent::Saturation),
        _ => return None,
    };
    let source_size = u32::from_be_bytes(*header[5..].first_chunk()?) as usize;
    let destination_size = u32::from_be_bytes(*header[9..].first_chunk()?) as usize;
    let (source, tail) = tail.split_at_checked(source_size)?;
    let (destination, pixels) = tail.split_at_checked(destination_size)?;

    let parse = |bytes| match intent.as_ref() {
        Some(intent) => Profile::parse_with_intents(bytes, std::slice::from_ref(intent)),
        None => Profile::parse(bytes),
    };
    let source_profile = if source.is_empty() { None } else { Some(parse(source).ok()?) };
    let destination_profile = if destination.is_empty() { None } else { Some(parse(destination).ok()?) };
    let transform = Transform::new(src, source_profile.as_ref().unwrap_or(&SRGB),
        dst, destination_profile.as_ref().unwrap_or(&SRGB)).ok()?;
    let count = pixels.len() / src.format.bytes_per_pixel();
    let output_size = count.checked_mul(dst.format.bytes_per_pixel())?;
    if output_size >= MAX_RECORD {
        return None;
    }
    let mut output = vec![1; output_size + 1];
    transform.convert(pixels, &mut output[1..]).ok()?;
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
        let length = u32::from_be_bytes(header) as usize;
        if length > MAX_RECORD {
            return Err(io::Error::other("oversize color request"));
        }
        let mut request = vec![0; length];
        input.read_exact(&mut request)?;
        let response = convert(&request).unwrap_or_else(|| vec![0]);
        let length = u32::try_from(response.len()).map_err(io::Error::other)?;
        output.write_all(&length.to_be_bytes())?;
        output.write_all(&response)?;
        output.flush()?;
    }
    Ok(())
}
