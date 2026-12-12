//! Device-space coverage masks for Fontations outlines.

use glyph_outlines::{GlyphError, GlyphId, Point, Scaler, Segment};
use raster_2d::{CoverageMode, PathBuilder, Transform};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MaskFormat {
    /// One bit per pixel, most significant bit first.
    Monochrome,
    /// One coverage byte per pixel.
    Grayscale,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum QuarterPixel {
    #[default]
    Zero,
    OneQuarter,
    Half,
    ThreeQuarters,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SubpixelOffset {
    pub x: QuarterPixel,
    pub y: QuarterPixel,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Bounds {
    pub left: i16,
    pub top: i16,
    pub width: u16,
    pub height: u16,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GlyphMask {
    bounds: Bounds,
    format: MaskFormat,
    pixels: Vec<u8>,
}

impl GlyphMask {
    pub fn bounds(&self) -> Bounds {
        self.bounds
    }

    pub fn format(&self) -> MaskFormat {
        self.format
    }

    pub fn row_bytes(&self) -> usize {
        let width = usize::from(self.bounds.width);
        match self.format {
            MaskFormat::Monochrome => width.div_ceil(8),
            MaskFormat::Grayscale => width,
        }
    }

    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }
}

#[derive(Clone, Debug)]
pub enum MaskError {
    Glyph(GlyphError),
    InvalidBounds,
}

impl std::fmt::Display for MaskError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Glyph(error) => write!(formatter, "draw glyph mask: {error}"),
            Self::InvalidBounds => formatter.write_str("glyph mask exceeds device bounds"),
        }
    }
}

impl std::error::Error for MaskError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Glyph(error) => Some(error),
            Self::InvalidBounds => None,
        }
    }
}

const MAX_DIMENSION: f32 = 1024.0;

/// Rasterizes an already configured scaler at an identity device transform.
/// Empty outlines return a zero-sized mask. Coverage is independent of paint color.
/// TrueType contours use analytic grayscale coverage. Cubic outlines use
/// supersampled coverage and remain outside the qualified TrueType seam.
///
/// # Errors
///
/// Returns [`MaskError::Glyph`] when the scaler cannot draw the glyph, or
/// [`MaskError::InvalidBounds`] when either dimension exceeds 1024 pixels or the
/// signed origin is outside the supported range.
///
/// ```
/// use glyph_masks::{MaskFormat, SubpixelOffset};
/// use glyph_outlines::{Face, GlyphId, Hinting};
///
/// fn grayscale(font: &[u8], glyph: GlyphId) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
///     let face = Face::try_new(font, 0)?;
///     let scaler = face.scale(16.0, &[], Hinting::None)?;
///     let mask = glyph_masks::rasterize(
///         &scaler, glyph, MaskFormat::Grayscale, SubpixelOffset::default(),
///     )?;
///     Ok(mask.pixels().to_vec())
/// }
/// ```
pub fn rasterize(
    scaler: &Scaler<'_, '_>,
    glyph: GlyphId,
    format: MaskFormat,
    offset: SubpixelOffset,
) -> Result<GlyphMask, MaskError> {
    let outline = scaler.outline(glyph).map_err(MaskError::Glyph)?;
    let offset_x = f32::from(offset.x as u8) * 0.25;
    let offset_y = f32::from(offset.y as u8) * 0.25;
    let point = |Point { x, y }| (x + offset_x, y + offset_y);
    let mut builder = PathBuilder::new();
    let mut has_cubics = false;
    for segment in outline.segments {
        match segment {
            Segment::Move(end) => {
                let (x, y) = point(end);
                builder.move_to(x, y);
            }
            Segment::Line(end) => {
                let (x, y) = point(end);
                builder.line_to(x, y);
            }
            Segment::Quad(control, end) => {
                let (cx, cy) = point(control);
                let (x, y) = point(end);
                builder.quad_to(cx, cy, x, y);
            }
            Segment::Cubic(first, second, end) => {
                has_cubics = true;
                let (cx, cy) = point(first);
                let (dx, dy) = point(second);
                let (x, y) = point(end);
                builder.cubic_to(cx, cy, dx, dy, x, y);
            }
            Segment::Close => builder.close(),
        }
    }

    let empty = || GlyphMask { bounds: Bounds::default(), format, pixels: Vec::new() };
    let Some(path) = builder.finish() else {
        return Ok(empty());
    };
    let rect = path.bounds();
    let left = rect.left().floor();
    let top = rect.top().floor();
    let width = rect.right().ceil() - left;
    let height = rect.bottom().ceil() - top;
    if width == 0.0 || height == 0.0 {
        return Ok(empty());
    }
    if !(1.0..=MAX_DIMENSION).contains(&width)
        || !(1.0..=MAX_DIMENSION).contains(&height)
        || !(f32::from(i16::MIN)..=f32::from(i16::MAX)).contains(&left)
        || !(f32::from(i16::MIN)..=f32::from(i16::MAX)).contains(&top)
    {
        return Err(MaskError::InvalidBounds);
    }
    let bounds = Bounds { left: left as i16, top: top as i16, width: width as u16, height: height as u16 };
    let coverage = match format {
        MaskFormat::Grayscale if !has_cubics => {
            let local = path.transform(Transform::from_translate(-left, -top))
                .ok_or(MaskError::InvalidBounds)?;
            raster_2d::analytic_mask(&local, width as u32, height as u32)
        }
        _ => raster_2d::path_coverage(
            &path,
            u32::from(bounds.width),
            u32::from(bounds.height),
            match format {
                MaskFormat::Grayscale => CoverageMode::Antialiased,
                MaskFormat::Monochrome => CoverageMode::Aliased,
            },
            (bounds.left, bounds.top),
        ),
    }.ok_or(MaskError::InvalidBounds)?;
    let pixels = match format {
        MaskFormat::Grayscale => coverage,
        MaskFormat::Monochrome => {
            let width = usize::from(bounds.width);
            let mut packed = Vec::with_capacity(width.div_ceil(8) * usize::from(bounds.height));
            for group in coverage.chunks_exact(width).flat_map(|row| row.chunks(8)) {
                let mut bits = 0;
                for (index, pixel) in group.iter().enumerate() {
                    bits |= u8::from(*pixel >= 128) << (7 - index);
                }
                packed.push(bits);
            }
            packed
        }
    };
    Ok(GlyphMask { bounds, format, pixels })
}
