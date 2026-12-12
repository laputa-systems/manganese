//! Web-font container decoding and OpenType face sanitization.

use read_fonts::tables::glyf::Glyph;
use read_fonts::types::{GlyphId, Tag};
use read_fonts::{FontRef, TableProvider};
use std::borrow::Cow;
use std::error::Error;
use std::fmt;
use std::io;
use write_fonts::FontBuilder;

mod tables;

/// Maximum size of each input container or expanded font, in bytes.
pub const MAX_FONT_BYTES: usize = 128 * 1024 * 1024;
const MAX_TABLES: usize = 4095;

/// Reason a font could not be loaded.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum SanitizeError {
    /// The container or decoded face exceeded the byte budget.
    SizeLimit,
    /// The container, directory or face selection was invalid.
    InvalidContainer,
    /// The selected face failed OpenType validation.
    InvalidFont,
}

impl fmt::Display for SanitizeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::SizeLimit => "font exceeds the web-font byte limit",
            Self::InvalidContainer => "invalid font container or face index",
            Self::InvalidFont => "font failed OpenType sanitization",
        })
    }
}

impl Error for SanitizeError {}

/// Decode and sanitize one face from SFNT, TTC, WOFF or WOFF2.
/// The returned bytes are a standalone SFNT. Pass index zero for web fonts and
/// single-face files. Layout, variation and color tables passed through by Blink
/// still need to be parsed by the corresponding font consumer.
///
/// # Errors
///
/// Returns an error when the input exceeds the byte limit, the container or
/// face index is invalid, or OpenType validation rejects the selected face.
///
/// ```
/// # fn load_web_font(bytes: &[u8]) -> Result<Vec<u8>, font_sanitize::SanitizeError> {
/// let sfnt = font_sanitize::sanitize_face(bytes, 0)?;
/// # Ok(sfnt)
/// # }
/// ```
pub fn sanitize_face(input: &[u8], index: u32) -> Result<Vec<u8>, SanitizeError> {
    use SanitizeError::{InvalidContainer, InvalidFont, SizeLimit};

    if input.len() > MAX_FONT_BYTES {
        return Err(SizeLimit);
    }
    if matches!(input.get(..4), Some(b"wOFF" | b"wOF2")) &&
        word(input, 16).ok_or(InvalidContainer)? > MAX_FONT_BYTES
    {
        return Err(SizeLimit);
    }
    let sfnt = match input.get(..4) {
        Some(b"wOFF") => {
            Cow::Owned(decode_woff1(input).ok_or(InvalidContainer)?)
        }
        Some(b"wOF2") => {
            let size = word(input, 16).ok_or(InvalidContainer)?;
            if size < input.len() {
                return Err(InvalidContainer);
            }
            let count = halfword(input, 12).ok_or(InvalidContainer)?;
            if !(1..=MAX_TABLES).contains(&count) {
                return Err(InvalidContainer);
            }
            Cow::Owned(wuff::decompress_woff2_with_custom_brotli(input, &mut decompress_brotli)
                .map_err(|_| InvalidContainer)?)
        }
        Some(b"\0\x01\0\0" | b"OTTO" | b"true" | b"ttcf") => Cow::Borrowed(input),
        _ => return Err(InvalidContainer),
    };
    if sfnt.len() > MAX_FONT_BYTES {
        return Err(SizeLimit);
    }

    let source = FontRef::from_index(&sfnt, index).map_err(|_| InvalidContainer)?;
    let unique = check_directory(&sfnt, &source)?;
    let source = match &unique {
        Some(face) => FontRef::new(face).map_err(|_| InvalidContainer)?,
        None => source,
    };
    check_glyphs(&source).ok_or(InvalidFont)?;
    let input = tables::prepare(&source).ok_or(InvalidFont)?;
    let cleaned = verilith_font::sanitize(&input).ok_or(InvalidFont)?;
    let output = preserve_blink_tables(&source, cleaned).ok_or(InvalidFont)?;
    if output.len() > MAX_FONT_BYTES {
        return Err(SizeLimit);
    }
    Ok(output)
}

fn word(input: &[u8], offset: usize) -> Option<usize> {
    Some(u32::from_be_bytes(*input.get(offset..)?.first_chunk()?) as usize)
}

fn halfword(input: &[u8], offset: usize) -> Option<usize> {
    Some(usize::from(u16::from_be_bytes(*input.get(offset..)?.first_chunk()?)))
}

