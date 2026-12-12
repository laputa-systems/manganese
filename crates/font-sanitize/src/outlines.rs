use super::{FontBuilder, Tag, halfword, pad4, signed, word};

fn raise_limit(maxp: &mut [u8], field: usize, value: u16) {
    if let Some(limit) = maxp.get_mut(field..field + 2)
        && value > u16::from_be_bytes([limit[0], limit[1]]) {
        limit.copy_from_slice(&value.to_be_bytes());
    }
}

#[derive(Clone, Copy)]
enum Shape {
    Simple(u16),
    Composite,
}

fn simple(data: &[u8], contours: usize, maxp: &mut [u8]) -> Option<(usize, Shape)> {
    let mut points = 0;
    let mut pos = 10;
    for _ in 0..contours {
        let end = halfword(data, pos)?;
        if end < points || end == 65535 {
            return None;
        }
        points = end + 1;
        pos += 2;
    }
    let instructions = halfword(data, pos)?;
    raise_limit(maxp, 26, u16::try_from(instructions).ok()?);
    pos += 2 + instructions;
    let mut remaining = points;
    let mut coordinates = 0;
    while remaining > 0 {
        let flag = data.get(pos)?;
        pos += 1;
        if flag & 128 != 0 || (flag & 64 != 0 && remaining != points) {
            return None;
        }
        let mut run = 1;
        if flag & 8 != 0 {
            let repeat = *data.get(pos)?;
            if repeat == 0 {
                return None;
            }
            pos += 1;
            run += usize::from(repeat);
        }
        remaining = remaining.checked_sub(run)?;
        let width = |short: u8, same: u8| {
            if flag & short != 0 { 1 } else if flag & same != 0 { 0 } else { 2 }
        };
        coordinates += run * (width(2, 16) + width(4, 32));
    }
    data.get(..pos + coordinates)?;
    let points = u16::try_from(points).ok()?;
    raise_limit(maxp, 6, points);
    Some((pos + coordinates, Shape::Simple(points)))
}

fn composite(data: &[u8], components: &mut Vec<u16>, count: usize, maxp: &mut [u8]) -> Option<(usize, Shape)> {
    let mut pos = 10;
    loop {
        let flags = halfword(data, pos)?;
        let id = halfword(data, pos + 2)?;
        if id >= count {
            return None;
        }
        components.push(u16::try_from(id).ok()?);
        pos += 4 + if flags & 1 != 0 { 4 } else { 2 };
        pos += if flags & 8 != 0 { 2 } else if flags & 64 != 0 { 4 } else if flags & 128 != 0 { 8 } else { 0 };
        if flags & 32 == 0 {
            if flags & 256 != 0 {
                let instructions = halfword(data, pos)?;
                raise_limit(maxp, 26, u16::try_from(instructions).ok()?);
                pos += 2 + instructions;
            }
            data.get(..pos)?;
            return Some((pos, Shape::Composite));
        }
    }
}

fn check_components(shapes: &[Shape], starts: &[usize], components: &[u16], maxp: &mut [u8]) -> Option<()> {
    let mut totals = vec![None; shapes.len()];
    let mut active = vec![false; shapes.len()];
    let mut stack = Vec::new();
    for root in 0..shapes.len() {
        stack.push((root, starts[root], 0_u16, 0_u16));
        while let Some((id, next, points, depth)) = stack.pop() {
            if totals[id].is_some() {
                continue;
            }
            if let Shape::Simple(n) = shapes[id] {
                totals[id] = Some((n, 0_u16));
            } else if next == starts[id + 1] {
                raise_limit(maxp, 10, points);
                raise_limit(maxp, 30, depth);
                totals[id] = Some((points, depth));
                active[id] = false;
            } else {
                active[id] = true;
                let child = usize::from(components[next]);
                if active[child] {
                    return None;
                }
                if let Some((n, level)) = totals[child] {
                    stack.push((id, next + 1, points.checked_add(n)?, depth.max(level.checked_add(1)?)));
                } else {
                    stack.push((id, next, points, depth));
                    stack.push((child, starts[child], 0, 0));
                }
            }
        }
    }
    Some(())
}

