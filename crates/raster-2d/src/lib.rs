//! Raster replay for an integer-aligned subset of Chromium paint operations.
//!
//! ```
//! use raster_2d::{Blend, Color, PaintOp, Rect, replay};
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let red = Color::new(1.0, 0.0, 0.0, 1.0).ok_or("invalid color")?;
//! let ops = [PaintOp::DrawRect { rect: Rect { left: 0, top: 0, right: 1, bottom: 1 },
//!     color: red, blend: Blend::SourceOver }];
//! let image = replay(1, 1, &ops)?;
//! assert_eq!(image.pixels(), &[255, 0, 0, 255]);
//! # Ok(()) }
//! ```

mod frame;
mod wire;
#[doc(inline)]
pub use frame::{InvalidFrame, replay_frame};
#[doc(inline)]
pub use wire::{ReplayError, replay_serialized};

use tiny_skia::{IntRect, N32Blend, Pixmap};

/// Integer device-space edges; an empty or inverted rectangle covers no pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    fn intersect(self, other: Self) -> Option<Self> {
        let rect = Self { left: self.left.max(other.left), top: self.top.max(other.top),
            right: self.right.min(other.right), bottom: self.bottom.min(other.bottom) };
        (rect.left < rect.right && rect.top < rect.bottom).then_some(rect)
    }
}

/// Unpremultiplied sRGB components in the range 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color { red: f32, green: f32, blue: f32, alpha: f32 }

impl Color {
    /// Returns `None` if any component is outside 0 to 1 or is not finite.
    pub fn new(red: f32, green: f32, blue: f32, alpha: f32) -> Option<Self> {
        [red, green, blue, alpha].iter().all(|component| (0.0..=1.0).contains(component))
            .then_some(Self { red, green, blue, alpha })
    }
}

/// Supported Skia compositing modes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blend {
    /// Replace destination pixels with the source.
    Source,
    /// Composite the source over destination pixels.
    SourceOver,
}

/// Operations corresponding to the supported subset of cc paint playback.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PaintOp {
    /// Save the current clip.
    Save,
    /// Restore the saved clip, or do nothing at the initial save depth.
    Restore,
    /// Intersect the current clip with an integer rectangle.
    ClipRect(Rect),
    /// Clear the current clip to transparent.
    Clear,
    /// Fill an integer rectangle with a solid color.
    DrawRect { rect: Rect, color: Color, blend: Blend },
}

/// Pixels in row-major, premultiplied RGBA8 order.
#[derive(Debug, PartialEq, Eq)]
pub struct Image { width: u32, height: u32, pixels: Vec<u8> }

impl Image {
    pub fn width(&self) -> u32 { self.width }
    pub fn height(&self) -> u32 { self.height }
    pub fn pixels(&self) -> &[u8] { &self.pixels }
}

/// The requested surface cannot be represented by this bounded rasterizer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidSurface;
impl std::fmt::Display for InvalidSurface {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { formatter.write_str("invalid or too large raster surface") }
}
impl std::error::Error for InvalidSurface {}

/// Replays integer-aligned, axis-aligned rectangles on a transparent surface.
///
/// The dimensions must be between 1 and 4096 inclusive. Operations outside the
/// supported subset, including transforms and fractional coordinates, must be
/// rejected by the caller's decoder. Use [`replay_serialized`] for supported
/// serialized PaintOpBuffer bytes.
///
/// # Errors
/// Returns an error for zero or oversized dimensions.
pub fn replay(width: u32, height: u32, ops: &[PaintOp]) -> Result<Image, InvalidSurface> {
    if width == 0 || height == 0 || width > 4096 || height > 4096 { return Err(InvalidSurface); }
    let mut pixmap = Pixmap::new(width, height).ok_or(InvalidSurface)?;
    let surface = Rect { left: 0, top: 0, right: width as i32, bottom: height as i32 };
    let mut clip = Some(surface);
    let mut saved = Vec::new();
    for op in ops {
        let (rect, color, blend) = match *op {
            PaintOp::Save => { saved.push(clip); continue; }
            PaintOp::Restore => { if let Some(previous) = saved.pop() { clip = previous; } continue; }
            PaintOp::ClipRect(rect) => { clip = clip.and_then(|current| current.intersect(rect)); continue; }
            PaintOp::Clear => (surface, Color { red: 0.0, green: 0.0, blue: 0.0, alpha: 0.0 }, Blend::Source),
            PaintOp::DrawRect { rect, color, blend } => (rect, color, blend),
        };
        let Some(rect) = clip.and_then(|current| current.intersect(rect)) else { continue; };
        let rect = IntRect::from_ltrb(rect.left, rect.top, rect.right, rect.bottom)
            .expect("a nonempty surface intersection fits an integer rectangle");
        let color = tiny_skia::Color::from_rgba(color.red, color.green, color.blue, color.alpha)
            .expect("color components were validated");
        let blend = match blend { Blend::Source => N32Blend::Source, Blend::SourceOver => N32Blend::SourceOver };
        pixmap.fill_rect_n32(rect, color, blend);
    }
    Ok(Image { width, height, pixels: pixmap.take() })
}

#[doc(inline)]
pub use tiny_skia::{Path, PathBuilder, PathSegment, Transform, analytic_mask};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CoverageMode {
    Aliased,
    Antialiased,
}

/// Fills a device-space path into a tightly packed, zero-initialized coverage mask.
/// Returns `None` when a dimension is zero or greater than 4096.
pub fn path_coverage(
    path: &Path,
    width: u32,
    height: u32,
    mode: CoverageMode,
    origin: (i16, i16),
) -> Option<Vec<u8>> {
    if width > 4096 || height > 4096 {
        return None;
    }
    let mut mask = tiny_skia::Mask::new(width, height)?;
    mask.fill_path(
        path,
        tiny_skia::FillRule::Winding,
        mode == CoverageMode::Antialiased,
        tiny_skia::Transform::from_translate(-f32::from(origin.0), -f32::from(origin.1)),
    );
    Some(mask.data().to_vec())
}
