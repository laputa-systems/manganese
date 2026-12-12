use super::{FontBuilder, FontRef, Tag, blink_passes_through, halfword, outlines, signed, word};
use std::collections::BTreeSet;

pub(super) fn sanitize(font: &FontRef<'_>) -> Option<Vec<u8>> {
    let table = |tag| font.table_data(Tag::new(tag)).map(|data| data.as_bytes());
    let maxp = table(b"maxp")?;
    let glyphs = halfword(maxp, 4)?;
    if glyphs == 0 {
        return None;
    }
    let mut maxp = match halfword(maxp, 0)? {
        0 => maxp.get(..6)?.to_vec(),
        1 if halfword(maxp, 14)? <= 3 => maxp.get(..32)?.to_vec(),
        _ => return None,
    };
    if maxp.len() == 32 {
        maxp[2..4].fill(0);
        maxp[15] = maxp[15].clamp(1, 2);
    } else {
        maxp[..4].copy_from_slice(&0x5000_u32.to_be_bytes());
    }
    let mut head = table(b"head")?.get(..54)?.to_vec();
    if halfword(&head, 0)? != 1 || word(&head, 12)? != 0x5f0f3cf5 ||
        !(16..=16384).contains(&halfword(&head, 18)?) ||
        signed(&head, 36)? > signed(&head, 40)? || signed(&head, 38)? > signed(&head, 42)? ||
        halfword(&head, 50)? > 1 || halfword(&head, 52)? != 0 {
        return None;
    }
    head[2..4].fill(0);
    head[16] &= 0x38;
    head[17] &= 0x1f;
    head[44] = 0;
    head[45] &= 127;
    head[48..50].copy_from_slice(&2_u16.to_be_bytes());

    let mut builder = FontBuilder::new();
    let glyf = table(b"glyf");
    if let Some(data) = glyf {
        outlines::rebuild(&mut builder, &mut head, &mut maxp, table(b"loca")?, data)?;
    } else if table(b"CFF2").is_none() && !(table(b"CBDT").is_some() && table(b"CBLC").is_some()) {
        return None;
    }
    builder.add_raw(Tag::new(b"maxp"), maxp);
    let metrics = os2(table(b"OS/2")?)?;
    head[45] |= (metrics[63] & 3) << 1;
    if metrics[63] & 64 != 0 {
        head[45] &= !3;
    }
    builder.add_raw(Tag::new(b"OS/2"), metrics);
    builder.add_raw(Tag::new(b"name"), names(table(b"name")?)?);
    builder.add_raw(Tag::new(b"cmap"), prepare_cmap(table(b"cmap")?, glyphs)?);
    let post = table(b"post")?;
    check_post(post, glyphs)?;
    let mut post = post.to_vec();
    if word(&post, 0)? == 0x20000 && halfword(&post, 32)? == 0 {
        post[1] = 1;
    }
    if word(&post, 0)? != 0x20000 {
        post.truncate(32);
    }
    if signed(&post, 10)? < 0 {
        post[10..12].fill(0);
    }
    post[16..32].fill(0);
    builder.add_raw(Tag::new(b"post"), post);
    for (header, metrics) in [(b"hhea", b"hmtx"), (b"vhea", b"vmtx")] {
        let vertical = header == b"vhea";
        if vertical && table(header).is_none() && table(metrics).is_none() {
            continue;
        }
        let mut h = table(header)?.get(..36)?.to_vec();
        let count = halfword(&h, 34)?;
        if halfword(&h, 0)? != 1 || (vertical && !matches!(halfword(&h, 2)?, 0 | 0x1000)) ||
            halfword(&h, 32)? != 0 || count > glyphs {
            return None;
        }
        for i in [4, 8] {
            if signed(&h, i)? < 0 {
                h[i..i + 2].fill(0);
            }
        }
        if head[45] & 2 == 0 {
            h[22..24].fill(0);
        }
        h[24..32].fill(0);
        builder.add_raw(Tag::new(header), h);
        if !vertical || table(metrics).is_some() {
            if count == 0 {
                return None;
            }
            builder.add_raw(Tag::new(metrics), table(metrics)?.get(..2 * (glyphs + count))?);
        }
    }
    builder.add_raw(Tag::new(b"head"), head);
    for record in font.table_directory().table_records() {
        let tag = record.tag();
        let data = font.table_data(tag)?.as_bytes();
        match &tag.to_be_bytes() {
            b"gasp" => {
                if let Some(ranges) = gasp(data)? {
                    builder.add_raw(tag, ranges);
                }
                continue;
            }
            b"cvt " if data.len() % 2 != 0 => return None,
            b"cvt " | b"fpgm" | b"prep" if data.len() >= 128 * 1024 => return None,
            b"cvt " | b"fpgm" | b"prep" => (),
            b"CFF2" if glyf.is_some() => continue,
            bytes if blink_passes_through(*bytes) => (),
            _ => continue,
        }
        builder.add_raw(tag, data);
    }
    Some(builder.build())
}

