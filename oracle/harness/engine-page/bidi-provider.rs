/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ::unicode_bidi::utf16::ParagraphBidiInfo;
use ::unicode_bidi::{BidiClass as Class, BidiDataSource, Direction, Level, get_base_direction_with_data_source};
use icu_properties::{CodePointMapData, props::BidiClass};
use std::borrow::Cow;

use super::{LEVEL_MASK, PARAGRAPH_SEPARATOR_LEVEL, RESETS_AT_LINE_END, ResolvedParagraph};

pub(crate) fn may_require_bidi_processing(text: &[u16]) -> bool {
    let data = CodePointMapData::<BidiClass>::new();
    char::decode_utf16(text.iter().copied()).any(|decoded| {
        let Ok(ch) = decoded else { return false };
        ch >= '\u{590}' && matches!(
            data.bidi_class(ch),
            Class::AN | Class::R | Class::AL | Class::RLE | Class::RLI | Class::RLO | Class::LRE
                | Class::LRI | Class::LRO | Class::FSI | Class::PDF | Class::PDI
        )
    })
}

pub(super) fn next_paragraph_separator(text: &[u16]) -> usize {
    let data = CodePointMapData::<BidiClass>::new();
    text.iter()
        .position(|&unit| data.get32(u32::from(unit)) == BidiClass::ParagraphSeparator)
        .unwrap_or(text.len())
}

// LibUnicode gives lone surrogates the bidi class L. Rust decodes them as
// U+FFFD (ON). Use a one-unit L with no paired bracket for levels only.
fn bidi_input(text: &[u16]) -> Cow<'_, [u16]> {
    let mut view = Cow::Borrowed(text);
    let mut index = 0;
    for decoded in char::decode_utf16(text.iter().copied()) {
        index += match decoded {
            Ok(ch) => ch.len_utf16(),
            Err(_) => {
                view.to_mut()[index] = u16::from(b'A');
                1
            }
        };
    }
    view
}

pub(super) fn resolve_paragraph(text: &[u16], base_level: u8, first_strong: bool) -> (ResolvedParagraph, Box<[u8]>) {
    let data = CodePointMapData::<BidiClass>::new();
    i32::try_from(text.len()).expect("bidi paragraph length fits in 32 bits");
    let default = (!first_strong).then(|| Level::new_explicit(base_level).expect("paragraph base is LTR or RTL"));
    let mut levels = Vec::with_capacity(text.len());
    let mut resolved = ResolvedParagraph { base_level, has_strong_direction: false };
    let text = bidi_input(text);
    for paragraph in text.split_inclusive(|unit| data.get32(u32::from(*unit)) == BidiClass::ParagraphSeparator) {
        let info = ParagraphBidiInfo::new_with_data_source(&data, paragraph, default);
        if levels.is_empty() {
            resolved.base_level = info.paragraph_level.number();
            resolved.has_strong_direction =
                first_strong && get_base_direction_with_data_source(&data, paragraph) != Direction::Mixed;
        }
        let reordered = info.reordered_levels(0..paragraph.len());
        levels.extend(reordered.into_iter().zip(info.original_classes).map(|(level, class)| match class {
            Class::B => PARAGRAPH_SEPARATOR_LEVEL,
            Class::WS | Class::S | Class::LRI | Class::RLI | Class::FSI | Class::PDI | Class::BN
                | Class::LRE | Class::RLE | Class::LRO | Class::RLO | Class::PDF => level.number() | RESETS_AT_LINE_END,
            _ => level.number(),
        }));
    }
    (resolved, levels.into_boxed_slice())
}

pub(super) fn reorder_line(paragraph_levels: &[u8], base_level: u8) -> (Vec<i32>, usize) {
    i32::try_from(paragraph_levels.len()).expect("a bidi line fits in its paragraph");
    let trailing_start = paragraph_levels.iter().rposition(|level| level & RESETS_AT_LINE_END == 0)
        .map_or(0, |i| i + 1);
    let line: Vec<_> = paragraph_levels.iter().enumerate().map(|(index, &tagged)| {
        let level = if index >= trailing_start || tagged == PARAGRAPH_SEPARATOR_LEVEL {
            base_level
        } else {
            tagged & LEVEL_MASK
        };
        Level::new(level).expect("resolved level")
    }).collect();
    let mut indices = vec![0; line.len()];
    // LibWeb needs a logical-to-visual index for each UTF-16 unit, the inverse of UAX #9 L2.
    for (visual, logical) in ParagraphBidiInfo::reorder_visual(&line).into_iter().enumerate() {
        indices[logical] = i32::try_from(visual).expect("line index fits the paragraph");
    }
    (indices, trailing_start)
}