pub(super) fn rebuild(
    builder: &mut FontBuilder<'_>, head: &mut [u8], maxp: &mut [u8], loca: &[u8], glyf: &[u8],
) -> Option<()> {
    let count = halfword(maxp, 4)?;
    let long = halfword(head, 50)? == 1;
    let offset = |i| if long { word(loca, 4 * i) } else { halfword(loca, 2 * i).map(|v| 2 * v) };
    let mut output = Vec::new();
    let mut offsets = Vec::with_capacity(count + 1);
    let mut shapes = Vec::with_capacity(count);
    let mut starts = Vec::with_capacity(count + 1);
    let mut components = Vec::new();
    for id in 0..count {
        offsets.push(output.len());
        starts.push(components.len());
        let data = glyf.get(offset(id)?..offset(id + 1)?)?;
        if data.is_empty() {
            shapes.push(Shape::Simple(0));
            continue;
        }
        let coord = |i| signed(data, i);
        let bounds = (coord(2)?, coord(4)?, coord(6)?, coord(8)?);
        let reset = bounds == (32767, 32767, -32767, -32767);
        if !reset && (bounds.0 > bounds.2 || bounds.1 > bounds.3) {
            return None;
        }
        let (used, shape) = match halfword(data, 0)? {
            0 => (0, Shape::Simple(0)),
            contours @ 1..=32767 => simple(data, contours, maxp)?,
            65535 => composite(data, &mut components, count, maxp)?,
            _ => return None,
        };
        shapes.push(shape);
        let start = output.len();
        output.extend_from_slice(data.get(..used)?);
        if reset && used != 0 {
            output[start + 2..start + 10].fill(0);
        }
        output.resize(pad4(output.len()), 0);
    }
    starts.push(components.len());
    check_components(&shapes, &starts, &components, maxp)?;
    offsets.push(output.len());
    let mut locations = Vec::new();
    if long || output.len() >= 2 * 65535 {
        head[51] = 1;
        for offset in offsets {
            locations.extend(u32::try_from(offset).ok()?.to_be_bytes());
        }
    } else {
        for offset in offsets {
            locations.extend(u16::try_from(offset / 2).ok()?.to_be_bytes());
        }
    }
    if output.is_empty() {
        output.push(0);
    }
    builder.add_raw(Tag::new(b"glyf"), output);
    builder.add_raw(Tag::new(b"loca"), locations);
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_components_count_each_use_and_update_limits() {
        let mut maxp = [0; 32];
        let mut shapes = [Shape::Composite, Shape::Composite, Shape::Simple(7)];
        let starts = [0, 2, 3, 3];
        assert_eq!(check_components(&shapes, &starts, &[1, 1, 2], &mut maxp), Some(()));
        assert_eq!(halfword(&maxp, 10), Some(14));
        assert_eq!(halfword(&maxp, 30), Some(2));
        shapes[2] = Shape::Simple(32768);
        assert_eq!(check_components(&shapes, &starts, &[1, 1, 2], &mut maxp), None);
        assert_eq!(check_components(&shapes, &starts, &[1, 1, 0], &mut maxp), None);
    }

    #[test]
    fn simple_coordinates_must_fit_after_expanding_flag_runs() {
        let mut glyph = vec![0; 10];
        glyph.extend(2_u16.to_be_bytes());
        glyph.extend(0_u16.to_be_bytes());
        glyph.extend([8 | 2 | 4, 2]);
        glyph.resize(glyph.len() + 6, 0);
        let mut maxp = [0; 32];
        assert_eq!(simple(&glyph, 1, &mut maxp).unwrap().0, glyph.len());
        assert_eq!(halfword(&maxp, 6), Some(3));
        glyph.pop();
        assert!(simple(&glyph, 1, &mut maxp).is_none());
    }
}
