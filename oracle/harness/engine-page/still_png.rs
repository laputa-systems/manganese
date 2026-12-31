//! Decode one complete, bounded PNG to straight RGBA.
use img_png::{ColorType, Decoder, Event};

pub(super) fn decode(bytes: &[u8], pixel_count: impl FnOnce(u32, u32) -> Option<usize>) -> Option<(u32, u32, Vec<u8>)> {
    let mut decoder = Decoder::new(16 << 20);
    decoder.push(bytes).ok()?;
    decoder.finish();
    let Event::Header(header) = decoder.next_event().ok()? else { return None; };
    let (width, height) = (header.width, header.height);
    let pixels = pixel_count(width, height)?;
    if header.interlaced || header.animation_control.is_some() || header.frame_control.is_some() {
        return None;
    }
    let gray = matches!(header.color_type, ColorType::Grayscale | ColorType::GrayscaleAlpha);
    let alpha = header.trns.is_some() || matches!(header.color_type, ColorType::Rgba | ColorType::GrayscaleAlpha);
    let channels = if gray { 1 } else { 3 } + usize::from(alpha);
    let mut out = Vec::new();
    out.try_reserve_exact(4 * pixels).ok()?;
    for _ in 0..height {
        let Event::Row { data, .. } = decoder.next_event().ok()? else { return None; };
        if data.len() != width as usize * channels { return None; }
        for pixel in data.chunks_exact(channels) {
            match *pixel {
                [y] => out.extend_from_slice(&[y, y, y, 255]),
                [y, a] => out.extend_from_slice(&[y, y, y, a]),
                [r, g, b] => out.extend_from_slice(&[r, g, b, 255]),
                [r, g, b, a] => out.extend_from_slice(&[r, g, b, a]),
                _ => return None,
            }
        }
    }
    if !matches!(decoder.next_event().ok()?, Event::FrameEnd)
        || !matches!(decoder.next_event().ok()?, Event::Complete) {
        return None;
    }
    if let Some(icc) = header.icc_profile.as_deref() {
        to_srgb(icc, gray, &mut out)?;
    }
    Some((width, height, out))
}

fn to_srgb(icc: &[u8], gray: bool, pixels: &mut [u8]) -> Option<()> {
    use color::{AlphaFormat, PixelFormat, PixelLayout, Profile, Transform};

    // PNG requires a grayscale profile for grayscale samples and RGB otherwise.
    let expected = if gray { b"GRAY" } else { b"RGB " };
    if icc.get(16..20)? != expected { return None; }
    let source = Profile::parse(icc).ok()?;
    let layout = PixelLayout { format: PixelFormat::Rgba8, alpha: AlphaFormat::Unpremultiplied };
    Transform::new(layout, &source, layout, &Profile::SRGB).ok()?.convert_in_place(pixels).ok()
}

#[test]
fn linear_gray_profile_requires_gray_samples_and_preserves_alpha() {
    let mut icc = [0u8; 156];
    icc[..4].copy_from_slice(&156u32.to_be_bytes());
    icc[8] = 4;
    icc[16..24].copy_from_slice(b"GRAYXYZ ");
    icc[36..40].copy_from_slice(b"acsp");
    // D50 illuminant and one identity tone curve.
    icc[68..80].copy_from_slice(b"\0\0\xf6\xd6\0\x01\0\0\0\0\xd3\x2d");
    icc[128..148].copy_from_slice(b"\0\0\0\x01kTRC\0\0\0\x90\0\0\0\x0ccurv");
    let mut pixel = [128, 128, 128, 76];
    assert!(to_srgb(&icc, false, &mut pixel).is_none());
    assert!(to_srgb(&icc[..144], true, &mut pixel).is_none());
    assert_eq!(pixel, [128, 128, 128, 76]);
    to_srgb(&icc, true, &mut pixel).unwrap();
    assert_eq!(pixel, [188, 188, 188, 76]);
}