fn pad4(size: usize) -> usize {
    (size + 3) & !3
}

fn decode_woff1(input: &[u8]) -> Option<Vec<u8>> {
    let count = halfword(input, 12)?;
    let size = word(input, 16)?;
    if !(1..=MAX_TABLES).contains(&count) || size > MAX_FONT_BYTES ||
        !matches!(input.get(4..8)?, b"\0\x01\0\0" | b"OTTO" | b"true") ||
        word(input, 8)? != input.len() || halfword(input, 14)? != 0 {
        return None;
    }
    let end_of_directory = 44 + 20 * count;
    let mut sfnt_size = 12 + 16 * count;
    let mut ranges = Vec::with_capacity(count);
    let entries = input.get(44..end_of_directory)?.as_chunks::<20>().0;
    for entry in entries {
        let offset = word(entry, 4)?;
        let compressed = word(entry, 8)?;
        let expanded = word(entry, 12)?;
        if offset % 4 != 0 || compressed == 0 || compressed > expanded {
            return None;
        }
        let end = pad4(offset.checked_add(compressed)?);
        if end > input.len() {
            return None;
        }
        sfnt_size = sfnt_size.checked_add(pad4(expanded))?;
        ranges.push((offset, end));
    }
    ranges.sort_unstable();
    if sfnt_size != size || ranges.first()?.0 != end_of_directory ||
        ranges.windows(2).any(|pair| pair[0].1 > pair[1].0)
    {
        return None;
    }
    let mut end = ranges.last()?.1;
    for field in [24, 36] {
        let offset = word(input, field)?;
        if offset != 0 {
            if offset != end {
                return None;
            }
            end = pad4(offset.checked_add(word(input, field + 4)?)?);
        }
    }
    if end != pad4(input.len()) {
        return None;
    }
    let mut builder = FontBuilder::new();
    for entry in entries {
        let tag = Tag::new(entry.first_chunk()?);
        if !retained_table(tag.to_be_bytes()) {
            continue;
        }
        let offset = word(entry, 4)?;
        let compressed = word(entry, 8)?;
        let expanded = word(entry, 12)?;
        let data = input.get(offset..offset + compressed)?;
        if compressed == expanded {
            builder.add_raw(tag, data);
        } else {
            builder.add_raw(tag, inflate(data, expanded)?);
        }
    }
    Some(builder.build())
}

fn check_directory(data: &[u8], font: &FontRef<'_>) -> Result<Option<Vec<u8>>, SanitizeError> {
    use SanitizeError::InvalidContainer;
    let directory = font.table_directory().table_records();
    if !(1..=MAX_TABLES).contains(&directory.len()) {
        return Err(InvalidContainer);
    }
    let directory_start = match font.ttc_index() {
        Some(index) => {
            if !matches!(word(data, 4), Some(0x0001_0000 | 0x0002_0000)) ||
                word(data, 8).ok_or(InvalidContainer)? > 0x10000 {
                return Err(InvalidContainer);
            }
            word(data, 12 + 4 * index as usize).ok_or(InvalidContainer)?
        }
        None => 0,
    };
    let directory_size = 12 + 16 * directory.len();
    let directory_end = directory_start + directory_size;
    let mut ranges = Vec::with_capacity(directory.len());
    let mut tags = Vec::with_capacity(directory.len());
    for table in directory {
        let offset = table.offset() as usize;
        let length = table.length() as usize;
        let end = offset.checked_add(length).ok_or(InvalidContainer)?;
        if offset < directory_size || end > data.len() || offset % 4 != 0 || length == 0 ||
            (offset < directory_end && end > directory_start)
        {
            return Err(InvalidContainer);
        }
        ranges.push((offset, end));
        tags.push(table.tag());
    }
    ranges.sort_unstable();
    tags.sort_unstable();
    if ranges.windows(2).any(|pair| pair[0].1 > pair[1].0) {
        return Err(InvalidContainer);
    }
    if !tags.windows(2).any(|pair| pair[0] == pair[1]) {
        return Ok(None);
    }
    // OTS checks every range before selecting the last entry for each tag.
    let mut builder = FontBuilder::new();
    for table in directory {
        let start = table.offset() as usize;
        builder.add_raw(table.tag(), data.get(start..start + table.length() as usize).ok_or(InvalidContainer)?);
    }
    Ok(Some(builder.build()))
}

