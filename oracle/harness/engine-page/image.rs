//! Single-frame images for the embedded software renderer.
use crate::network::ImageFormat;
use std::os::fd::IntoRawFd;

use img_png::{ColorType, Decoder, Event};

const MAX_INPUT: usize = 4 << 20;
const MAX_PIXELS: usize = 2 << 20;

pub(super) fn pixel_count(width: u32, height: u32) -> Option<usize> {
    let pixels = (width as usize).checked_mul(height as usize)?;
    (pixels != 0 && pixels <= MAX_PIXELS && width.max(height) <= 8192).then_some(pixels)
}

fn rgba(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    match ImageFormat::detect(bytes)? {
        ImageFormat::Jpeg => return super::jpeg::rgba(bytes),
        ImageFormat::Webp => return super::webp::rgba(bytes),
        ImageFormat::Gif => {
            let decoder = img_gif::Decoder::new(bytes).ok()?;
            let (width, height) = (decoder.width, decoder.height);
            let mut pixels = vec![0; pixel_count(width, height)? * 4];
            let status = decoder.decode_frame(bytes, 0, &mut pixels, width as usize * 4, img_gif::Blend::Src);
            if status != img_gif::Status::Complete { return None; }
            for pixel in pixels.chunks_exact_mut(4) { pixel.swap(0, 2); }
            return Some((width, height, pixels));
        }
        ImageFormat::Bmp => return bitmap(bytes, bmp_ico::Format::Bmp),
        ImageFormat::Icon => return bitmap(bytes, bmp_ico::Format::IcoOrCur),
        ImageFormat::Jxl => {
            let image = mn_jxl::decode(bytes).ok()?;
            let (width, height) = (u32::try_from(image.width).ok()?, u32::try_from(image.height).ok()?);
            let count = pixel_count(width, height)?;
            let [frame] = image.frames.as_slice() else { return None; };
            if frame.partial || frame.rgba.len() != count * 4 { return None; }
            return Some((width, height, image.srgb(frame).ok()?));
        }
        ImageFormat::Svg => {
            let image = svg::raster(std::str::from_utf8(bytes).ok()?, MAX_PIXELS)?;
            let mut pixels = image.premultiplied_rgba;
            unpremultiply(&mut pixels);
            return Some((image.width, image.height, pixels));
        }
        ImageFormat::Png => {}
    }
    let mut decoder = Decoder::new(16 << 20);
    decoder.push(bytes).ok()?;
    decoder.finish();
    let Event::Header(header) = decoder.next_event().ok()? else { return None; };
    let (width, height) = (header.width, header.height);
    let pixels = pixel_count(width, height)?;
    if header.interlaced || header.animation_control.is_some() || header.frame_control.is_some()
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

fn bitmap(bytes: &[u8], format: bmp_ico::Format) -> Option<(u32, u32, Vec<u8>)> {
    let limits = bmp_ico::Limits { input_bytes: MAX_INPUT, frame_pixels: MAX_PIXELS as u64, frames: 1 };
    let mut decoder = bmp_ico::Decoder::new(format, limits);
    let status = decoder.feed(bytes, bmp_ico::Reception::Complete).ok()?;
    if status.failed { return None; }
    let [frame] = status.frames else { return None; };
    let bmp_ico::Size { width, height } = frame.size;
    if frame.bgra.len() != pixel_count(width, height)? * 4 { return None; }
    let mut pixels = frame.bgra.clone();
    for pixel in pixels.chunks_exact_mut(4) { pixel.swap(0, 2); }
    unpremultiply(&mut pixels);
    Some((width, height, pixels))
}

fn unpremultiply(pixels: &mut [u8]) {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let [r, g, b, a] = *pixel;
        *pixel = [super::webp::straight(r, a), super::webp::straight(g, a), super::webp::straight(b, a), a];
    }
}

/// Decode one still image. Return -1 without changing the outputs on failure.
///
/// # Safety
///
/// Supply a readable, immutable `size`-byte span and two separate, aligned
/// writable outputs outside that span for this call. On success the caller
/// owns the descriptor. The writable pixel file stays in this renderer.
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

