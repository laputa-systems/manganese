//! JPEG XL still and animation decoding for straight RGBA8 consumers.
//!
//! ```
//! assert!(mn_jxl::decode(b"truncated").is_err());
//! ```

#![forbid(unsafe_code)]

use color::{AlphaFormat, PixelFormat, PixelLayout, Profile, Transform};
use jxl::api::{
    JxlColorType, JxlDataFormat, JxlDecoderInner, JxlDecoderOptions, JxlOutputBuffer,
    JxlPixelFormat, ProcessingResult,
};
use jxl::headers::extra_channels::ExtraChannel;

#[derive(Debug)]
pub enum Error {
    Limit,
    UnsupportedBlackChannel,
    Incomplete,
    Decoder(jxl::error::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Limit => f.write_str("JPEG XL input or output exceeds decode limits"),
            Self::UnsupportedBlackChannel => f.write_str("JPEG XL CMYK output is unsupported"),
            Self::Incomplete => f.write_str("incomplete JPEG XL stream"),
            Self::Decoder(error) => write!(f, "JPEG XL decode failed: {error}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Decoder(error) => Some(error),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub struct Image {
    pub width: usize,
    pub height: usize,
    pub orientation: u32,
    pub loops: u32,
    pub alpha: bool,
    pub icc: Vec<u8>,
    pub frames: Vec<Frame>,
}

#[derive(Debug)]
pub struct Frame {
    pub partial: bool,
    pub duration_us: u64,
    pub rgba: Vec<u8>,
}

impl Image {
    /// Converts straight RGBA8 from the decoder's output profile to sRGB.
    ///
    /// # Errors
    /// Returns a color error when the profile or pixel buffer is invalid.
    pub fn srgb(&self, frame: &Frame) -> Result<Vec<u8>, color::Error> {
        let layout = PixelLayout {
            format: PixelFormat::Rgba8,
            alpha: AlphaFormat::Unpremultiplied,
        };
        let source = Profile::parse(&self.icc)?;
        let mut pixels = frame.rgba.clone();
        Transform::new(layout, &source, layout, &Profile::SRGB)?.convert_in_place(&mut pixels)?;
        Ok(pixels)
    }
}

/// Decodes a complete stream or a progressive still prefix. Orientation is already applied.
///
/// # Errors
/// Rejects malformed or unusable prefixes, black extra channels, streams over 4 MiB,
/// images over 1 megapixel (2²⁰ pixels) or 2²² samples, and animations exceeding
/// 64 frames or the 32 MiB combined raw and converted output budget.
pub fn decode(mut input: &[u8]) -> Result<Image, Error> {
    if input.len() > 1 << 22 {
        return Err(Error::Limit);
    }
    let mut options = JxlDecoderOptions::default();
    options.sample_limit = Some(1 << 22);
    let mut decoder = JxlDecoderInner::new(options);
    if let ProcessingResult::NeedsMoreInput { .. } =
        decoder.process(&mut input, None, None).map_err(Error::Decoder)?
    {
        return Err(Error::Incomplete);
    }
    let info = decoder.basic_info().ok_or(Error::Incomplete)?;
    let (width, height) = info.size;
    if width.saturating_mul(height) > 1 << 20 {
        return Err(Error::Limit);
    }
    if info.extra_channels.iter().any(|c| matches!(c.ec_type, ExtraChannel::Black)) {
        return Err(Error::UnsupportedBlackChannel);
    }
    let animated = info.animation.is_some();
    let mut image = Image {
        width,
        height,
        orientation: info.orientation as u32,
        loops: info.animation.as_ref().map_or(0, |a| a.num_loops),
        alpha: info.extra_channels.iter().any(|c| matches!(c.ec_type, ExtraChannel::Alpha)),
        icc: Vec::new(),
        frames: Vec::new(),
    };
    let format = JxlPixelFormat {
        color_type: JxlColorType::Rgba,
        color_data_format: Some(JxlDataFormat::U8 { bit_depth: 8 }),
        extra_channel_format: vec![None; info.extra_channels.len()],
    };
    decoder.set_pixel_format(format).map_err(Error::Decoder)?;
    image.icc = decoder.output_color_profile().ok_or(Error::Incomplete)?
        .try_as_icc().unwrap_or_default().into_owned();
    let size = width * height * 4;
    for index in 0..64 {
        if 24 + image.icc.len() + (index + 1) * (16 + 2 * size) > 1 << 25 {
            return Err(Error::Limit);
        }
        let mut rgba = vec![0; size];
        let mut output = [JxlOutputBuffer::new_with_stride(&mut rgba, height, width * 4, width * 4)];
        let mut partial = false;
        for _ in 0..2 {
            if let ProcessingResult::NeedsMoreInput { .. } =
                decoder.process(&mut input, Some(&mut output), None).map_err(Error::Decoder)?
            {
                if animated || !decoder.flush_pixels(&mut output, None).map_err(Error::Decoder)? {
                    return Err(Error::Incomplete);
                }
                partial = true;
                break;
            }
        }
        let duration_us = decoder.scanned_frames().get(index)
            .map_or(0, |frame| (frame.duration_ms * 1000.) as u64);
        image.frames.push(Frame { partial, duration_us, rgba });
        if partial || !decoder.has_more_frames() {
            return Ok(image);
        }
    }
    Err(Error::Limit)
}
