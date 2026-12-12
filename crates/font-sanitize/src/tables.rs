use super::{FontBuilder, FontRef, Tag, halfword, word};
use std::collections::BTreeSet;

pub(super) fn prepare(font: &FontRef<'_>) -> Option<Vec<u8>> {
    let table = |tag| font.table_data(Tag::new(tag)).map(|data| data.as_bytes());
    let maxp = table(b"maxp")?;
    let glyphs = halfword(maxp, 4)?;
    if glyphs == 0 || halfword(maxp, 0)? > 1 ||
        (halfword(maxp, 0)? == 1 && (maxp.len() < 32 || halfword(maxp, 14)? > 3)) ||
        halfword(table(b"head")?, 0)? != 1 || halfword(table(b"OS/2")?, 0)? > 5 ||
        (table(b"vmtx").is_some() && table(b"vhea").is_none())
    {
        return None;
    }
    let name = table(b"name")?;
    let start = halfword(name, 4)?;
    if halfword(name, 0)? > 1 || start > name.len() || start < 6 + 12 * halfword(name, 2)? {
        return None;
    }
    if let Some(gasp) = table(b"gasp")
        && halfword(gasp, 0)? <= 1 && gasp.len() < 4 + 4 * halfword(gasp, 2)?
    {
        return None;
    }
    check_post(table(b"post")?, glyphs)?;
    let cmap = prepare_cmap(table(b"cmap")?, glyphs)?;
    let mut core = FontBuilder::new();
    core.add_raw(Tag::new(b"cmap"), cmap);
    for record in font.table_directory().table_records() {
        let tag = record.tag();
        let data = font.table_data(tag)?.as_bytes();
        match &tag.to_be_bytes() {
            b"cmap" | b"GDEF" | b"GPOS" | b"GSUB" => continue,
            b"head" | b"maxp" if halfword(data, 0)? == 1 && halfword(data, 2)? != 0 => {
                let mut normalized = data.to_vec();
                normalized[2..4].fill(0);
                core.add_raw(tag, normalized);
            }
            _ => {
                core.add_raw(tag, data);
            }
        }
    }
    Some(core.build())
}

fn check_post(data: &[u8], glyphs: usize) -> Option<()> {
    data.get(..32)?;
    match word(data, 0)? {
        0x10000 | 0x30000 => return Some(()),
        0x20000 => (),
        _ => return None,
    }
    let count = halfword(data, 32)?;
    if count == 0 && glyphs <= 258 {
        return Some(());
    }
    if count != glyphs {
        return None;
    }
    let end = 34 + 2 * count;
    let mut strings = data.get(end..)?;
    let mut names = 258;
    while let Some((&length, rest)) = strings.split_first() {
        let (name, remaining) = rest.split_at_checked(usize::from(length))?;
        if name.contains(&0) {
            return None;
        }
        names += 1;
        strings = remaining;
    }
    (34..end).step_by(2).all(|offset| halfword(data, offset).is_some_and(|id| id < names)).then_some(())
}

fn prepare_cmap(data: &[u8], glyphs: usize) -> Option<Vec<u8>> {
    if halfword(data, 0)? != 0 {
        return None;
    }
    let end = 4 + 8 * halfword(data, 2)?;
    let mut ranges = BTreeSet::new();
    let mut bmp = BTreeSet::new();
    let mut supported = false;
    for record in data.get(4..end)?.as_chunks::<8>().0 {
        let offset = word(record, 4)?;
        if offset < end {
            return None;
        }
        let sub = data.get(offset..)?;
        let format = halfword(sub, 0)?;
        let length = match format {
            0 | 4 => halfword(sub, 2)?,
            12 | 13 => word(sub, 4)?,
            14 => word(sub, 2)?,
            _ => continue,
        };
        let limit = offset.checked_add(length)?;
        if length == 0 || limit > data.len() {
            return None;
        }
        ranges.insert((offset, limit));
        match (halfword(record, 0)?, halfword(record, 2)?, format) {
            (0, 0 | 1 | 3, 4) | (3, 0 | 1, 4) => {
                bmp.insert((offset, limit));
                supported = true;
            }
            (0, 3 | 4, 12) | (3, 10, 12 | 13) => supported = true,
            _ => (),
        }
    }
    let mut previous = end;
    for (start, limit) in ranges {
        if start < previous {
            return None;
        }
        previous = limit;
    }
    if !supported {
        return None;
    }
    let mut result = data.to_vec();
    for (start, limit) in bmp {
        prepare_segments(&mut result[start..limit], glyphs)?;
    }
    Some(result)
}