pub(super) extern "C" fn blank(size: usize) -> i32 {
    if size == 0 || size > MAX_PIXELS * 4 || !size.is_multiple_of(4) { return -1; }
    super::packet::canvas_pixels(size).map_or(-1, IntoRawFd::into_raw_fd)
}

#[cfg(test)]
mod tests {
    use super::*;
    use img_png::BitDepth;

    /// # Safety
    /// Every nonnegative descriptor must be open and transferred to this call exactly once.
    unsafe fn private_pixels(fd: i32, size: usize) -> std::fs::File {
        use rustix::fs::{SealFlags, fcntl_get_seals};
        use std::fs::File;
        use std::os::fd::FromRawFd;
        use std::os::unix::fs::FileExt;

        assert!(fd >= 0);
        // SAFETY: The caller relinquished the sole ownership of this nonnegative descriptor.
        let file = unsafe { File::from_raw_fd(fd) };
        let seals = fcntl_get_seals(&file).unwrap();
        assert!(seals.contains(SealFlags::SEAL | SealFlags::EXEC | SealFlags::GROW | SealFlags::SHRINK));
        assert!(!seals.contains(SealFlags::WRITE));
        assert_eq!(file.metadata().unwrap().len(), size as u64);
        assert!(file.set_len(0).is_err());
        assert!(file.write_all_at(&[1], size as u64).is_err());
        file
    }

    fn unpack(bytes: &[u8], width: &mut u32, height: &mut u32) -> i32 {
        // SAFETY: The slice and two distinct outputs are live and disjoint throughout decode.
        unsafe { decode(bytes.as_ptr(), bytes.len(), width, height) }
    }

    const SAMPLE: &[u8] = include_bytes!("../../probes/capability/fixtures/sample.jpg");

    #[test]
    fn still_images_require_agreeing_types_and_complete_frames() {
        for (mime, data) in [
            ("image/gif", include_bytes!("../../probes/capability/fixtures/sample.gif").as_slice()),
            ("image/bmp", include_bytes!("../../probes/capability/fixtures/sample.bmp").as_slice()),
            ("image/x-icon", include_bytes!("../../probes/capability/fixtures/sample.ico").as_slice()),
            ("image/jxl", include_bytes!("../../probes/capability/fixtures/sample.jxl").as_slice()),
            ("image/svg+xml", include_bytes!("../../probes/capability/fixtures/sample.svg").as_slice()),
        ] {
            assert!(ImageFormat::accepts(mime.as_bytes(), data));
            assert!(!ImageFormat::accepts(b"image/png", data));
            assert!(!ImageFormat::accepts(mime.as_bytes(), SAMPLE));
            assert!(rgba(&data[..6]).is_none(), "{mime}");
            let (width, height, pixels) = rgba(data).unwrap_or_else(|| panic!("{mime}"));
            assert_eq!((width, height), (2, 2));
            let expected = if mime == "image/jxl" {
                vec![255, 0, 11, 255, 255, 0, 11, 255, 255, 0, 11, 255, 255, 0, 10, 255]
            } else { [255, 0, 0, 255].repeat(4) };
            assert_eq!(pixels, expected, "{mime}");
        }
    }

