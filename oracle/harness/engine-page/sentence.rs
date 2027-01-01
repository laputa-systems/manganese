use icu_properties::CodePointMapData;
use icu_properties::props::SentenceBreak as Break;
use std::mem::MaybeUninit;
use std::slice;

type Exception = (usize, &'static [u16]);
include!("sentence_exceptions.rs");

// Paired with SentenceStatus in LibUnicode/Segmenter.cpp.
#[repr(u8)]
pub(crate) enum SentenceStatus {
    Other,
    Suppressed,
    Separator,
}

// ICU's standard filter clears the rule status even when default
// fallback produces an empty exception list. Direct break resources
// without exceptions (including the Korean dictionary) skip the filter.
fn standard_filter(locale: &[u8]) -> Option<&'static [Exception]> {
    let mut fields = locale.split(|&b| b == b'_');
    let language = fields.next()?;
    let subtag = fields.next().unwrap_or_default();
    if inherits_root(language, subtag) {
        return None;
    }
    // CLDR routes Latin Hindi through en-IN and Haitian through fr-HT.
    // A non-default script otherwise falls back to an empty filter.
    let script = if subtag.len() == 4 { subtag } else { &[] };
    match (language, script) {
        (b"hi", b"Latn") => Some(exceptions(b"en")),
        (b"ht", b"" | b"Latn") => Some(exceptions(b"fr")),
        (b"el", b"" | b"Grek") | (b"ja", b"" | b"Jpan") |
        (b"ko", b"" | b"Kore") | (b"zh", b"" | b"Hans" | b"Hant") => None,
        (_, b"") | (b"ru", b"Cyrl") | (b"de" | b"en" | b"es" | b"fr" | b"it" | b"pt", b"Latn") => {
            Some(exceptions(language))
        }
        _ => Some(&[]),
    }
}

// ICU skips one trailing ASCII space and searches backwards for the
// longest head ending at the first period. The forward trie accepts a
// leaf, or a partial abbreviation if the text ends during the match.
fn suppressed(text: &[u16], end: usize, rules: &[Exception]) -> bool {
    let before = &text[..end];
    let before = before.strip_suffix(&[b' ' as u16]).unwrap_or(before);
    let mut longest = 0;
    for &(prefix, rule) in rules {
        if prefix < longest {
            break;
        }
        if !before.ends_with(&rule[..prefix]) {
            continue;
        }
        longest = prefix;
        let rest = &text[before.len() - prefix..];
        if rest.starts_with(rule) || rule.starts_with(rest) {
            return true;
        }
    }
    false
}

// UBRK_SENTENCE_SEP is 100, inside LibUnicode's word-like status
// range. Look past the trailing punctuation, spaces and separators.
fn status(sentence: &[u16], greek: bool) -> SentenceStatus {
    let properties = CodePointMapData::<Break>::new();
    let mut terminal = false;
    for scalar in char::decode_utf16(sentence.iter().copied()) {
        let ch = scalar.unwrap_or(char::REPLACEMENT_CHARACTER);
        if greek && matches!(ch, ';' | '\u{37e}') {
            terminal = true;
            continue;
        }
        match properties.get(ch) {
            Break::ATerm | Break::STerm => terminal = true,
            Break::Format | Break::Extend | Break::Close | Break::Sp | Break::CR | Break::LF | Break::Sep => (),
            _ => terminal = false,
        }
    }
    if terminal { SentenceStatus::Other } else { SentenceStatus::Separator }
}

// SAFETY: The C++ declaration is the only caller of this symbol.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn manganese_sentence_statuses(
    text: *const u16,
    len: usize,
    boundaries: *const u32,
    count: usize,
    locale: *const u8,
    locale_len: usize,
    greek: bool,
    output: *mut MaybeUninit<SentenceStatus>,
) -> bool {
    if len == 0 || len > i32::MAX as usize || count < 2 || count > len + 1 {
        return false;
    }
    // SAFETY: LibUnicode retains the nonempty UTF-16 and offset vectors and
    // the optional locale bytes unchanged. The separate output vector owns
    // count writable slots. The caller bounds lengths by the signed ICU limit.
    let text = unsafe { slice::from_raw_parts(text, len) };
    let boundaries = unsafe { slice::from_raw_parts(boundaries, count) };
    let output = unsafe { slice::from_raw_parts_mut(output, count) };
    let filter = if locale_len == 0 {
        None
    } else {
        // SAFETY: The locale is nonempty here and borrowed for this call.
        standard_filter(unsafe { slice::from_raw_parts(locale, locale_len) })
    };
    output[0].write(SentenceStatus::Other);
    for (pair, slot) in boundaries.windows(2).zip(&mut output[1..]) {
        let (start, end) = (pair[0] as usize, pair[1] as usize);
        if start >= end || end > len {
            return false;
        }
        slot.write(match filter {
            Some(rules) if suppressed(text, end, rules) => SentenceStatus::Suppressed,
            Some(_) => SentenceStatus::Other,
            None => status(&text[start..end], greek),
        });
    }
    true
}
