//! Software composition into a retained, opaque RGBA8 output surface.
//!
//! ```
//! use compositor::{Frame, Rect, RenderPass, SoftwareSurface};
//!
//! let mut surface = SoftwareSurface::new([1, 1])?;
//! surface.submit(&Frame {
//!     damage: Rect { x: 0, y: 0, width: 1, height: 1 },
//!     passes: vec![RenderPass { size: surface.size(), layers: vec![] }],
//! })?;
//! assert_eq!(surface.pixels(), Some([0, 0, 0, 255].as_slice()));
//! # Ok::<(), compositor::InvalidFrame>(())
//! ```

mod geometry;
mod wire;

#[doc(inline)]
pub use geometry::Rect;
#[doc(inline)]
pub use wire::render_request;

use geometry::Transform;
use raster_2d::{Blend, Color, PaintOp};
use std::fmt;
use tiny_skia::{IntRect, N32Blend, Pixmap};

const MAX_SIDE: u32 = 256;
const MAX_LAYERS: usize = 64;
const MAX_PASSES: usize = 8;
const MAX_TILES: u32 = 4096;

/// A frame or payload exceeded the bounded compositor contract.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvalidFrame;

impl fmt::Display for InvalidFrame {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("invalid or unsupported software compositor frame")
    }
}

impl std::error::Error for InvalidFrame {}

/// Layer-local scale, quarter-turn clockwise rotation and translation, in that order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LayerTransform {
    pub scale: [u8; 2],
    pub quarter_turns: u8,
    pub translation: [i32; 2],
}

impl Default for LayerTransform {
    fn default() -> Self {
        Self { scale: [1, 1], quarter_turns: 0, translation: [0; 2] }
    }
}

/// An unpremultiplied sRGB color including alpha.
pub type Rgba = [u8; 4];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Filter {
    None,
    BrightnessZero,
}

/// One opaque fill in a picture display list, in layer-local coordinates.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PictureRect {
    pub bounds: Rect,
    pub rgb: [u8; 3],
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Content {
    Empty,
    Solid { bounds: Rect, color: Rgba },
    /// Replay opaque fills in independent square raster tiles.
    Picture { bounds: Rect, tile_side: u8, paints: Vec<PictureRect> },
    /// Composite an earlier render pass at its native size using a translation.
    Pass { index: usize, origin: [i32; 2], filter: Filter },
}

/// Layers are listed back-to-front. A parent must precede its descendants.
/// A clip is in layer coordinates. Scroll offsets move descendants within that clip.
/// Opacity is inherited per quad. Use a render pass for isolated group opacity.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Layer {
    pub parent: Option<usize>,
    pub transform: LayerTransform,
    pub clip: Option<Rect>,
    pub scroll: [i32; 2],
    pub opacity: u8,
    pub content: Content,
}

#[derive(Debug)]
pub struct RenderPass {
    pub size: [u32; 2],
    pub layers: Vec<Layer>,
}

#[derive(Debug)]
pub struct Frame {
    /// The caller supplies output-space damage, including pixels uncovered by a change.
    pub damage: Rect,
    /// Dependency order, with the output pass last. Earlier passes use transparent backings.
    pub passes: Vec<RenderPass>,
}

#[derive(Clone, Copy)]
struct Properties {
    transform: Transform,
    descendants: Transform,
    clip: Rect,
    opacity: f32,
}

impl Properties {
    fn resolve(parent: Self, layer: &Layer) -> Result<Self, InvalidFrame> {
        let transform = parent.descendants.concat(Transform::layer(layer.transform)?)?;
        let clip = match layer.clip {
            Some(clip) => parent.clip.intersect(transform.map(clip)?),
            None => parent.clip,
        };
        let [scroll_x, scroll_y] = layer.scroll;
        let scroll = [scroll_x.checked_neg().ok_or(InvalidFrame)?, scroll_y.checked_neg().ok_or(InvalidFrame)?];
        let descendants = transform.concat(Transform::translate(scroll))?;
        Ok(Self { transform, descendants, clip, opacity: parent.opacity * (f32::from(layer.opacity) / 255.0) })
    }
}

/// Owns the output backing and returns row-major premultiplied RGBA pixels before viewer transport.
/// A failed submission leaves the last completed image intact.
pub struct SoftwareSurface {
    backing: Pixmap,
    has_frame: bool,
}

impl fmt::Debug for SoftwareSurface {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.debug_struct("SoftwareSurface").field("size", &self.size())
            .field("has_frame", &self.has_frame).finish_non_exhaustive()
    }
}