    #[test]
    fn refuse_external_svg_and_truncated_gif() {
        assert!(!ImageFormat::accepts(b"image/svg+xml", b"<?xml version='1.0'?><root/>"));
        assert!(!ImageFormat::accepts(b"image/svg+xml", b"<svg-data/>"));
        assert!(!ImageFormat::accepts(b"image/svg+xml", b"<?xml version='1.0'"));
        assert!(ImageFormat::accepts(b"image/svg+xml", b"\xef\xbb\xbf<?xml version='1.0'?>\n<svg/>"));
        let gif = include_bytes!("../../probes/capability/fixtures/sample.gif");
        assert!(rgba(&gif[..gif.len() - 1]).is_none());
        assert!(rgba(br#"<svg xmlns="http://www.w3.org/2000/svg"><image href="other.png"/></svg>"#).is_none());
        assert!(rgba(br#"<svg xmlns="http://www.w3.org/2000/svg" width="2048" height="2048"/>"#).is_none());
    }

    #[test]
    fn baseline_jpeg_uses_straight_rgba_in_a_private_pixel_file() {
        use std::os::unix::fs::FileExt;

        let (mut w, mut h) = (0, 0);
        let fd = unpack(SAMPLE, &mut w, &mut h);
        // SAFETY: Successful decode returns an owned descriptor, transferred here once.
        let file = unsafe { private_pixels(fd, 16) };
        assert_eq!((w, h), (2, 2));
        let mut pixels = [0; 16];
        file.read_exact_at(&mut pixels, 0).unwrap();
        assert_eq!(pixels.as_slice(), [254, 0, 0, 255].repeat(4));
    }

    #[test]
    fn refused_jpeg_does_not_publish_dimensions_or_pixels() {
        let reject = |bytes: &[u8]| {
            let (mut w, mut h) = (7, 9);
            assert_eq!(unpack(bytes, &mut w, &mut h), -1);
            assert_eq!((w, h), (7, 9));
        };
        reject(&SAMPLE[..4]);
        reject(&SAMPLE[..SAMPLE.len() - 2]);
        for marker in [0xe1, 0xe2] {
            let mut data = SAMPLE.to_vec();
            data.splice(2..2, [0xff, marker, 0, 4, 1, 2]);
            reject(&data);
        }
        let sof = SAMPLE.windows(2).position(|w| w == [0xff, 0xc0]).unwrap();
        for (width, height) in [(8193u16, 1u16), (2049, 1024)] {
            let mut data = SAMPLE.to_vec();
            data[sof + 5..sof + 7].copy_from_slice(&height.to_be_bytes());
            data[sof + 7..sof + 9].copy_from_slice(&width.to_be_bytes());
            reject(&data);
        }
    }

    #[test]
    fn decoded_pixels_are_writable_only_inside_a_fixed_extent() {
        use std::os::unix::fs::FileExt;

        let pixel = [21, 42, 63, 84];
        let mut input = img_png::encode(1, 1, ColorType::Rgba, BitDepth::Eight, &pixel, img_png::Compression::Low).unwrap();
        let (mut w, mut h) = (0, 0);
        let fd = unpack(&input, &mut w, &mut h);
        // SAFETY: Successful decode returns an owned descriptor, transferred here once.
        let file = unsafe { private_pixels(fd, 4) };
        assert_eq!((w, h), (1, 1));
        let mut data = [0; 4];
        file.read_exact_at(&mut data, 0).unwrap();
        assert_eq!(data, pixel);
        file.write_all_at(&[5], 3).unwrap();
        file.read_exact_at(&mut data, 0).unwrap();
        assert_eq!(data, [21, 42, 63, 5]);
        input.resize(MAX_INPUT + 1, 0);
        assert_eq!(unpack(&input, &mut w, &mut h), -1);
        assert_eq!((w, h), (1, 1));
    }

    #[test]
    fn canvas_storage_is_empty_and_private() {
        use std::os::unix::fs::FileExt;

        for size in [0, 1, 7, MAX_PIXELS * 4 + 4, usize::MAX] {
            assert_eq!(blank(size), -1);
        }
        let fd = blank(MAX_PIXELS * 4);
        // SAFETY: blank returns one newly owned descriptor or -1.
        let file = unsafe { private_pixels(fd, MAX_PIXELS * 4) };
        let mut pixel = [255; 4];
        for offset in [0, (MAX_PIXELS - 1) as u64 * 4] {
            file.read_exact_at(&mut pixel, offset).unwrap();
            assert_eq!(pixel, [0; 4]);
            file.write_all_at(&[7; 4], offset).unwrap();
            file.read_exact_at(&mut pixel, offset).unwrap();
            assert_eq!(pixel, [7; 4]);
        }
    }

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
        let area = img_png::encode(2049, 1024, ColorType::Grayscale, BitDepth::Eight, &vec![0; 2049 * 1024],
            img_png::Compression::Low).unwrap();
        assert!(rgba(&area).is_none());
    }
}
