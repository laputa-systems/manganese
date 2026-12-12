use crate::{Blend, Color, Image, PaintOp, Rect};
use std::str::{FromStr, SplitAsciiWhitespace};

/// Invalid or unsupported record in a software compositor capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidFrame {
    /// One-based record number. Errors within tile playback identify its tile header.
    pub line: usize,
}

impl std::fmt::Display for InvalidFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "invalid or unsupported frame record at line {}", self.line)
    }
}

impl std::error::Error for InvalidFrame {}

struct Fields<'a>(SplitAsciiWhitespace<'a>);

impl Fields<'_> {
    fn number<T: FromStr>(&mut self) -> Option<T> {
        self.0.next()?.parse().ok()
    }

    fn rect(&mut self) -> Option<Rect> {
        let rect = Rect {
            left: self.number()?, top: self.number()?,
            right: self.number()?, bottom: self.number()?,
        };
        (rect.left < rect.right && rect.top < rect.bottom).then_some(rect)
    }

    fn color(&mut self) -> Option<Color> {
        Color::new(self.number()?, self.number()?, self.number()?, self.number()?)
    }

    fn blend(&mut self) -> Option<Blend> {
        match self.number::<u8>()? {
            1 => Some(Blend::Source),
            3 => Some(Blend::SourceOver),
            _ => None,
        }
    }

    fn translation(&mut self) -> Option<(i32, i32)> {
        let mut matrix = [0_i32; 9];
        for entry in &mut matrix {
            *entry = self.number()?;
        }
        match matrix {
            [1, 0, x, 0, 1, y, 0, 0, 1] => Some((x, y)),
            _ => None,
        }
    }
}

fn translate(rect: Rect, x: i32, y: i32) -> Option<Rect> {
    Some(Rect {
        left: rect.left.checked_add(x)?, top: rect.top.checked_add(y)?,
        right: rect.right.checked_add(x)?, bottom: rect.bottom.checked_add(y)?,
    })
}

struct Quad {
    rect: Rect,
    clip: Rect,
    opacity: f32,
    blend: Blend,
}

impl Quad {
    fn decode(fields: &mut Fields<'_>, size: (u32, u32)) -> Option<Self> {
        if (fields.number()?, fields.number()?) != size { return None; }
        let rect = fields.rect()?;
        let clip = fields.rect()?;
        let (x, y) = fields.translation()?;
        let rect = translate(rect, x, y)?;
        let opacity = fields.number()?;
        if !(0.0..=1.0).contains(&opacity) { return None; }
        Some(Self { rect, clip, opacity, blend: fields.blend()? })
    }

    fn draw<'a>(self, kind: &str, fields: &mut Fields<'_>, ops: &mut Vec<PaintOp>,
        lines: &mut impl Iterator<Item = (usize, &'a str)>) -> Option<()> {
        let Self { rect, clip, opacity, blend } = self;
        ops.extend([PaintOp::Save, PaintOp::ClipRect(clip)]);
        match kind {
            "solid" => {
                let mut color = fields.color()?;
                color.alpha *= opacity;
                ops.push(PaintOp::DrawRect { rect, color, blend });
            }
            "tile" => {
                if opacity != 1.0 || (fields.number::<u32>()?, fields.number::<u32>()?) != (0, 0) {
                    return None;
                }
                let width = fields.number::<i32>()?;
                let height = fields.number::<i32>()?;
                if !(1..=64).contains(&width) || !(1..=64).contains(&height)
                    || rect.left.checked_add(width)? != rect.right
                    || rect.top.checked_add(height)? != rect.bottom
                {
                    return None;
                }
                let pixels = fields.0.next()?;
                if !pixels.bytes().all(|b| b.is_ascii_hexdigit()) || pixels.len() != (width * height * 8) as usize {
                    return None;
                }
                let tile = replay_tile(width as u32, height as u32, lines)?;
                for (index, pixel) in tile.pixels().as_chunks::<4>().0.iter().enumerate() {
                    let start = index * 8;
                    let expected = u32::from_str_radix(&pixels[start..start + 8], 16).ok()?;
                    if *pixel != expected.to_be_bytes() || pixel[3] != 255 { return None; }
                }
                for (y, row) in tile.pixels().chunks_exact(width as usize * 4).enumerate() {
                    let top = rect.top + y as i32;
                    let mut left = rect.left;
                    for run in row.as_chunks::<4>().0.chunk_by(|a, b| a == b) {
                        let [r, g, b, _] = run[0];
                        let channel = |byte: u8| f32::from(byte) / 255.0;
                        let color = Color::new(channel(r), channel(g), channel(b), opacity)?;
                        let right = left + run.len() as i32;
                        let rect = Rect { left, top, right, bottom: top + 1 };
                        ops.push(PaintOp::DrawRect { rect, color, blend });
                        left = right;
                    }
                }
            }
            _ => return None,
        }
        ops.push(PaintOp::Restore);
        Some(())
    }
}