fn os2(data: &[u8]) -> Option<Vec<u8>> {
    let mut version = halfword(data, 0)?;
    if version > 5 {
        return None;
    }
    if data.len() < 84 {
        version = 0;
    } else if data.len() < 94 {
        version = version.min(1);
    }
    let size = [78, 86, 96, 96, 96, 100][version];
    let mut out = data.get(..size)?.to_vec();
    out[1] = u8::try_from(version).ok()?;
    for (pos, limit) in [(4, 1000), (6, 9)] {
        let value = halfword(data, pos)?.clamp(1, limit);
        out[pos..pos + 2].copy_from_slice(&u16::try_from(value).ok()?.to_be_bytes());
    }
    out[8] &= 3;
    out[9] &= match out[9] & 14 {
        2 | 6 | 10 | 14 => 3,
        4 | 12 => 4,
        _ => 9,
    };
    out[62] &= 3;
    if out[63] & 64 != 0 {
        out[63] &= !33;
    }
    if halfword(data, 64)? > halfword(data, 66)? {
        out[64..66].copy_from_slice(&data[66..68]);
    }
    for pos in [10, 12, 18, 20, 26, 72, 86, 88] {
        if pos < size && signed(data, pos)? < 0 {
            out[pos..pos + 2].fill(0);
        }
    }
    Some(out)
}

fn names(data: &[u8]) -> Option<Vec<u8>> {
    let format = halfword(data, 0)?;
    let start = halfword(data, 4)?;
    let end = 6 + 12 * halfword(data, 2)?;
    if format > 1 || start > data.len() || start < end {
        return None;
    }
    let mut output = data.to_vec();
    let mut write = 6;
    for record in data.get(6..end)?.as_chunks::<12>().0 {
        let valid = matches!((halfword(record, 0)?, halfword(record, 2)?),
            (0, 0..=6) | (1, 0..=32) | (2, 0..=2) | (3, 0..=6 | 10) | (4, 0..=255));
        if valid && start + halfword(record, 8)? + halfword(record, 10)? <= data.len() {
            output[write..write + 12].copy_from_slice(record);
            write += 12;
        }
    }
    output[2..4].copy_from_slice(&u16::try_from((write - 6) / 12).ok()?.to_be_bytes());
    if format == 1 {
        let limit = end + 2 + 4 * halfword(data, end)?;
        if limit > start {
            return None;
        }
        for pos in (end + 2..limit).step_by(4) {
            let length = halfword(data, pos)?;
            if length > 200 || start + length + halfword(data, pos + 2)? > data.len() {
                return None;
            }
        }
        output.copy_within(end..limit, write);
        write += limit - end;
    }
    output[write..start].fill(0);
    Some(output)
}

fn gasp(data: &[u8]) -> Option<Option<Vec<u8>>> {
    let count = halfword(data, 2)?;
    if halfword(data, 0)? > 1 || count == 0 {
        return Some(None);
    }
    let mut previous = None;
    let mut out = data[..4].to_vec();
    for i in 0..count {
        let limit = halfword(data, 4 + 4 * i)?;
        let mut behavior = halfword(data, 6 + 4 * i)?;
        if previous.is_some_and(|last| last >= limit) {
            return Some(None);
        }
        previous = Some(limit);
        if behavior > 255 {
            behavior &= 15;
        }
        if behavior > 3 {
            out[1] = 1;
        }
        out.extend(u16::try_from(limit).ok()?.to_be_bytes());
        out.extend(u16::try_from(behavior).ok()?.to_be_bytes());
    }
    Some((previous == Some(65535)).then_some(out))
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
    let mut selected = BTreeSet::new();
    let mut result = data.to_vec();
    let mut write = 4;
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
                supported = true;
            }
            (0, 3 | 4, 12) | (3, 10, 12 | 13) => supported = true,
            (1, 0, 0) => (),
            _ => continue,
        }
        selected.insert((offset, limit, format));
        result[write..write + 8].copy_from_slice(record);
        write += 8;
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
    result[2..4].copy_from_slice(&u16::try_from((write - 4) / 8).ok()?.to_be_bytes());
    result[write..end].fill(0);
    for (start, limit, format) in selected {
        let sub = &mut result[start..limit];
        match format {
            0 => sub.get_mut(..262)?[4..6].fill(0),
            4 => prepare_segments(sub, glyphs)?,
            12 | 13 => check_groups(sub, glyphs, format == 13)?,
            _ => return None,
        }
    }
    Some(result)
}

fn check_groups(data: &[u8], glyphs: usize, constant: bool) -> Option<()> {
    let count = word(data, 12)?;
    if word(data, 8)? != 0 || count == 0 || count > (data.len() - 16) / 12 {
        return None;
    }
    let mut previous = None;
    for group in data[16..].as_chunks::<12>().0.iter().take(count) {
        let start = word(group, 0)?;
        let end = word(group, 4)?;
        let glyph = word(group, 8)?;
        if end > 0x10ffff || start > end || previous.is_some_and(|last| start <= last) ||
            (constant && glyph >= glyphs) || (!constant && glyph + (end - start) > glyphs) {
            return None;
        }
        previous = Some(end);
    }
    Some(())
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