impl SoftwareSurface {
    /// Composites a full raster over an opaque white page background.
    /// The rasterizer bounds this readback to 4096 pixels per side.
    ///
    /// # Errors
    /// Returns an error if the backing cannot represent the raster dimensions.
    pub fn from_page(image: &raster_2d::Image) -> Result<Self, InvalidFrame> {
        let mut backing = Pixmap::new(image.width(), image.height()).ok_or(InvalidFrame)?;
        let bounds = Rect { x: 0, y: 0, width: image.width(), height: image.height() };
        fill(&mut backing, bounds, [255; 4], 1.0, N32Blend::Source);
        composite_pixels(&mut backing, bounds, image.pixels(), image.width(), [0; 2], 1.0, Filter::None);
        Ok(Self { backing, has_frame: true })
    }

    /// Allocates an initially unreadable software backing.
    ///
    /// # Errors
    /// Returns an error when either dimension is outside 1–256.
    pub fn new(size: [u32; 2]) -> Result<Self, InvalidFrame> {
        Ok(Self { backing: pixmap(size)?, has_frame: false })
    }

    pub fn size(&self) -> [u32; 2] {
        [self.backing.width(), self.backing.height()]
    }

    /// Pixels become available after the first successful submission.
    pub fn pixels(&self) -> Option<&[u8]> {
        self.has_frame.then(|| self.backing.data())
    }

    /// Composites dependencies and draws the output pass within the damage rectangle.
    ///
    /// # Errors
    /// Returns an error for an invalid layer tree, pass dependency, transform, surface or tile budget.
    pub fn submit(&mut self, frame: &Frame) -> Result<(), InvalidFrame> {
        let (root, children) = frame.passes.split_last().ok_or(InvalidFrame)?;
        if frame.passes.len() > MAX_PASSES || root.size != self.size() {
            return Err(InvalidFrame);
        }
        frame.damage.validate()?;
        let viewport = Rect::surface(self.size())?;
        let damage = if self.has_frame { viewport.intersect(frame.damage) } else { viewport };
        let mut rendered = Vec::with_capacity(children.len());
        for pass in children {
            let mut backing = pixmap(pass.size)?;
            draw_pass(&mut backing, pass, Rect::surface(pass.size)?, &rendered)?;
            rendered.push(backing);
        }
        let mut next = self.backing.clone();
        fill(&mut next, damage, [0, 0, 0, 255], 1.0, N32Blend::Source);
        draw_pass(&mut next, root, damage, &rendered)?;
        self.backing = next;
        self.has_frame = true;
        Ok(())
    }
}

fn pixmap(size: [u32; 2]) -> Result<Pixmap, InvalidFrame> {
    Rect::surface(size)?;
    Pixmap::new(size[0], size[1]).ok_or(InvalidFrame)
}

fn draw_pass(target: &mut Pixmap, pass: &RenderPass, clip: Rect, children: &[Pixmap]) -> Result<(), InvalidFrame> {
    if pass.layers.len() > MAX_LAYERS {
        return Err(InvalidFrame);
    }
    let root = Properties { transform: Transform::IDENTITY, descendants: Transform::IDENTITY, clip, opacity: 1.0 };
    let mut properties = Vec::with_capacity(pass.layers.len());
    let mut tiles_remaining = MAX_TILES;
    for layer in &pass.layers {
        let parent = match layer.parent {
            Some(index) => *properties.get(index).ok_or(InvalidFrame)?,
            None => root,
        };
        let state = Properties::resolve(parent, layer)?;
        properties.push(state);
        match &layer.content {
            Content::Empty => {}
            Content::Solid { bounds, color } => {
                let rect = state.clip.intersect(state.transform.map(*bounds)?);
                fill(target, rect, *color, state.opacity, N32Blend::SourceOver);
            }
            Content::Picture { bounds, tile_side, paints } => {
                let side = u32::from(*tile_side);
                let count = tile_count(*bounds, side)?;
                tiles_remaining = tiles_remaining.checked_sub(count).ok_or(InvalidFrame)?;
                draw_picture(target, state, *bounds, side, paints)?;
            }
            Content::Pass { index, origin, filter } => {
                if !state.transform.is_translation() {
                    return Err(InvalidFrame);
                }
                let source = children.get(*index).ok_or(InvalidFrame)?;
                let bounds = Rect::from_size(*origin, [source.width(), source.height()])?;
                let mapped = state.transform.map(bounds)?;
                let rect = state.clip.intersect(mapped);
                composite(target, rect, source, [mapped.x, mapped.y], state.opacity, *filter);
            }
        }
    }
    Ok(())
}

