use core::{ffi::c_void, fmt};
use icu_locale_core::{langid, LanguageIdentifier};

use super::casing::Mapping;

// ICU's UTF-8 CaseMap accepts raw locale IDs. An immediate '@' does not
// delimit a language, while '-' and '_' do. Only casing tailorings matter.
fn case_language(name: &[u8]) -> LanguageIdentifier {
    let language = name.split(|byte| matches!(byte, b'-' | b'_')).next().unwrap_or_default();
    for (short, long, locale) in [
        (b"tr", b"tur", langid!("tr")),
        (b"az", b"aze", langid!("az")),
        (b"lt", b"lit", langid!("lt")),
        (b"el", b"ell", langid!("el")),
        (b"hy", b"hye", langid!("hy")),
    ] {
        if language.eq_ignore_ascii_case(short) || language.eq_ignore_ascii_case(long) {
            return locale;
        }
    }
    langid!("und")
}

struct Bytes(Vec<u8>);

impl Bytes {
    fn append(&mut self, bytes: &[u8]) -> fmt::Result {
        self.0.try_reserve(bytes.len()).map_err(|_| fmt::Error)?;
        self.0.extend_from_slice(bytes);
        Ok(())
    }
}

impl fmt::Write for Bytes {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.append(text.as_bytes())
    }
}

/// Map valid runs separately. ICU preserves malformed bytes and treats
/// them as case context boundaries, including lone surrogate encodings.
///
/// # Safety
/// Each nonempty byte range must be readable within one allocation and
/// no larger than isize::MAX. The callback must synchronously copy the
/// borrowed bytes into the caller's live builder and must not unwind.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn manganese_utf8_casing(
    text: *const u8, length: usize, mapping: u8,
    name: *const u8, name_length: usize, context: *mut c_void,
    append: unsafe extern "C" fn(*mut c_void, *const u8, usize) -> bool,
) -> bool {
    let mapping = match mapping {
        0 => Mapping::Lower,
        1 => Mapping::Upper,
        2 => Mapping::Fold,
        _ => return false,
    };
    // SAFETY: The caller supplies both borrowed buffers, allowing null for empty spans.
    let input = if length == 0 { &[] } else { unsafe { core::slice::from_raw_parts(text, length) } };
    // SAFETY: The same range contract applies to the locale name.
    let name = if name_length == 0 { &[] } else { unsafe { core::slice::from_raw_parts(name, name_length) } };
    let locale = case_language(name);
    let mut output = Bytes(Vec::new());
    if output.0.try_reserve(input.len()).is_err() {
        return false;
    }
    for chunk in input.utf8_chunks() {
        if mapping.write(chunk.valid(), &locale, &mut output).is_err()
            || output.append(chunk.invalid()).is_err()
        {
            return false;
        }
    }
    // SAFETY: The owned output lives through the synchronous callback.
    unsafe { append(context, output.0.as_ptr(), output.0.len()) }
}