fn prepare_segments(data: &mut [u8], glyphs: usize) -> Option<()> {
    let double = halfword(data, 6)?;
    let count = double / 2;
    let selector = count.checked_ilog2()? as usize;
    let search = 2 << selector;
    if double % 2 != 0 || halfword(data, 4)? != 0 || halfword(data, 8)? != search ||
        halfword(data, 10)? != selector || halfword(data, 12)? != double - search ||
        halfword(data, 14 + double)? != 0
    {
        return None;
    }
    let mut segments = Vec::with_capacity(count);
    let mut previous = None;
    for i in 0..count {
        let end = halfword(data, 14 + 2 * i)?;
        let start = halfword(data, 16 + double + 2 * i)?;
        let delta = halfword(data, 16 + 2 * double + 2 * i)?;
        let pos = 16 + 3 * double + 2 * i;
        let mut offset = halfword(data, pos)?;
        if i + 1 == count {
            if start != 65535 || end != 65535 {
                return None;
            }
            if offset % 2 != 0 {
                offset = 0;
                data[pos..pos + 2].fill(0);
            }
        }
        if offset % 2 != 0 || previous.is_some_and(|last| last >= start || last >= end) {
            return None;
        }
        previous = Some(end);
        // OTS visits no code points in reversed ranges. Omit them from the rebuilt mapping.
        if start > end {
            continue;
        }
        for point in start..=end {
            let glyph = if offset == 0 {
                (point + delta) & 0xffff
            } else {
                halfword(data, pos + offset + 2 * (point - start))?
            };
            if glyph >= glyphs {
                return None;
            }
        }
        segments.push((start, end, delta, offset, pos));
    }
    if segments.len() != count {
        let mut put = |pos: usize, value: usize| -> Option<()> {
            data.get_mut(pos..pos + 2)?.copy_from_slice(&u16::try_from(value).ok()?.to_be_bytes());
            Some(())
        };
        let width = 2 * segments.len();
        let selector = segments.len().checked_ilog2()? as usize;
        put(6, width)?;
        put(8, 2 << selector)?;
        put(10, selector)?;
        put(12, width - (2 << selector))?;
        put(14 + width, 0)?;
        for (i, (start, end, delta, offset, old)) in segments.into_iter().enumerate() {
            put(14 + 2 * i, end)?;
            put(16 + width + 2 * i, start)?;
            put(16 + 2 * width + 2 * i, delta)?;
            let pos = 16 + 3 * width + 2 * i;
            put(pos, if offset == 0 { 0 } else { offset + old - pos })?;
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reversed_range_is_empty_and_keeps_later_glyph_offsets() {
        let words: [u16; 21] = [
            4, 42, 0, 6, 4, 1, 2,
            40, 65, 65535, 0, 41, 65, 65535,
            0, 0, 1, 0, 4, 0, 2,
        ];
        let mut data: Vec<_> = words.into_iter().flat_map(u16::to_be_bytes).collect();
        prepare_segments(&mut data, 3).unwrap();
        assert_eq!(halfword(&data, 6), Some(4));
        assert_eq!(halfword(&data, 14), Some(65));
        let offset = halfword(&data, 28).unwrap();
        assert_eq!(halfword(&data, 28 + offset), Some(2));
        assert_eq!(prepare_segments(&mut data, 2), None);
    }

    #[test]
    fn post_names_must_resolve_to_complete_strings() {
        let mut post = vec![0; 32];
        post[..4].copy_from_slice(&0x20000_u32.to_be_bytes());
        post.extend(1_u16.to_be_bytes());
        post.extend(258_u16.to_be_bytes());
        post.extend([1, b'A']);
        assert_eq!(check_post(&post, 1), Some(()));
        post[35] += 1;
        assert_eq!(check_post(&post, 1), None);
        post[35] -= 1;
        post.pop();
        assert_eq!(check_post(&post, 1), None);
    }
}
