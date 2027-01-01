use std::{env, fs};
use unicode_bidi::BidiDataSource;
use icu_properties::{CodePointMapData, props::BidiClass};

const RESETS_AT_LINE_END: u8 = 0x80;
const LEVEL_MASK: u8 = !RESETS_AT_LINE_END;
const PARAGRAPH_SEPARATOR_LEVEL: u8 = 0xff;

#[repr(C)]
#[derive(Debug, PartialEq)]
struct ResolvedParagraph {
    base_level: u8,
    has_strong_direction: bool,
}

#[path = "../engine-page/bidi-provider.rs"]
mod provider;

unsafe extern "C" {
    fn unicode_bidi_find_paragraph_separator(text: *const u16, length: usize) -> usize;
    fn unicode_text_may_require_bidi_processing(text: *const u16, length: usize) -> bool;
    fn unicode_bidi_resolve_paragraph(
        text: *const u16, length: i32, base: u8, first_strong: bool, levels: *mut u8,
    ) -> ResolvedParagraph;
    fn unicode_bidi_reorder_line(levels: *const u8, length: i32, base: u8, indices: *mut i32) -> i32;
}

#[derive(Clone, Copy, Debug)]
enum Mode {
    Auto,
    Ltr,
    Rtl,
}

fn resolve(text: &[u16], mode: Mode) -> (ResolvedParagraph, Vec<u8>, Box<[u8]>) {
    let base = u8::from(matches!(mode, Mode::Rtl));
    let first = matches!(mode, Mode::Auto);
    let reference = |slice: &[u16]| {
        let len = i32::try_from(slice.len()).unwrap();
        let mut levels = vec![0; slice.len()];
        // SAFETY: Both buffers have len units. LibUnicode writes levels synchronously.
        let paragraph = unsafe {
            unicode_bidi_resolve_paragraph(slice.as_ptr(), len, base, first, levels.as_mut_ptr())
        };
        (paragraph, levels)
    };
    let (paragraph, donor) = reference(text);
    let (actual, levels) = provider::resolve_paragraph(text, base, first);
    assert_eq!(paragraph.base_level, actual.base_level, "input={text:x?} mode={mode:?}");
    // LibWeb splits plaintext paragraphs before asking for an alignment direction.
    // Query only that first paragraph for the alignment flag even when probing a combined line.
    let split = provider::next_paragraph_separator(text) + 1;
    if first && split < text.len() {
        assert_eq!(reference(&text[..split]).0, actual, "input={text:x?}");
    } else {
        assert_eq!(paragraph, actual, "input={text:x?} mode={mode:?}");
    }
    assert_eq!(levels.len(), text.len());
    for (&left, &right) in donor.iter().zip(&levels) {
        assert_eq!(left == PARAGRAPH_SEPARATOR_LEVEL, right == PARAGRAPH_SEPARATOR_LEVEL);
        assert_eq!(left & RESETS_AT_LINE_END, right & RESETS_AT_LINE_END);
    }
    (actual, donor, levels)
}

fn donor_line(levels: &[u8], base: u8) -> (Vec<i32>, usize) {
    let length = i32::try_from(levels.len()).unwrap();
    let mut indices = vec![0; levels.len()];
    // SAFETY: The input and writable output have length units and live through the call.
    let start = unsafe {
        unicode_bidi_reorder_line(levels.as_ptr(), length, base, indices.as_mut_ptr())
    };
    (indices, usize::try_from(start).unwrap())
}

fn compare_features(text: &[u16]) {
    // SAFETY: Both queries borrow only this UTF-16 slice during the call.
    let (required, position) = unsafe {
        (unicode_text_may_require_bidi_processing(text.as_ptr(), text.len()),
         unicode_bidi_find_paragraph_separator(text.as_ptr(), text.len()))
    };
    assert_eq!(required, provider::may_require_bidi_processing(text), "input={text:x?}");
    assert_eq!(position, provider::next_paragraph_separator(text), "input={text:x?}");
}

fn check_permutation(indices: &[i32]) {
    let mut seen = vec![false; indices.len()];
    for &index in indices {
        let slot = &mut seen[usize::try_from(index).unwrap()];
        assert!(!*slot, "duplicate visual index {index}");
        *slot = true;
    }
}

fn visual_order(indices: &[i32], visible: &[(usize, usize)]) -> Vec<usize> {
    let mut order = visible.to_vec();
    order.sort_unstable_by_key(|&(_, offset)| indices[offset]);
    order.into_iter().map(|(position, _)| position).collect()
}

#[derive(Default)]
struct Expectations {
    levels: Vec<Option<u8>>,
    order: Vec<usize>,
}

fn parse_levels(values: &str) -> Vec<Option<u8>> {
    values.split_whitespace().map(|item| (item != "x").then(|| item.parse().unwrap())).collect()
}

