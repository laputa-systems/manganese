use core::ffi::c_void;
use icu_casemap::{CaseMapper, options::TrailingCase};
use icu_locale_core::{LanguageIdentifier, langid};
use icu_properties::{CodePointMapData, CodePointSetData, props::{CanonicalCombiningClass as Ccc, SoftDotted}};

use super::UnicodeTextMappingOutput;
use super::casing::{BoundedUtf16, Mapping, greek, title_start};
use super::utf8_casing::case_language;

struct Edit {
    start: usize,
    length: usize,
    mapped_start: usize,
    mapped_length: usize,
}

#[derive(Default)]
struct Positions {
    source: usize,
    mapped: usize,
    changes: Vec<Edit>,
}

impl Positions {
    fn advance(&mut self, length: usize, mapped_length: usize) {
        if length != mapped_length {
            self.changes.push(Edit {
                start: self.source,
                length,
                mapped_start: self.mapped,
                mapped_length,
            });
        }
        self.source += length;
        self.mapped += mapped_length;
    }
}

// Only these contexts in SpecialCasing.txt change the width of a
// mapping relative to casing the character on its own.
fn mapped_width(run: &str, offset: usize, ch: char, mapping: Mapping, locale: &LanguageIdentifier) -> usize {
    let lt = locale.language == langid!("lt").language;
    let turkic = locale.language == langid!("az").language || locale.language == langid!("tr").language;
    let ccc = CodePointMapData::<Ccc>::new();
    if ch == '\u{307}' && (lt && matches!(mapping, Mapping::Upper) || turkic && matches!(mapping, Mapping::Lower)) {
        let previous = run[..offset].chars().rev().find(|&c| matches!(ccc.get(c), Ccc::NotReordered | Ccc::Above));
        if previous.is_some_and(|c| if lt { CodePointSetData::new::<SoftDotted>().contains(c) } else { c == 'I' }) {
            return 0;
        }
    }
    let end = offset + ch.len_utf8();
    if lt && matches!(mapping, Mapping::Lower) && matches!(ch, 'I' | 'J' | 'Į')
        && run[end..].chars().take_while(|&c| ccc.get(c) != Ccc::NotReordered).any(|c| ccc.get(c) == Ccc::Above)
    {
        return 2;
    }
    if ch.is_ascii() {
        return 1;
    }
    let text = &run[offset..end];
    let mapper = CaseMapper::new();
    match mapping {
        Mapping::Lower => mapper.lowercase_to_string(text, locale).encode_utf16().count(),
        Mapping::Upper => mapper.uppercase_to_string(text, locale).encode_utf16().count(),
        Mapping::Title(_) => mapper.titlecase_segment_with_only_case_data_to_string(text, locale, Default::default()).encode_utf16().count(),
        Mapping::Fold => unreachable!(),
    }
}

fn map_run(
    run: &str,
    mapping: Mapping,
    locale: &LanguageIdentifier,
    out: &mut BoundedUtf16,
    positions: &mut Positions,
) -> Option<()> {
    if matches!(mapping, Mapping::Upper) && locale.language == langid!("el").language {
        // A Greek base and its following accents form one edit.
        return greek::uppercase(run, CaseMapper::new(), out, |length, output| {
            positions.advance(length, output.units.len() - positions.mapped);
        }).ok();
    }

    mapping.write(run, locale, out).ok()?;
    let length = run.encode_utf16().count();
    let mapped = out.units.len() - positions.mapped;
    // Lithuanian uppercase can remove a dot and expand another letter.
    // A title and its lowercased suffix can likewise cancel each other.
    let mixed = matches!(mapping, Mapping::Title(TrailingCase::Lower))
        || matches!(mapping, Mapping::Upper) && locale.language == langid!("lt").language;
    if length == mapped && !mixed {
        positions.advance(length, length);
        return Some(());
    }
    let head = if matches!(mapping, Mapping::Title(_)) { title_start(run) } else { None };
    for (offset, ch) in run.char_indices() {
        let width = match mapping {
            Mapping::Title(_) if head.is_none_or(|start| offset < start) => ch.len_utf16(),
            Mapping::Title(_) if head == Some(offset) => mapped_width(run, offset, ch, mapping, locale),
            Mapping::Title(TrailingCase::Unchanged) => ch.len_utf16(),
            Mapping::Title(_) => mapped_width(run, offset, ch, Mapping::Lower, locale),
            _ => mapped_width(run, offset, ch, mapping, locale),
        };
        positions.advance(ch.len_utf16(), width);
    }
    (positions.mapped == out.units.len()).then_some(())
}

/// # Safety
/// Nonempty slices must be readable in one allocation for the call.
/// Titlecasing supplies a live segmenter and synchronous boundary callback.
/// The output callbacks must return exclusive storage for the requested
/// units and accept copied edits. Callbacks must not unwind or retain inputs.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn manganese_case_mapping(
    text: *const u16, length: usize, operation: u8, preserve: bool,
    locale: *const u8, locale_length: usize, limit: usize,
    words: *mut c_void, next: unsafe extern "C" fn(*mut c_void, usize) -> usize,
    output: UnicodeTextMappingOutput,
) -> bool {
    let mapping = match operation {
        0 => Mapping::Lower,
        1 => Mapping::Upper,
        2 if !words.is_null() => Mapping::Title(if preserve { TrailingCase::Unchanged } else { TrailingCase::Lower }),
        _ => return false,
    };
    // SAFETY: The caller lends the two input slices, allowing null for empty slices.
    let input = if length == 0 { &[] } else { unsafe { core::slice::from_raw_parts(text, length) } };
    // SAFETY: As above for the resolved locale name.
    let name = if locale_length == 0 { &[] } else { unsafe { core::slice::from_raw_parts(locale, locale_length) } };
    let locale = case_language(name);
    let mut out = BoundedUtf16 { units: Vec::new(), limit };
    let mut positions = Positions::default();
    let mut run = String::new();
    while positions.source < input.len() {
        let start = positions.source;
        let end = if matches!(mapping, Mapping::Title(_)) {
            // SAFETY: Only titlecasing calls the borrowed segmenter.
            unsafe { next(words, start) }
        } else {
            input.len()
        };
        if end <= start || end > input.len() {
            return false;
        }
        for unit in char::decode_utf16(input[start..end].iter().copied()) {
            match unit {
                Ok(ch) => run.push(ch),
                Err(error) => {
                    if map_run(&run, mapping, &locale, &mut out, &mut positions).is_none()
                        || out.push(error.unpaired_surrogate()).is_err() {
                        return false;
                    }
                    run.clear();
                    positions.advance(1, 1);
                }
            }
        }
        if map_run(&run, mapping, &locale, &mut out, &mut positions).is_none() || positions.source != end {
            return false;
        }
        run.clear();
    }

    // SAFETY: The caller makes the destination exclusively available for
    // the copy, and no edit callback has run before the length check.
    unsafe {
        let dest = (output.allocate_text)(output.context, out.units.len());
        if !out.units.is_empty() {
            core::ptr::copy_nonoverlapping(out.units.as_ptr(), dest, out.units.len());
        }
        for edit in positions.changes {
            (output.append_edit)(output.context, edit.start, edit.length, edit.mapped_start, edit.mapped_length);
        }
    }
    true
}
