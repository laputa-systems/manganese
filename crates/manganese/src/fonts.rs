use std::collections::btree_map::{BTreeMap, Entry};

use glyph_masks::{GlyphMask, MaskFormat, QuarterPixel, SubpixelOffset, rasterize};
use glyph_outlines::{Face, GlyphId, Hinting, Scaler};
use shaping::{Direction, FontFace, FontInstance, TextRun};
use web_page::text::{Error, Font, Glyph, Mask, Masks, Metrics, Result};

const SIZE: f32 = 16.;

pub struct Fonts {
    face: FontFace<'static>,
    outlines: Face<'static>,
}

impl Fonts {
    pub fn load() -> Result<Self> {
        let matched = font_match::match_family("Noto Sans", font_match::Style::REGULAR)
            .ok_or(Error::Unsupported("missing default font"))?;
        let face = FontFace::try_new(matched.bytes(), matched.face_index())
            .map_err(|_| Error::Unsupported("invalid default font"))?;
        let outlines = Face::from_font(face.font().clone());
        Ok(Self { face, outlines })
    }

    pub fn frame(&self) -> Result<impl Font + Masks + '_> {
        let scaler = self.outlines.scale(SIZE, &[], Hinting::Light).map_err(|_| Error::Limit)?;
        let metrics = scaler.metrics();
        let baseline = f64::from(metrics.ascent.round());
        let line_height = baseline + f64::from((-metrics.descent).round() + metrics.leading.round());
        let space = self.outlines.glyph_id(' ').and_then(|glyph| scaler.linear_advance(glyph))
            .ok_or(Error::Unsupported("missing space"))?;
        Ok(Frame {
            font: self.face.instance(&[]).map_err(|_| Error::Unsupported("default font variation"))?,
            unit: f64::from(SIZE) / f64::from(self.face.units_per_em()),
            metrics: Metrics { baseline, line_height, space_advance: f64::from(space) },
            scaler,
            run: Vec::new(),
            masks: BTreeMap::new(),
        })
    }
}

struct Frame<'a> {
    font: FontInstance<'a, 'static>,
    unit: f64,
    metrics: Metrics,
    scaler: Scaler<'a, 'static>,
    run: Vec<Glyph>,
    masks: BTreeMap<(u32, u8), GlyphMask>,
}

impl Font for Frame<'_> {
    fn metrics(&self) -> Result<Metrics> { Ok(self.metrics) }

    fn shape(&mut self, word: &str) -> Result<&[Glyph]> {
        let run = self.font.shape(TextRun {
            text: word,
            direction: Direction::LeftToRight,
            language: None,
            script: None,
            features: &[],
        }).map_err(|_| Error::Limit)?;
        self.run.clear();
        self.run.extend(run.into_iter().map(|glyph| Glyph {
            id: glyph.id.to_u32(),
            advance: self.unit * f64::from(glyph.x_advance),
            x_offset: self.unit * f64::from(glyph.x_offset),
            y_offset: -self.unit * f64::from(glyph.y_offset),
        }));
        Ok(&self.run)
    }
}

impl Masks for Frame<'_> {
    fn mask(&mut self, id: u32, quarter_x: u8) -> Result<Mask<'_>> {
        let glyph = match self.masks.entry((id, quarter_x)) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let x = match quarter_x {
                    0 => QuarterPixel::Zero,
                    1 => QuarterPixel::OneQuarter,
                    2 => QuarterPixel::Half,
                    3 => QuarterPixel::ThreeQuarters,
                    _ => return Err(Error::Limit),
                };
                let offset = SubpixelOffset { x, y: QuarterPixel::Zero };
                let glyph = rasterize(&self.scaler, GlyphId::new(id), MaskFormat::Grayscale, offset)
                    .map_err(|_| Error::Unsupported("glyph outline"))?;
                entry.insert(glyph)
            }
        };
        let glyph_masks::Bounds { left, top, width, height } = glyph.bounds();
        Ok(Mask { left, top, width, height, coverage: glyph.pixels() })
    }
}