fn parse_order(values: &str) -> Vec<usize> {
    values.split_whitespace().map(|item| item.parse().unwrap()).collect()
}

#[derive(Default)]
struct Counts {
    runs: usize,
    levels: usize,
    order: usize,
}

impl Counts {
    fn check(&mut self, line: usize, text: &[u16], mode: Mode, base: Option<u8>, expected: &Expectations) {
        let (paragraph, donor, levels) = resolve(text, mode);
        if let Some(base) = base {
            assert_eq!(paragraph.base_level, base, "line {line}");
        }
        let base = paragraph.base_level;
        let (reference, trail) = donor_line(&donor, base);
        let (indices, actual_trail) = provider::reorder_line(&levels, base);
        assert_eq!(trail, actual_trail, "line {line}");
        assert_eq!(indices.len(), text.len());
        check_permutation(&indices);

        // Unicode numbers characters. The browser indexes UTF-16 units and tags line resets.
        let mut visible = Vec::new();
        let mut offset = 0;
        let mut different = false;
        let mut expected_levels = expected.levels.iter();
        for (position, decoded) in char::decode_utf16(text.iter().copied()).enumerate() {
            let end = offset + decoded.unwrap().len_utf16();
            if let Some(required) = *expected_levels.next().unwrap() {
                visible.push((position, offset));
                let untag = |value| if value == PARAGRAPH_SEPARATOR_LEVEL { base } else { value & LEVEL_MASK };
                for unit in offset..end {
                    assert_eq!(untag(levels[unit]), required, "line {line} {mode:?} unit {unit}");
                    different |= untag(donor[unit]) != required;
                }
            }
            offset = end;
        }
        assert_eq!(expected_levels.next(), None);
        assert_eq!(visual_order(&indices, &visible), expected.order, "line {line} {mode:?}");
        self.order += usize::from(visual_order(&reference, &visible) != expected.order);
        self.levels += usize::from(different);
        self.runs += 1;
    }
}

fn data(source: &str) -> impl Iterator<Item = (usize, &str)> {
    source.lines().enumerate().filter_map(|(index, row)| {
        let source = row.split('#').next().unwrap().trim();
        (!source.is_empty()).then(|| (index + 1, source))
    })
}

fn characters(path: &str) {
    let mut counts = Counts::default();
    for (line, row) in data(&fs::read_to_string(path).unwrap()) {
        let fields: Vec<_> = row.split(';').map(str::trim).collect();
        assert_eq!(fields.len(), 5);
        let text = fields[0].split_whitespace()
            .map(|code| char::from_u32(u32::from_str_radix(code, 16).unwrap()).unwrap())
            .collect::<String>();
        let mode = match fields[1] {
            "0" => Mode::Ltr,
            "1" => Mode::Rtl,
            "2" => Mode::Auto,
            other => panic!("invalid paragraph mode {other}"),
        };
        let expected = Expectations { levels: parse_levels(fields[3]), order: parse_order(fields[4]) };
        let text = text.encode_utf16().collect::<Vec<_>>();
        compare_features(&text);
        counts.check(line, &text, mode, Some(fields[2].parse().unwrap()), &expected);
    }
    assert_eq!(counts.runs, 91_707);
    println!("character rows={} donor level differences={} order differences={}", counts.runs, counts.levels, counts.order);
}

fn representative(class: &str) -> u16 {
    match class {
        "L" => 0x61, "R" => 0x5d0, "AL" => 0x627, "EN" => 0x31, "AN" => 0x661,
        "ES" => 0x2b, "ET" => 0x24, "CS" => 0x2c, "NSM" => 0x301, "BN" => 0xad,
        "B" => 0x2029, "S" => 9, "WS" => 0x20, "ON" => 0x21, "LRE" => 0x202a,
        "RLE" => 0x202b, "LRO" => 0x202d, "RLO" => 0x202e, "PDF" => 0x202c,
        "LRI" => 0x2066, "RLI" => 0x2067, "FSI" => 0x2068, "PDI" => 0x2069,
        other => panic!("unknown class {other}"),
    }
}

fn classes(path: &str) {
    let mut rows = 0;
    let mut counts = Counts::default();
    let mut expected = Expectations::default();
    let properties = CodePointMapData::<BidiClass>::new();
    for (line, row) in data(&fs::read_to_string(path).unwrap()) {
        if let Some(values) = row.strip_prefix("@Levels:") {
            expected.levels = parse_levels(values);
        } else if let Some(values) = row.strip_prefix("@Reorder:") {
            expected.order = parse_order(values);
        } else {
            let (input, mask) = row.split_once(';').unwrap();
            let bits = u8::from_str_radix(mask.trim(), 16).unwrap();
            assert!((1..=7).contains(&bits));
            let text = input.split_whitespace().map(|class| {
                let unit = representative(class);
                let scalar = char::from_u32(unit.into()).unwrap();
                assert_eq!(format!("{:?}", properties.bidi_class(scalar)), class);
                unit
            }).collect::<Vec<_>>();
            for (bit, mode) in [(1, Mode::Auto), (2, Mode::Ltr), (4, Mode::Rtl)] {
                if bits & bit != 0 {
                    counts.check(line, &text, mode, None, &expected);
                }
            }
            rows += 1;
        }
    }
    assert_eq!((rows, counts.runs), (490_846, 770_241));
    println!("class rows={rows} modes={} donor level differences={} order differences={}", counts.runs, counts.levels, counts.order);
}

