//! Subset a selected TrueType face for glyph embedding or nominal Unicode coverage.

use read_fonts::collections::IntSet;
use read_fonts::types::{GlyphId, Tag};
use read_fonts::{FontRef, TableProvider};
use skera::{Plan, SubsetFlags};
use std::{error::Error, fmt};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GlyphNumbering {
    Compact,
    Preserve,
}

#[derive(Debug)]
pub struct Subset {
    /// Standalone SFNT for the selected face.
    pub sfnt: Vec<u8>,
    /// Original and subset glyph IDs in original glyph order, including composite components.
    pub glyph_map: Vec<GlyphMapping>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GlyphMapping {
    pub original: u16,
    pub subset: u16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SubsetError {
    InvalidFace,
    UnsupportedFace,
    InvalidGlyph(u16),
    Serialization,
}

impl fmt::Display for SubsetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidFace => f.write_str("invalid TrueType face or collection index"),
            Self::UnsupportedFace => f.write_str("subsetting requires a TrueType outline font without color or bitmap strikes"),
            Self::InvalidGlyph(id) => write!(f, "glyph {id} is outside the face"),
            Self::Serialization => f.write_str("failed to serialize the TrueType subset"),
        }
    }
}

impl Error for SubsetError {}

/// Extract a TrueType face from an SFNT or TTC, selecting glyph IDs and Unicode scalars.
///
/// Face indices are zero-based. Missing Unicode scalars are ignored. Selecting glyph zero
/// preserves its outline. The subset retains hinting and omits shaping tables. PDF callers
/// should pass glyph IDs from an already-shaped run. Font loaders should sanitize incoming
/// web fonts before subsetting and select Unicode scalars for nominal character coverage.
/// Glyph-only subsets with no Unicode coverage can omit the cmap.
///
/// # Errors
///
/// Returns an error for an unreadable face, an unsupported outline or image format, an
/// out-of-range glyph, or a subset that cannot be serialized.
///
/// ```
/// # fn example(font: &[u8]) -> Result<Vec<u8>, font_subset::SubsetError> {
/// use font_subset::{GlyphNumbering, subset};
///
/// let selected = subset(font, 0, &[], &['A', 'é'], GlyphNumbering::Compact)?;
/// # Ok(selected.sfnt)
/// # }
/// ```
pub fn subset(
    data: &[u8],
    face_index: u32,
    glyphs: &[u16],
    characters: &[char],
    numbering: GlyphNumbering,
) -> Result<Subset, SubsetError> {
    let font = FontRef::from_index(data, face_index).map_err(|_| SubsetError::InvalidFace)?;
    let count = font.maxp().map_err(|_| SubsetError::InvalidFace)?.num_glyphs();
    let head = font.head().map_err(|_| SubsetError::InvalidFace)?;
    if count == 0 || !(16..=16384).contains(&head.units_per_em()) {
        return Err(SubsetError::InvalidFace);
    }
    let color_or_bitmap = [b"COLR", b"CBDT", b"CBLC", b"EBDT", b"EBLC", b"sbix", b"SVG "];
    if font.glyf().is_err() || color_or_bitmap.iter().any(|tag| font.table_data(Tag::new(tag)).is_some()) {
        return Err(SubsetError::UnsupportedFace);
    }
    let loca = font.loca(None).map_err(|_| SubsetError::InvalidFace)?;
    let glyf = font.table_data(Tag::new(b"glyf")).ok_or(SubsetError::InvalidFace)?;
    let end = loca.get_raw(usize::from(count)).ok_or(SubsetError::InvalidFace)? as usize;
    if end > glyf.len() || !loca.all_offsets_are_ascending() || font.hmtx().is_err() || font.cmap().is_err() {
        return Err(SubsetError::InvalidFace);
    }
    if let Some(&glyph) = glyphs.iter().find(|&&glyph| glyph >= count) {
        return Err(SubsetError::InvalidGlyph(glyph));
    }
    let mut flags = SubsetFlags::SUBSET_FLAGS_NO_BIDI_CLOSURE;
    if numbering == GlyphNumbering::Preserve {
        flags |= SubsetFlags::SUBSET_FLAGS_RETAIN_GIDS;
    }
    if glyphs.contains(&0) {
        flags |= SubsetFlags::SUBSET_FLAGS_NOTDEF_OUTLINE;
    }
    let drop_tables = skera::DEFAULT_DROP_TABLES.iter().copied().chain(
        [b"GSUB", b"GPOS", b"GDEF", b"BASE", b"MATH"].into_iter().map(Tag::new)
    ).collect();
    let plan = Plan::new(
        &glyphs.iter().copied().map(GlyphId::from).collect(),
        &characters.iter().copied().map(u32::from).collect(),
        &font,
        flags,
        &drop_tables,
        &IntSet::empty(),
        &IntSet::empty(),
        &(0..=6).map(Into::into).collect(),
        &std::iter::once(0x0409).collect(),
    );
    let sfnt = skera::subset_font(&font, &plan).map_err(|_| SubsetError::Serialization)?;
    let mut glyph_map = Vec::new();
    for (old, new) in plan.old_to_new_glyph_mapping() {
        let old = u16::try_from(old.to_u32()).map_err(|_| SubsetError::Serialization)?;
        let new = u16::try_from(new.to_u32()).map_err(|_| SubsetError::Serialization)?;
        glyph_map.push(GlyphMapping { original: old, subset: new });
    }
    glyph_map.sort_unstable_by_key(|mapping| mapping.original);
    Ok(Subset { sfnt, glyph_map })
}