fn check_glyphs(font: &FontRef<'_>) -> Option<()> {
    if font.table_data(Tag::new(b"glyf")).is_none() {
        return Some(());
    }
    let glyf = font.glyf().ok()?;
    let loca = font.loca(None).ok()?;
    let count = font.maxp().ok()?.num_glyphs();
    for index in 0..count {
        let Some(glyph) = loca.get_glyf(GlyphId::from(index), &glyf).ok()? else {
            continue;
        };
        let bounds = (glyph.x_min(), glyph.y_min(), glyph.x_max(), glyph.y_max());
        if (bounds.0 > bounds.2 || bounds.1 > bounds.3) && bounds != (32767, 32767, -32767, -32767) {
            return None;
        }
        let Glyph::Simple(glyph) = glyph else { continue };
        let Some(last) = glyph.end_pts_of_contours().last() else {
            continue;
        };
        let count = usize::from(last.get()) + 1;
        let mut point = 0;
        let mut flags = glyph.glyph_data();
        while point < count {
            let (&flag, remaining) = flags.split_first()?;
            flags = remaining;
            if flag & 0x80 != 0 || (flag & 0x40 != 0 && point != 0) {
                return None;
            }
            point += 1;
            if flag & 0x08 != 0 {
                let (&repeat, remaining) = flags.split_first()?;
                if repeat == 0 {
                    return None;
                }
                flags = remaining;
                point += usize::from(repeat);
            }
        }
        if point != count {
            return None;
        }
    }
    Some(())
}

fn retained_table(tag: [u8; 4]) -> bool {
    blink_passes_through(tag) || matches!(&tag,
        b"maxp" | b"head" | b"OS/2" | b"cmap" | b"hhea" | b"hmtx" | b"name" | b"post" |
        b"loca" | b"glyf" | b"CFF " | b"VDMX" | b"hdmx" | b"gasp" | b"cvt " | b"fpgm" |
        b"prep" | b"LTSH" | b"VORG" | b"kern" | b"vhea" | b"vmtx" | b"MATH")
}

fn blink_passes_through(tag: [u8; 4]) -> bool {
    matches!(&tag, b"CBDT" | b"CBLC" | b"COLR" | b"CPAL" | b"CFF2" | b"sbix" | b"STAT" |
        b"BASE" | b"GDEF" | b"GPOS" | b"GSUB" | b"avar" | b"cvar" | b"fvar" | b"gvar" |
        b"HVAR" | b"MVAR" | b"VVAR")
}

fn preserve_blink_tables(source: &FontRef<'_>, cleaned: Vec<u8>) -> Option<Vec<u8>> {
    let mut builder = FontBuilder::new();
    let mut count = 0;
    let mut size = 12;
    for record in source.table_directory().table_records() {
        let tag = record.tag();
        if blink_passes_through(tag.to_be_bytes()) {
            let data = source.table_data(tag)?.as_bytes();
            builder.add_raw(tag, data);
            count += 1;
            size += 16 + pad4(data.len());
        }
    }
    if count == 0 {
        return Some(cleaned);
    }
    let rebuilt = FontRef::new(&cleaned).ok()?;
    for record in rebuilt.table_directory().table_records() {
        let tag = record.tag();
        if !blink_passes_through(tag.to_be_bytes()) {
            let data = rebuilt.table_data(tag)?.as_bytes();
            builder.add_raw(tag, data);
            count += 1;
            size += 16 + pad4(data.len());
        }
    }
    (count <= MAX_TABLES && size <= MAX_FONT_BYTES).then(|| builder.build())
}

fn inflate(data: &[u8], limit: usize) -> Option<Vec<u8>> {
    let mut output = vec![0; limit];
    let (result, status) = zlib_rs::decompress_slice(&mut output, data, zlib_rs::InflateConfig::default());
    if status != zlib_rs::ReturnCode::Ok || result.len() != limit {
        return None;
    }
    Some(output)
}

fn decompress_brotli(mut data: &[u8], limit: usize) -> Result<Vec<u8>, Box<dyn Error>> {
    if limit > MAX_FONT_BYTES {
        return Err(SanitizeError::SizeLimit.into());
    }
    let mut output = vec![0; limit];
    let mut remaining = output.as_mut_slice();
    rust_brotli::BrotliDecompress(&mut data, &mut remaining)?;
    if !remaining.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "short WOFF2 Brotli stream").into());
    }
    Ok(output)
}