fn lines() {
    let mut wraps = 0;
    let mut paragraphs = 0;
    let mut control_changes = 0;
    for source in [
        "abc", "אבג", "مرحبا", "a (אב ١٢) ب", "א (abc) ב", "a א😀ب z", "a 𞤀 (א) b",
        "123 - . ", "a אב  \t", "\u{2067}אב\u{2069}", "\u{2066}abc\u{2069} אב",
        "\u{2068}\u{2067}אב\u{2069}a\u{2069} 12", "a \u{202b}אב\u{202c} b", "a\u{200d}א",
        "אב\u{2029}", "a ב\n", "123\u{2029}אב", "a\u{2029}אב  \u{2029}b", "123\r\nאב",
        "אב\u{2028}c", "a𞤀👤\n123 ٠", "\u{2029}\u{2029} ", "abc\u{fffd}אב",
        "\u{2066}אב\u{2069} \u{2029}z", "(א)\t\u{202e}abc\u{202c}  ",
    ] {
        let text = source.encode_utf16().collect::<Vec<_>>();
        compare_features(&text);
        let mut offsets = vec![0];
        for ch in source.chars() {
            offsets.push(*offsets.last().unwrap() + ch.len_utf16());
        }
        for mode in [Mode::Auto, Mode::Ltr, Mode::Rtl] {
            let (p, donor, levels) = resolve(&text, mode);
            paragraphs += 1;
            for (i, &start) in offsets.iter().enumerate() {
                for &end in &offsets[i + 1..] {
                    let (actual, trailing) = provider::reorder_line(&levels[start..end], p.base_level);
                    let (reference, expected) = donor_line(&donor[start..end], p.base_level);
                    assert_eq!(trailing, expected);
                    check_permutation(&actual);
                    let visible = source.chars().enumerate().filter_map(|(index, ch)| {
                        let off = offsets[index];
                        if !(start..end).contains(&off)
                            || matches!(ch, '\u{202a}'..='\u{202e}' | '\u{200d}' | '\u{2066}'..='\u{2069}')
                        {
                            return None;
                        }
                        Some((index, off - start))
                    }).collect::<Vec<_>>();
                    assert_eq!(visual_order(&actual, &visible), visual_order(&reference, &visible),
                        "input={source:?} mode={mode:?} {start}..{end}");
                    control_changes += usize::from(actual != reference);
                    wraps += 1;
                }
            }
        }
    }
    assert_eq!((paragraphs, wraps), (75, 2085));
    println!("line controls={paragraphs} fragments={wraps} control index changes={control_changes}");
}

fn malformed() {
    let mut count = 0;
    for unit in 0xd800..=0xdfff {
        for text in [
            vec![unit], vec![0x5d0, unit], vec![unit, 0x5d0], vec![0x5d0, unit, 0x5d1],
            vec![unit, 0x5d0, unit, 0x61], vec![0x5d0, unit, 0x30], vec![0x2066, unit, 0x2069, 0x5d0],
            vec![0xd83a, 0xdd00, unit, 0x5d0, unit, 0xd83a, 0xdd01],
            vec![0x5d0, 0xfffd, unit, unit, 0xfffd, 0x5d1],
        ] {
            compare_features(&text);
            for mode in [Mode::Auto, Mode::Ltr, Mode::Rtl] {
                let (p, donor, levels) = resolve(&text, mode);
                assert_eq!(&*levels, donor, "input={text:x?} mode={mode:?}");
                assert_eq!(provider::reorder_line(&levels, p.base_level), donor_line(&donor, p.base_level));
                count += 1;
            }
        }
    }
    assert_eq!(count, 55_296);
    println!("malformed UTF-16 modes={count}");
}

fn main() {
    let mut args = env::args().skip(1);
    let characters_path = args.next().unwrap();
    let classes_path = args.next().unwrap();
    assert!(args.next().is_none());
    let mut scalars = 0;
    for ch in (0..=0x10ffff).filter_map(char::from_u32) {
        compare_features(ch.encode_utf16(&mut [0; 2]));
        scalars += 1;
    }
    assert_eq!(scalars, 1_112_064);
    println!("scalar feature queries={scalars}");
    lines();
    malformed();
    characters(&characters_path);
    classes(&classes_path);
}
