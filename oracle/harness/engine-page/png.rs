//! Single-frame PNGs for the embedded software renderer.
use std::os::fd::IntoRawFd;

use img_png::{ColorType, Decoder, Event};

const MAX_INPUT: usize = 4 << 20;
const MAX_PIXELS: usize = 2 << 20;

fn rgba(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut decoder = Decoder::new(16 << 20);
    decoder.push(bytes).ok()?;
    decoder.finish();
    let Event::Header(header) = decoder.next_event().ok()? else { return None; };
    let (width, height) = (header.width, header.height);
    let pixels = (width as usize).checked_mul(height as usize)?;
    if pixels == 0 || pixels > MAX_PIXELS || width.max(height) > 8192
        || header.interlaced || header.animation_control.is_some() || header.frame_control.is_some()
        || header.icc_profile.is_some() {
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
    Some((width, height, out))
}

pub(super) unsafe extern "C" fn decode(data: *const u8, size: usize, width: *mut u32, height: *mut u32) -> i32 {
    if data.is_null() || width.is_null() || height.is_null() || size == 0 || size > MAX_INPUT { return -1; }
    // SAFETY: lb_local_image lends a complete immutable span for this call.
    let bytes = unsafe { std::slice::from_raw_parts(data, size) };
    let Some((w, h, pixels)) = rgba(bytes) else { return -1; };
    let Ok(file) = super::packet::image_pixels(&pixels) else { return -1; };
    // SAFETY: the caller provides separate writable outputs and adopts the returned descriptor.
    unsafe {
        width.write(w);
        height.write(h);
    }
    file.into_raw_fd()
}

#[cfg(test)]
mod tests {
    use super::*;
    use img_png::BitDepth;

    #[test]
    fn samples_and_transparency_survive_expansion() {
        for (color, samples, expected) in [
            (ColorType::Grayscale, &[56][..], [56, 56, 56, 255]),
            (ColorType::GrayscaleAlpha, &[77, 31], [77, 77, 77, 31]),
            (ColorType::Rgb, &[12, 23, 45], [12, 23, 45, 255]),
            (ColorType::Rgba, &[5, 6, 7, 19], [5, 6, 7, 19]),
        ] {
            let encoded = img_png::encode(1, 1, color, BitDepth::Eight, samples, img_png::Compression::Low).unwrap();
            assert_eq!(rgba(&encoded), Some((1, 1, expected.to_vec())));
            assert!(rgba(&encoded[..encoded.len() - 3]).is_none());
        }
    }

    #[test]
    fn packed_samples_and_high_bytes_are_expanded_by_the_decoder() {
        for (depth, samples) in [
            (BitDepth::One, &[0x40][..]),
            (BitDepth::Two, &[0x30]),
            (BitDepth::Four, &[0x0f]),
            (BitDepth::Sixteen, &[0, 239, 255, 3]),
        ] {
            let data = img_png::encode(2, 1, ColorType::Grayscale, depth, samples, img_png::Compression::Low).unwrap();
            assert_eq!(rgba(&data), Some((2, 1, vec![0, 0, 0, 255, 255, 255, 255, 255])));
        }
    }

    #[test]
    fn bounds_include_large_flat_frames() {
        let pixels = vec![180; 96 * 96 * 4];
        let encoded = img_png::encode(96, 96, ColorType::Rgba, BitDepth::Eight, &pixels, img_png::Compression::Low).unwrap();
        assert_eq!(rgba(&encoded), Some((96, 96, pixels)));
        let wide = img_png::encode(8193, 1, ColorType::Grayscale, BitDepth::Eight, &[0; 8193], img_png::Compression::Low).unwrap();
        assert!(rgba(&wide).is_none());
    }
}
