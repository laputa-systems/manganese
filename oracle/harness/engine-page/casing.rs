use core::fmt::{self, Write};

use icu_casemap::CaseMapper;
use icu_locale_core::{langid, LanguageIdentifier, Locale};
use writeable::Writeable;

#[path = "greek.rs"]
mod greek;

// The caller has already selected a locale using ECMA-402. An unavailable or
// malformed locale falls back to root, as the LibUnicode entry point does.
fn language(locale: Option<&[u16]>) -> LanguageIdentifier {
    locale
        .and_then(|units| String::from_utf16(units).ok())
        .and_then(|name| name.parse::<Locale>().ok())
        .map(|locale| locale.id)
        .unwrap_or_else(|| langid!("und"))
}

struct BoundedUtf16 {
    units: Vec<u16>,
    limit: usize,
}

impl BoundedUtf16 {
    fn push(&mut self, unit: u16) -> fmt::Result {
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

/// Default (non-Turkic) full case folding.
pub fn fold_units(input: &[u16], limit: usize) -> Option<Vec<u16>> {
    map(input, Mapping::Fold, None, limit)
}

#[derive(Clone, Copy)]
enum Mapping { Lower, Upper, Fold }

fn map(input: &[u16], mapping: Mapping, locale: Option<&[u16]>, limit: usize) -> Option<Vec<u16>> {
    let locale = language(locale);
    let mapper = CaseMapper::new();
    let mut output = BoundedUtf16 { units: Vec::new(), limit };
    let mut run = String::new();
    let append = |run: &str, output: &mut BoundedUtf16| {
        match mapping {
            Mapping::Upper if locale.language == langid!("el").language => greek::uppercase(run, mapper, output),
            Mapping::Upper => mapper.uppercase(run, &locale).write_to(output),
            Mapping::Lower => mapper.lowercase(run, &locale).write_to(output),
            Mapping::Fold => mapper.fold(run).write_to(output),
        }
    };
    for decoded in char::decode_utf16(input.iter().copied()) {
        match decoded {
            Ok(ch) => run.push(ch),
            Err(error) => {
                append(&run, &mut output).ok()?;
                run.clear();
                output.push(error.unpaired_surrogate()).ok()?;
            }
        }
    }
    append(&run, &mut output).ok()?;
    Some(output.units)
}
