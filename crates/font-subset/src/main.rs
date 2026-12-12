use font_subset::{GlyphMapping, GlyphNumbering, Subset, subset};
use read_fonts::types::{GlyphId, Tag};
use read_fonts::{FontRef, TableProvider};
use std::io::{self, Read, Write};

const MAX_RECORD: usize = 1 << 20;

fn observation(subset: &Subset) -> Option<Vec<u8>> {
    let font = FontRef::new(&subset.sfnt).ok()?;
    let head = font.head().ok()?;
    let hhea = font.hhea().ok()?;
    let hmtx = font.hmtx().ok()?;
    let loca = font.loca(None).ok()?;
    let glyf = font.table_data(Tag::new(b"glyf"))?.as_bytes();
    let mut output = vec![1];
    output.extend(head.units_per_em().to_be_bytes());
    output.extend(hhea.ascender().to_be_bytes());
    output.extend(hhea.descender().to_be_bytes());
    output.extend(hhea.line_gap().to_be_bytes());
    output.extend(font.maxp().ok()?.num_glyphs().to_be_bytes());
    output.extend(u16::try_from(subset.glyph_map.len()).ok()?.to_be_bytes());
    for &GlyphMapping { original: old, subset: new } in &subset.glyph_map {
        let glyph = GlyphId::from(new);
        let start = loca.get_raw(usize::from(new))? as usize;
        let end = loca.get_raw(usize::from(new) + 1)? as usize;
        let bytes = glyf.get(start..end)?;
        let length = bytes.iter().rposition(|&byte| byte != 0).map_or(0, |i| i + 1);
        output.extend(old.to_be_bytes());
        output.extend(new.to_be_bytes());
        output.extend(hmtx.advance(glyph)?.to_be_bytes());
        output.extend(hmtx.side_bearing(glyph)?.to_be_bytes());
        output.extend(u32::try_from(length).ok()?.to_be_bytes());
        output.extend(&bytes[..length]);
    }
    let mut mappings: Vec<_> = font.cmap().ok().and_then(|cmap| cmap.best_subtable())
        .into_iter().flat_map(|(_, _, table)| table.iter())
        .filter(|(_, glyph)| *glyph != GlyphId::NOTDEF).collect();
    mappings.sort_unstable();
    output.extend(u32::try_from(mappings.len()).ok()?.to_be_bytes());
    for (codepoint, glyph) in mappings {
        output.extend(codepoint.to_be_bytes());
        output.extend(u16::try_from(glyph.to_u32()).ok()?.to_be_bytes());
    }
    Some(output)
}

fn record(input: &[u8], raw: bool) -> Option<Vec<u8>> {
    let (header, payload) = input.split_at_checked(7)?;
    let numbering = match header[0] {
        0 => GlyphNumbering::Compact,
        1 => GlyphNumbering::Preserve,
        _ => return None,
    };
    let face = u32::from(u16::from_be_bytes([header[1], header[2]]));
    let glyph_count = usize::from(u16::from_be_bytes([header[3], header[4]]));
    let character_count = usize::from(u16::from_be_bytes([header[5], header[6]]));
    let (glyph_bytes, payload) = payload.split_at_checked(glyph_count * 2)?;
    let (character_bytes, font) = payload.split_at_checked(character_count * 4)?;
    let glyphs: Vec<_> = glyph_bytes.as_chunks::<2>().0.iter().copied().map(u16::from_be_bytes).collect();
    let characters: Vec<_> = character_bytes.as_chunks::<4>().0.iter()
        .map(|bytes| char::from_u32(u32::from_be_bytes(*bytes))).collect::<Option<_>>()?;
    let result = subset(font, face, &glyphs, &characters, numbering).ok()?;
    if raw {
        return Some(result.sfnt);
    }
    observation(&result)
}

fn main() -> io::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let raw = match args.next() {
        None => false,
        Some(arg) if arg == "--sfnt" && args.next().is_none() => true,
        _ => return Err(io::Error::other("expected zero arguments or --sfnt")),
    };
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut header = [0; 4];
    input.read_exact(&mut header)?;
    if &header != b"MGB1" {
        return Err(io::Error::other("invalid MGB1 header"));
    }
    output.write_all(&header)?;
    output.flush()?;
    while input.read(&mut header[..1])? != 0 {
        input.read_exact(&mut header[1..])?;
        let len = u32::from_be_bytes(header) as usize;
        if len > MAX_RECORD {
            return Err(io::Error::other("oversize subset request"));
        }
        let mut request = vec![0; len];
        input.read_exact(&mut request)?;
        let response = record(&request, raw).unwrap_or_else(|| vec![0]);
        let len = u32::try_from(response.len()).map_err(io::Error::other)?;
        output.write_all(&len.to_be_bytes())?;
        output.write_all(&response)?;
        output.flush()?;
    }
    Ok(())
}