fn replay_tile<'a>(width: u32, height: u32, lines: &mut impl Iterator<Item = (usize, &'a str)>) -> Option<Image> {
    let mut ops = Vec::new();
    for (_, line) in lines {
        if line == "finish" {
            return crate::replay(width, height, &ops).ok();
        }
        let mut fields = Fields(line.split_ascii_whitespace());
        if fields.0.next()? != "rect" { return None; }
        let rect = fields.rect()?;
        let clip = fields.rect()?;
        let color = fields.color()?;
        let blend = fields.blend()?;
        let rect = translate(rect, fields.number()?, fields.number()?)?;
        if fields.0.next().is_some() { return None; }
        ops.extend([PaintOp::Save, PaintOp::ClipRect(clip),
            PaintOp::DrawRect { rect, color, blend }, PaintOp::Restore]);
    }
    None
}

/// Replay one observed Viz software frame up to 64×64 with integer translations,
/// rectangular device clips, solid fills and unscaled opaque RGBA tiles.
/// Tile pixels come from replaying the renderer's rectangle draws. Each tile
/// must match the resource read by Viz before composition.
///
/// ```
/// # fn main() -> Result<(), raster_2d::InvalidFrame> {
/// let frame = "quad 1 1 0 0 1 1 0 0 1 1 1 0 0 0 1 0 0 0 1 1 1\nsolid 1 0 0 1\nend\n";
/// assert_eq!(raster_2d::replay_frame(frame)?.pixels(), &[255, 0, 0, 255]);
/// # Ok(())
/// # }
/// ```
///
/// # Errors
/// Rejects malformed, incomplete or unsupported frames and inputs over 1 MiB.
pub fn replay_frame(frame: &str) -> Result<Image, InvalidFrame> {
    let first = InvalidFrame { line: 1 };
    if frame.len() > 1024 * 1024 { return Err(first); }
    let mut header = Fields(frame.split_ascii_whitespace());
    if header.0.next() != Some("quad") { return Err(first); }
    let size = (header.number().ok_or(first)?, header.number().ok_or(first)?);
    if !(1..=64).contains(&size.0) || !(1..=64).contains(&size.1) { return Err(first); }
    let mut ops = Vec::new();
    let mut pending = None;
    let mut lines = frame.lines().enumerate();
    while let Some((index, line)) = lines.next() {
        let error = InvalidFrame { line: index + 1 };
        let mut fields = Fields(line.split_ascii_whitespace());
        let kind = fields.0.next().ok_or(error)?;
        if kind == "end" {
            if pending.is_some() || fields.0.next().is_some() || lines.next().is_some() {
                return Err(error);
            }
            return crate::replay(size.0, size.1, &ops).map_err(|_| first);
        }
        if let Some(quad) = pending.take() {
            Quad::draw(quad, kind, &mut fields, &mut ops, &mut lines).ok_or(error)?;
        } else if kind == "quad" {
            pending = Some(Quad::decode(&mut fields, size).ok_or(error)?);
        } else {
            return Err(error);
        }
        if fields.0.next().is_some() { return Err(error); }
    }
    Err(InvalidFrame { line: frame.lines().count() + 1 })
}
