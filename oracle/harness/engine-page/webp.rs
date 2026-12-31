//! Still WebP for the embedded image and canvas callbacks.
use std::ffi::c_void;

use super::{Sink, image::pixel_count};

pub(super) fn rgba(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let declared = u32::from_le_bytes(bytes.get(4..8)?.try_into().ok()?) as usize;
    if declared != bytes.len() - 8 { return None; }
    let info = webpkit::probe(bytes).ok()?;
    if info.is_animated || info.has_metadata { return None; }
    let (width, height) = (info.dimensions.width(), info.dimensions.height());
    let count = pixel_count(width, height)?;
    let options = webpkit::DecodeOptions::new().max_pixels(count as u64).read_metadata(false);
    let image = webpkit::decode_with(bytes, &options).ok()?;
    if image.dimensions() != info.dimensions { return None; }
    let pixels = image.into_pixels();
    (pixels.len() == count * 4).then_some((width, height, pixels))
}

pub(super) fn straight(channel: u8, alpha: u8) -> u8 {
    let alpha = u16::from(alpha);
    if alpha == 0 { return 0; }
    ((u16::from(channel) * 255 + alpha / 2) / alpha).min(255) as u8
}

/// # Safety
///
/// For accepted dimensions the caller lends tightly packed, immutable
/// premultiplied BGRA pixels. The sink may borrow the result only for
/// the call and has exclusive access to its live context.
pub(super) unsafe extern "C" fn encode(
    pixels: *const u8, width: u32, height: u32, quality: u8, context: *mut c_void, emit: Sink,
) -> bool {
    let Some(count) = pixel_count(width, height) else { return false; };
    if pixels.is_null() || quality > 100 { return false; }
    // SAFETY: The host checks the pitch and format and keeps the bitmap alive.
    let bgra = unsafe { std::slice::from_raw_parts(pixels, count * 4) };
    let mut rgba = Vec::new();
    if rgba.try_reserve_exact(bgra.len()).is_err() { return false; }
    for &[b, g, r, a] in bgra.as_chunks::<4>().0 {
        rgba.extend_from_slice(&[straight(r, a), straight(g, a), straight(b, a), a]);
    }
    let result = if quality == 100 {
        webpkit::encode_lossless_rgba(width, height, &rgba)
    } else {
        webpkit::encode_lossy_rgba(width, height, &rgba, quality)
    };
    let Ok(data) = result else { return false; };
    // SAFETY: The sink consumes one borrowed slice before the vector is dropped.
    unsafe { emit(context, data.as_ptr(), data.len()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" fn collect(context: *mut c_void, bytes: *const u8, size: usize) -> bool {
        // SAFETY: The test lends this collection exclusively for the call.
        let output = unsafe { &mut *context.cast::<Vec<Vec<u8>>>() };
        // SAFETY: The sink receives exactly size initialized bytes.
        output.push(unsafe { std::slice::from_raw_parts(bytes, size) }.to_vec());
        false
    }

    #[test]
    fn reject_bad_inputs_and_propagate_the_sink_result() {
        let mut output = Vec::<Vec<u8>>::new();
        let context = (&raw mut output).cast();
        let data = [0_u8, 0, 255, 255, 64, 0, 0, 128, 0, 0, 0, 0];
        let ptr = data.as_ptr();
        for (input, width, height, quality) in [
            (std::ptr::null(), 3, 1, 80),
            (ptr, 3, 0, 80),
            (ptr, 8193, 1, 80),
            (ptr, 4096, 513, 80),
            (ptr, 3, 1, 101),
        ] {
            // SAFETY: Only the three-pixel dimensions are admissible. The sink borrows output.
            assert!(!unsafe { encode(input, width, height, quality, context, collect) });
            assert!(output.is_empty());
        }
        // SAFETY: Both the bitmap and output outlive this synchronous encode.
        assert!(!unsafe { encode(ptr, 3, 1, 100, context, collect) });
        let [file] = output.as_slice() else { panic!("expected one WebP file"); };
        assert_eq!(rgba(file), Some((3, 1, vec![255, 0, 0, 255, 0, 0, 128, 128, 0, 0, 0, 0])));
        for n in 0..file.len() {
            assert!(rgba(&file[..n]).is_none());
        }
    }
}
