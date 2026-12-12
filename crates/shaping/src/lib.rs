//! OpenType shaping and glyph metrics for a single font and text run.
//!
//! ```no_run
//! use shaping::{Direction, FontFace, TextRun};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let bytes = std::fs::read("font.ttf")?;
//! let face = FontFace::try_new(&bytes, 0)?;
//! let instance = face.instance(&[])?;
//! let glyphs = instance.shape(TextRun {
//!     text: "office",
//!     direction: Direction::LeftToRight,
//!     script: None,
//!     language: None,
//!     features: &[],
//! })?;
//! let advance: i64 = glyphs.iter().map(|glyph| i64::from(glyph.x_advance)).sum();
//! let advance_em = advance as f64 / f64::from(face.units_per_em());
//! # Ok(())
//! # }
//! ```

#![forbid(unsafe_code)]

use harfrust::{ShapeOptions, ShaperData, ShaperInstance, UnicodeBuffer};
use read_fonts::{FontRef, ReadError, TableProvider};
use skrifa::{AxisCollection, MetadataProvider};
use skrifa::bitmap::BitmapStrikes;
use skrifa::instance::Size;
use skrifa::metrics::GlyphMetrics;

#[doc(inline)]
pub use harfrust::{Direction, Feature, GlyphId, Language, Script, Tag, Variation};

pub struct FontFace<'data> {
    font: FontRef<'data>,
    shaper_data: ShaperData,
    units_per_em: u16,
}

impl std::fmt::Debug for FontFace<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("FontFace")
            .field("collection_index", &self.font.ttc_index())
            .field("units_per_em", &self.units_per_em)
            .finish_non_exhaustive()
    }
}

/// The caller supplies a single already segmented run. Feature ranges and output
/// clusters use byte offsets into the UTF-8 run.
#[derive(Debug)]
pub struct TextRun<'text> {
    pub text: &'text str,
    pub direction: Direction,
    pub script: Option<Script>,
    pub language: Option<Language>,
    pub features: &'text [Feature],
}

/// Positions are signed font design units. The y-axis points up.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Glyph {
    pub id: GlyphId,
    pub cluster: u32,
    pub x_advance: i32,
    pub y_advance: i32,
    pub x_offset: i32,
    pub y_offset: i32,
    pub unsafe_to_break: bool,
}

impl<'data> FontFace<'data> {
    /// Opens an SFNT face by collection index and checks its core shaping tables.
    /// Optional layout subtables are interpreted lazily by the shaper.
    ///
    /// # Errors
    /// Returns a font read error for an invalid face index, header, or required
    /// metrics or mapping table.
    pub fn try_new(data: &'data [u8], face_index: u32) -> Result<Self, ReadError> {
        let font = FontRef::from_index(data, face_index)?;
        let units_per_em = font.head()?.units_per_em();
        if !(16..=16384).contains(&units_per_em) {
            return Err(ReadError::MalformedData("head unitsPerEm out of range"));
        }
        font.cmap()?;
        font.maxp()?;
        font.hmtx()?;
        let shaper_data = ShaperData::new(&font);
        Ok(Self { font, shaper_data, units_per_em })
    }

    pub fn font(&self) -> &FontRef<'data> {
        &self.font
    }

    pub fn units_per_em(&self) -> u16 {
        self.units_per_em
    }

    pub fn axes(&self) -> AxisCollection<'_> {
        self.font.axes()
    }

    /// Returns the face's embedded bitmap strikes for use by a raster consumer.
    pub fn bitmap_strikes(&self) -> BitmapStrikes<'_> {
        self.font.bitmap_strikes()
    }

    /// Applies user-space OpenType coordinates to a face.
    ///
    /// # Errors
    /// Returns [`InvalidVariation`] for non-finite coordinates.
    pub fn instance(&self, variations: &[Variation]) -> Result<FontInstance<'_, 'data>, InvalidVariation> {
        if variations.iter().any(|setting| !setting.value.is_finite()) {
            return Err(InvalidVariation);
        }
        Ok(FontInstance {
            face: self,
            shaper_instance: ShaperInstance::from_variations(&self.font, variations.iter().copied()),
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvalidVariation;

impl std::fmt::Display for InvalidVariation {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("variation coordinate must be finite")
    }
}

impl std::error::Error for InvalidVariation {}

#[derive(Debug)]
pub struct FontInstance<'face, 'data> {
    face: &'face FontFace<'data>,
    shaper_instance: ShaperInstance,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShapeError {
    InvalidDirection,
    BufferCapacity,
}

impl std::fmt::Display for ShapeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::InvalidDirection => "a shaping direction is required",
            Self::BufferCapacity => "text exceeds the shaping buffer capacity",
        })
    }
}

impl std::error::Error for ShapeError {}

impl FontInstance<'_, '_> {
    /// Returns Fontations glyph metrics in design units at this instance's location.
    pub fn glyph_metrics(&self) -> GlyphMetrics<'_> {
        self.face.font.glyph_metrics(Size::unscaled(), self.shaper_instance.coords())
    }

    /// Returns glyphs in shaping order, including glyph zero where the face has
    /// no mapping. The caller owns run segmentation and font fallback.
    ///
    /// # Errors
    /// Returns [`ShapeError`] for an invalid direction or a run exceeding the
    /// shaping buffer's capacity.
    pub fn shape(&self, run: TextRun<'_>) -> Result<Vec<Glyph>, ShapeError> {
        if run.direction == Direction::Invalid {
            return Err(ShapeError::InvalidDirection);
        }
        let mut buffer = UnicodeBuffer::new();
        if u32::try_from(run.text.len()).is_err() || !buffer.reserve(run.text.chars().count()) {
            return Err(ShapeError::BufferCapacity);
        }
        buffer.push_str(run.text);
        buffer.set_direction(run.direction);
        if let Some(script) = run.script {
            buffer.set_script(script);
        }
        if let Some(language) = run.language {
            buffer.set_language(language);
        }
        buffer.guess_segment_properties();

        let shaper = self.face.shaper_data.shaper(&self.face.font)
            .instance(Some(&self.shaper_instance))
            .build();
        let result = shaper.shape(buffer, ShapeOptions::new().features(run.features));
        Ok(result.glyph_infos().iter().zip(result.glyph_positions()).map(|(info, position)| Glyph {
            id: GlyphId::new(info.glyph_id),
            cluster: info.cluster,
            x_advance: position.x_advance,
            y_advance: position.y_advance,
            x_offset: position.x_offset,
            y_offset: position.y_offset,
            unsafe_to_break: info.unsafe_to_break(),
        }).collect())
    }
}
