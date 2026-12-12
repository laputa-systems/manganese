//! Device-space coverage masks for Fontations outlines.

use glyph_outlines::{GlyphError, GlyphId, Point, Scaler, Segment};
use raster_2d::PathSegment::{Close, LineTo, MoveTo};
use raster_2d::{CoverageMode, Path, PathBuilder};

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
/// General-path coverage is experimental and can differ from Skia.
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
    let raster = |mode| raster_2d::path_coverage(
        &path,
        u32::from(bounds.width),
        u32::from(bounds.height),
        mode,
        (bounds.left, bounds.top),
    );
    let pixels = match format {
        MaskFormat::Grayscale => rect_coverage(&path, bounds)
            .or_else(|| raster(CoverageMode::Antialiased))
            .ok_or(MaskError::InvalidBounds)?,
        MaskFormat::Monochrome => {
            let coverage = raster(CoverageMode::Aliased).ok_or(MaskError::InvalidBounds)?;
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

fn rect_coverage(path: &Path, bounds: Bounds) -> Option<Vec<u8>> {
    let width = u32::from(bounds.width);
    let height = u32::from(bounds.height);
    let mut segments = path.segments();
    let (MoveTo(a), LineTo(b), LineTo(c), LineTo(d)) = (
        segments.next()?, segments.next()?, segments.next()?, segments.next()?,
    ) else {
        return None;
    };
    let close = match segments.next()? {
        LineTo(point) if point == a => segments.next()?,
        next => next,
    };
    if close != Close || segments.next().is_some() {
        return None;
    }
    let horizontal_first = a.y == b.y && b.x == c.x && c.y == d.y && d.x == a.x;
    let vertical_first = a.x == b.x && b.y == c.y && c.x == d.x && d.y == a.y;
    if !horizontal_first && !vertical_first {
        return None;
    }

    let rect = path.bounds();
    let mut left = rect.left() - f32::from(bounds.left);
    let mut right = rect.right() - f32::from(bounds.left);
    let mut top = rect.top() - f32::from(bounds.top);
    let mut bottom = rect.bottom() - f32::from(bounds.top);
    if left < 0.0 || top < 0.0 || right > width as f32 || bottom > height as f32 {
        return None;
    }
    let rect_width = (right.ceil() - left.floor()) as u32;
    let rect_height = (bottom.ceil() - top.floor()) as u32;
    let fat_rect = (3..=32).contains(&rect_width)
        && rect_height <= 1024 / rect_width.next_multiple_of(4);

    // Skia's analytic edge walker snaps line endpoints to FDot6 (4x), then Y to quarters.
    // The small rectangle blitter instead uses the original float bounds and clamps alpha tails.
    if !fat_rect {
        let x_edge = |coordinate: f32| (coordinate * 256.0).trunc() / 256.0;
        let y_edge = |coordinate: f32| (x_edge(coordinate) * 4.0 + 0.5).floor() * 0.25;
        left = x_edge(left);
        right = x_edge(right);
        top = y_edge(top);
        bottom = y_edge(bottom);
    }

    let coverage = |index: u32, start: f32, end: f32| {
        let index = index as f32;
        ((index + 1.0).min(end) - index.max(start)).max(0.0)
    };
    let mut mask = Vec::with_capacity((width * height) as usize);
    for y in 0..height {
        let vertical = coverage(y, top, bottom);
        for x in 0..width {
            let scaled = coverage(x, left, right) * vertical * 255.0;
            let alpha = if fat_rect {
                match scaled as u8 {
                    0..=7 => 0,
                    248..=255 => 255,
                    alpha => alpha,
                }
            } else {
                scaled.round() as u8
            };
            mask.push(alpha);
        }
    }
    Some(mask)
}
