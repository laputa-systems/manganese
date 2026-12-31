//! Decode one complete, bounded PNG to straight RGBA.
use png_codec::{BitDepth, ColorType, Decoder, Limits, Transformations};
use std::io::Cursor;

pub(super) fn decode(bytes: &[u8], pixel_count: impl FnOnce(u32, u32) -> Option<usize>) -> Option<(u32, u32, Vec<u8>)> {
    const LIMIT: usize = 16 << 20;
    if bytes.len() > LIMIT { return None; }
    let mut decoder = Decoder::new_with_limits(Cursor::new(bytes), Limits { bytes: LIMIT });
    decoder.set_transformations(Transformations::EXPAND | Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let header = reader.info();
    let (width, height) = (header.width, header.height);
    let pixels = pixel_count(width, height)?;
    if header.animation_control.is_some() || header.frame_control.is_some() { return None; }
    let gray = matches!(header.color_type, ColorType::Grayscale | ColorType::GrayscaleAlpha);
    let mut out = Vec::new();
    out.try_reserve_exact(4 * pixels).ok()?;
    out.resize(4 * pixels, 0);
    let frame = reader.next_frame(&mut out).ok()?;
    reader.finish().ok()?;
    if (frame.width, frame.height, frame.bit_depth) != (width, height, BitDepth::Eight) {
        return None;
    }
    let channels = frame.color_type.samples();
    if channels < 4 {
        // Expand backwards so unread samples stay intact in the same buffer.
        for i in (0..pixels).rev() {
            let rgba = match out[i * channels..][..channels] {
                [y] => [y, y, y, 255],
                [y, a] => [y, y, y, a],
                [r, g, b] => [r, g, b, 255],
                _ => return None,
            };
            out[4 * i..][..4].copy_from_slice(&rgba);
        }
    }
    if let Some(icc) = reader.info().icc_profile.as_deref() {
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
