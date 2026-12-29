use std::ffi::c_void;

use img_jpeg::{ColorSpace, Decompress, Downsample, EncodeColorSpace, EncodeOptions, ReadHeader,
    Source, SourceState, encode_stream};

use super::Sink;

const SRGB_ICC: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../jpeg-encode/data/srgb-icc.bin"));

struct Input<'a>(&'a [u8]);

impl Source for Input<'_> {
    fn data(&self) -> &[u8] { self.0 }
    fn fill_input_buffer(&mut self, _: &mut SourceState) -> bool { false }

    fn skip_input_data(&mut self, state: &mut SourceState, n: i64) {
        let skip = usize::try_from(n).unwrap_or(0).min(state.bytes_in_buffer);
        state.next_input_byte += skip;
        state.bytes_in_buffer -= skip;
    }

    fn term_source(&mut self) {}
}

pub(super) fn rgba(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut decoder = Decompress::new(Input(bytes));
    decoder.src_state = SourceState { next_input_byte: 0, bytes_in_buffer: bytes.len() };
    decoder.count_corrupt_warnings = true;
    // Reject APP1 and APP2 metadata until orientation and color management are supported.
    decoder.save_markers(0xe1, 1);
    decoder.save_markers(0xe2, 1);
    if decoder.read_header(true).ok()? != ReadHeader::HeaderOk || decoder.data_precision != 8
        || decoder.has_multiple_scans().ok()? || !decoder.marker_list.is_empty()
        || (decoder.ss, decoder.se, decoder.ah, decoder.al) != (0, 63, 0, 0)
        || !matches!(decoder.jpeg_color_space, ColorSpace::Grayscale | ColorSpace::Rgb | ColorSpace::YCbCr) {
        return None;
    }
    let (width, height) = (decoder.image_width, decoder.image_height);
    let pixels = super::image::pixel_count(width, height)?;
    decoder.out_color_space = ColorSpace::ExtBgra;
    if !decoder.start_decompress().ok()? || decoder.output_components != 4
        || (decoder.output_width, decoder.output_height) != (width, height) {
        return None;
    }
    let mut out = Vec::new();
    out.try_reserve_exact(pixels * 4).ok()?;
    out.resize(pixels * 4, 0);
    for row in out.chunks_exact_mut(width as usize * 4) {
        if decoder.read_scanlines(row).ok()? != 1 { return None; }
        for pixel in row.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
    }
    if !decoder.finish_decompress().ok()? || decoder.corrupt_warnings != 0 { return None; }
    Some((width, height, out))
}

/// Encode a tightly packed, premultiplied BGRA canvas for one synchronous write.
///
/// # Safety
///
/// For accepted dimensions, a non-null `pixels` must lend four readable bytes per
/// pixel for this call. `emit` must be a valid callback with exclusive
/// access to its live stream through `context` for the duration of the
/// write. It must not retain the output slice or mutate the input bitmap.
pub(super) unsafe extern "C" fn encode(
    pixels: *const u8, width: u32, height: u32, quality: u8, context: *mut c_void, emit: Sink,
) -> bool {
    if pixels.is_null() || width.min(height) == 0 || width.max(height) > 8192 || quality > 100 {
        return false;
    }
    let (width, height) = (width as usize, height as usize);
    if width * height > 2 << 20 { return false; }
    // SAFETY: The caller checked the BGRA format and tight pitch. The bitmap outlives this call.
    let bgra = unsafe { std::slice::from_raw_parts(pixels, width * height * 4) };
    let options = EncodeOptions {
        quality,
        downsample: if quality == 100 { Downsample::S444 } else { Downsample::S420 },
        blend_on_black: false,
        icc: Some(SRGB_ICC),
    };
    let Ok(data) = encode_stream(width, height, bgra, EncodeColorSpace::Bgra, &options) else {
        return false;
    };
    // SAFETY: The stream consumes one borrowed slice synchronously without reentering the page.
    unsafe { emit(context, data.as_ptr(), data.len()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" fn reject(context: *mut c_void, _: *const u8, _: usize) -> bool {
        // SAFETY: The test lends a distinct counter for the duration of each encode.
        let writes = unsafe { &mut *context.cast::<u32>() };
        *writes += 1;
        false
    }

    #[test]
    fn refuse_invalid_bitmaps_and_propagate_write_failure() {
        let mut writes = 0_u32;
        let context = (&raw mut writes).cast();
        let pixel = [0, 0, 0, 255];
        let ptr = pixel.as_ptr();
        for (data, width, height, quality) in [
            (std::ptr::null(), 1, 1, 92),
            (ptr, 0, 1, 92),
            (ptr, 8193, 1, 92),
            (ptr, 4096, 513, 92),
            (ptr, 1, 1, 101),
        ] {
            // SAFETY: Only the single-pixel dimensions are admissible. The callback borrows writes.
            assert!(!unsafe { encode(data, width, height, quality, context, reject) });
        }
        assert_eq!(writes, 0);
        // SAFETY: The pixel and counter outlive the synchronous codec and are disjoint.
        assert!(!unsafe { encode(ptr, 1, 1, 92, context, reject) });
        assert_eq!(writes, 1);
    }
}
