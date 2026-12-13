use std::str::{FromStr, SplitAsciiWhitespace};

use crate::{Content, Filter, Frame, InvalidFrame, Layer, LayerTransform, MAX_LAYERS, MAX_PASSES, MAX_TILES, PictureRect, Rect, RenderPass, Rgba, SoftwareSurface, tile_count, tiles};

struct Fields<'a>(SplitAsciiWhitespace<'a>);

impl Fields<'_> {
    fn word(&mut self) -> Result<&str, InvalidFrame> {
        self.0.next().ok_or(InvalidFrame)
    }

    fn number<T: FromStr>(&mut self) -> Result<T, InvalidFrame> {
        self.word()?.parse().map_err(|_| InvalidFrame)
    }

    fn rect(&mut self) -> Result<Rect, InvalidFrame> {
        Rect::from_size([self.number()?, self.number()?], [self.number()?, self.number()?])
    }

    fn count(&mut self, max: usize) -> Result<usize, InvalidFrame> {
        let count = self.number()?;
        if count > max { Err(InvalidFrame) } else { Ok(count) }
    }

    fn color(&mut self) -> Result<Rgba, InvalidFrame> {
        Ok([self.number()?, self.number()?, self.number()?, self.number()?])
    }

    fn layer(&mut self) -> Result<Layer, InvalidFrame> {
        let parent = self.number::<usize>()?.checked_sub(1);
        let transform = LayerTransform {
            translation: [self.number()?, self.number()?],
            scale: [self.number()?, self.number()?],
            quarter_turns: self.number()?,
        };
        let scroll = [self.number()?, self.number()?];
        let clip = match self.number::<u8>()? {
            0 => None,
            1 => Some(self.rect()?),
            _ => return Err(InvalidFrame),
        };
        let opacity = self.number()?;
        let content = match self.word()? {
            "empty" => Content::Empty,
            "solid" => Content::Solid { bounds: self.rect()?, color: self.color()? },
            "picture" => {
                let bounds = self.rect()?;
                let tile_side = self.number()?;
                let side = u32::from(tile_side);
                let colors = [self.color()?, self.color()?];
                if tile_count(bounds, side)? > MAX_TILES || colors.iter().any(|color| color[3] != 255) {
                    return Err(InvalidFrame);
                }
                let paints = tiles(bounds, side).map(|tile| {
                    let parity = ((tile.x - bounds.x + tile.y - bounds.y) as u32 / side % 2) as usize;
                    let [r, g, b, _] = colors[parity];
                    PictureRect { bounds: tile, rgb: [r, g, b] }
                }).collect();
                Content::Picture { bounds, tile_side, paints }
            }
            "pass" => Content::Pass {
                index: self.number()?,
                origin: [self.number()?, self.number()?],
                filter: match self.word()? {
                    "none" => Filter::None,
                    "black" => Filter::BrightnessZero,
                    _ => return Err(InvalidFrame),
                },
            },
            _ => return Err(InvalidFrame),
        };
        Ok(Layer { parent, transform, clip, scroll, opacity, content })
    }

    fn frame(&mut self) -> Result<Frame, InvalidFrame> {
        let damage = self.rect()?;
        let count = self.count(MAX_PASSES)?;
        let mut passes = Vec::with_capacity(count);
        for _ in 0..count {
            let size = [self.number()?, self.number()?];
            let count = self.count(MAX_LAYERS)?;
            let layers = (0..count).map(|_| self.layer()).collect::<Result<_, _>>()?;
            passes.push(RenderPass { size, layers });
        }
        Ok(Frame { damage, passes })
    }
}

/// Runs one bounded MGB1 compositor payload, returning concatenated RGBA8 frames.
///
/// # Errors
/// Rejects a malformed or unsupported payload or a frame that cannot be drawn.
pub fn render_request(request: &str) -> Result<Vec<u8>, InvalidFrame> {
    if !request.is_ascii() || request.len() > 128 * 1024 {
        return Err(InvalidFrame);
    }
    let mut fields = Fields(request.split_ascii_whitespace());
    let mut surface = SoftwareSurface::new([fields.number()?, fields.number()?])?;
    let count = fields.count(4)?;
    if count == 0 {
        return Err(InvalidFrame);
    }
    let mut output = Vec::new();
    for _ in 0..count {
        surface.submit(&fields.frame()?)?;
        output.extend_from_slice(surface.pixels().ok_or(InvalidFrame)?);
    }
    if fields.0.next().is_some() {
        return Err(InvalidFrame);
    }
    Ok(output)
}