fn fill(target: &mut Pixmap, rect: Rect, color: Rgba, opacity: f32, blend: N32Blend) {
    if let Some(rect) = IntRect::from_ltrb(rect.x, rect.y, rect.right(), rect.bottom()) {
        let [r, g, b, a] = color.map(|component| f32::from(component) / 255.0);
        let color = tiny_skia::Color::from_rgba(r, g, b, a * opacity).expect("normalized color and opacity");
        target.fill_rect_n32(rect, color, blend);
    }
}

fn tile_count(bounds: Rect, side: u32) -> Result<u32, InvalidFrame> {
    bounds.validate()?;
    Rect::surface([bounds.width, bounds.height])?;
    if side == 0 {
        return Err(InvalidFrame);
    }
    Ok(bounds.width.div_ceil(side) * bounds.height.div_ceil(side))
}

fn tiles(bounds: Rect, side: u32) -> impl Iterator<Item = Rect> {
    (0..bounds.height).step_by(side as usize).flat_map(move |y| {
        (0..bounds.width).step_by(side as usize).map(move |x| Rect {
            x: bounds.x + x as i32,
            y: bounds.y + y as i32,
            width: side.min(bounds.width - x),
            height: side.min(bounds.height - y),
        })
    })
}

fn draw_picture(target: &mut Pixmap, state: Properties, bounds: Rect, side: u32, paints: &[PictureRect]) -> Result<(), InvalidFrame> {
    state.transform.map(bounds)?;
    if paints.len() > MAX_TILES as usize {
        return Err(InvalidFrame);
    }
    for paint in paints {
        paint.bounds.validate()?;
    }
    let channel = |value| f32::from(value) / 255.0;
    for tile in tiles(bounds, side) {
        let clip = state.clip.intersect(state.transform.map(tile)?);
        if clip.width == 0 || clip.height == 0 {
            continue;
        }
        let ops: Vec<_> = paints.iter().filter_map(|&PictureRect { bounds, rgb: [r, g, b] }| {
            let overlap = tile.intersect(bounds);
            if overlap.width == 0 || overlap.height == 0 {
                return None;
            }
            let rect = raster_2d::Rect {
                left: overlap.x - tile.x,
                top: overlap.y - tile.y,
                right: overlap.right() - tile.x,
                bottom: overlap.bottom() - tile.y,
            };
            let color = Color::new(channel(r), channel(g), channel(b), 1.0).expect("normalized color");
            Some(PaintOp::DrawRect { rect, color, blend: Blend::Source })
        }).collect();
        let raster = raster_2d::replay(tile.width, tile.height, &ops).map_err(|_| InvalidFrame)?;
        for (y, row) in raster.pixels().chunks_exact(tile.width as usize * 4).enumerate() {
            let mut x = tile.x;
            let y = tile.y + y as i32;
            for run in row.as_chunks::<4>().0.chunk_by(|a, b| a == b) {
                let bounds = Rect { x, y, width: run.len() as u32, height: 1 };
                if run[0][3] != 0 {
                    let rect = clip.intersect(state.transform.map(bounds)?);
                    fill(target, rect, run[0], state.opacity, N32Blend::SourceOver);
                }
                x = bounds.right();
            }
        }
    }
    Ok(())
}

fn composite(target: &mut Pixmap, rect: Rect, source: &Pixmap, origin: [i32; 2], opacity: f32, filter: Filter) {
    composite_pixels(target, rect, source.data(), source.width(), origin, opacity, filter);
}

fn composite_pixels(target: &mut Pixmap, rect: Rect, pixels: &[u8], width: u32, origin: [i32; 2], opacity: f32, filter: Filter) {
    let source_stride = width as usize * 4;
    let target_stride = target.width() as usize * 4;
    let bytes = target.data_mut();
    // Skia's N32 image blitter converts paint alpha to a 1..=256 scale.
    let scale = 1 + (opacity * 255.0) as u16;
    for y in rect.y..rect.bottom() {
        for x in rect.x..rect.right() {
            let start = (y - origin[1]) as usize * source_stride + (x - origin[0]) as usize * 4;
            let mut src: Rgba = pixels[start..start + 4].try_into().expect("RGBA pixel");
            if filter == Filter::BrightnessZero {
                src[..3].fill(0);
            }
            let start = y as usize * target_stride + x as usize * 4;
            let dst = &mut bytes[start..start + 4];
            let src = src.map(|channel| ((u16::from(channel) * scale) >> 8) as u8);
            let inverse = 256 - u16::from(src[3]);
            for (dst, src) in dst.iter_mut().zip(src) {
                *dst = src.saturating_add(((u16::from(*dst) * inverse) >> 8) as u8);
            }
        }
    }
}
