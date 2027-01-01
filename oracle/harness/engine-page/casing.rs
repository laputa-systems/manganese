use core::fmt::{self, Write};

use icu_casemap::{CaseMapper, TitlecaseMapper, options::{TitlecaseOptions, TrailingCase}};
use icu_locale_core::{langid, LanguageIdentifier, Locale};
use icu_properties::{CodePointMapData, CodePointSetData, props::{Cased, GeneralCategory, GeneralCategoryGroup}};
use writeable::Writeable;

#[path = "greek.rs"]
pub(super) mod greek;

// The caller has already selected a locale using ECMA-402. An unavailable or
// malformed locale falls back to root, as the LibUnicode entry point does.
fn language(locale: Option<&[u16]>) -> LanguageIdentifier {
    locale
        .and_then(|units| String::from_utf16(units).ok())
        .and_then(|name| name.parse::<Locale>().ok())
        .map(|locale| locale.id)
        .unwrap_or_else(|| langid!("und"))
}

pub(super) struct BoundedUtf16 {
    pub(super) units: Vec<u16>,
    pub(super) limit: usize,
}

impl BoundedUtf16 {
    pub(super) fn push(&mut self, unit: u16) -> fmt::Result {
        if self.units.len() == self.limit {
            return Err(fmt::Error);
        }
        self.units.push(unit);
        Ok(())
    }
}

impl Write for BoundedUtf16 {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for ch in text.chars() {
            if ch.len_utf16() > self.limit - self.units.len() {
                return Err(fmt::Error);
            }
            self.units.extend_from_slice(ch.encode_utf16(&mut [0; 2]));
        }
        Ok(())
    }
}

/// Full case mapping, with lone surrogates preserved as context boundaries.
pub fn map_units(input: &[u16], upper: bool, locale: Option<&[u16]>, limit: usize) -> Option<Vec<u16>> {
    map(input, if upper { Mapping::Upper } else { Mapping::Lower }, locale, limit)
}

#[derive(Clone, Copy)]
pub(super) enum Mapping { Lower, Upper, Fold, Title(TrailingCase) }

impl Mapping {
    pub(super) fn from_ffi(mapping: u8) -> Option<Self> {
        match mapping {
            0 => Some(Self::Lower),
            1 => Some(Self::Upper),
            2 => Some(Self::Fold),
            3 => Some(Self::Title(TrailingCase::Lower)),
            4 => Some(Self::Title(TrailingCase::Unchanged)),
            _ => None,
        }
    }

    pub(super) fn write(self, run: &str, locale: &LanguageIdentifier, output: &mut impl Write) -> fmt::Result {
        let mapper = CaseMapper::new();
        match self {
            Self::Upper if locale.language == langid!("el").language => greek::uppercase(run, mapper, output, |_, _| {}),
            Self::Upper => mapper.uppercase(run, locale).write_to(output),
            Self::Lower => mapper.lowercase(run, locale).write_to(output),
            Self::Fold => mapper.fold(run).write_to(output),
            Self::Title(trailing) => title_segment(run, locale, trailing, output),
        }
    }
}

pub(super) fn title_start(run: &str) -> Option<usize> {
    // ICU 78 skips uncased modifier letters when adjusting word starts.
    const HEAD: GeneralCategoryGroup = GeneralCategoryGroup::Letter
        .union(GeneralCategoryGroup::Number)
        .union(GeneralCategoryGroup::Symbol)
        .union(GeneralCategoryGroup::PrivateUse);
    let categories = CodePointMapData::<GeneralCategory>::new();
    let cased = CodePointSetData::new::<Cased>();
    run.find(|ch| match categories.get(ch) {
        GeneralCategory::ModifierLetter => cased.contains(ch),
        category => HEAD.contains(category),
    })
}

fn title_segment(run: &str, locale: &LanguageIdentifier, trailing: TrailingCase, output: &mut impl Write) -> fmt::Result {
    let Some(start) = title_start(run) else { return output.write_str(run) };
    let (prefix, word) = run.split_at(start);
    output.write_str(prefix)?;
    let mut options = TitlecaseOptions::default();
    options.trailing_case = Some(trailing);
    let mapper = TitlecaseMapper::new();
    let casing = CaseMapper::new();
    if locale.language == langid!("nl").language {
        // ICU4C pairs IJ even with U_TITLECASE_NO_LOWERCASE. The two
        // letters may each have a single acute accent, or neither.
        if let Some(end) = dutch_pair(word) {
            casing.uppercase(&word[..end], locale).write_to(output)?;
            if trailing == TrailingCase::Unchanged {
                return output.write_str(&word[end..]);
            }
            // Keep the pair as context for a following final sigma. Its
            // two letters and optional accents retain their UTF-8 widths.
            let lower = casing.lowercase_to_string(word, locale);
            return output.write_str(lower.get(end..).ok_or(fmt::Error)?);
        }
        return mapper.titlecase_segment(word, &langid!("und"), options).write_to(output);
    }
    let turkic = locale.language == langid!("az").language || locale.language == langid!("tr").language;
    if turkic && trailing == TrailingCase::Lower && word.starts_with('I') && word.contains('\u{307}') {
        // ICU4C uses the initial capital I as context when removing a
        // following dot above. ICU4X only does so for lowercase.
        let lower = casing.lowercase_to_string(word, locale);
        output.write_char('I')?;
        return output.write_str(lower.strip_prefix(['i', 'ı']).ok_or(fmt::Error)?);
    }
    mapper.titlecase_segment(word, locale, options).write_to(output)
}

fn dutch_pair(word: &str) -> Option<usize> {
    let mut chars = word.chars();
    let accented = match chars.next()? {
        'i' | 'I' | 'ı' if chars.as_str().starts_with('\u{301}') => {
            chars.next();
            true
        }
        'i' | 'I' | 'ı' => false,
        'í' | 'Í' => true,
        _ => return None,
    };
    if !matches!(chars.next()?, 'j' | 'J') {
        return None;
    }
    if accented && chars.next()? != '\u{301}' {
        return None;
    }
    let end = word.len() - chars.as_str().len();
    let categories = CodePointMapData::<GeneralCategory>::new();
    if chars.next().is_some_and(|ch| GeneralCategoryGroup::Mark.contains(categories.get(ch))) {
        return None;
    }
    Some(end)
}

pub(super) fn map(input: &[u16], mapping: Mapping, locale: Option<&[u16]>, limit: usize) -> Option<Vec<u16>> {
    let locale = language(locale);
    let mut output = BoundedUtf16 { units: Vec::new(), limit };
    let mut run = String::new();
    for decoded in char::decode_utf16(input.iter().copied()) {
        match decoded {
            Ok(ch) => run.push(ch),
            Err(error) => {
                mapping.write(&run, &locale, &mut output).ok()?;
                run.clear();
                output.push(error.unpaired_surrogate()).ok()?;
            }
        }
    }
    mapping.write(&run, &locale, &mut output).ok()?;
    Some(output.units)
}
