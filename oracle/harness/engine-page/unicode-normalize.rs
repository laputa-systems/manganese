use core::ffi::c_void;

use super::normalization::{normalize_units, NormalizationForm};

/// The result is borrowed only for the duration of the callback. No callback
/// is made when the bounded normalization fails.
///
/// # Safety
/// For a nonzero length, `text` must point to that many initialized, aligned
/// UTF-16 units in one allocation, readable for the call and no larger than
/// `isize::MAX` bytes. The caller must provide a `context` valid for all
/// accesses by `consume` until it returns. The callback may read the borrowed
/// output only for its duration, must not mutate either buffer, and must not
/// unwind across this ABI.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn manganese_unicode_normalize(
    text: *const u16,
    length: usize,
    form: u8,
    max_length: usize,
    context: *mut c_void,
    consume: unsafe extern "C" fn(*mut c_void, *const u16, usize),
) -> bool {
    let form = match form {
        0 => NormalizationForm::NFD,
        1 => NormalizationForm::NFC,
        2 => NormalizationForm::NFKD,
        3 => NormalizationForm::NFKC,
        _ => return false,
    };
    // SAFETY: The caller supplies a readable buffer of length UTF-16 units.
    // Empty inputs need not have a non-null pointer.
    let input = if length == 0 { &[] } else { unsafe { core::slice::from_raw_parts(text, length) } };
    let Some(output) = normalize_units(input, form, max_length) else { return false };
    // SAFETY: The caller supplies the callback and context; output lives through the call.
    unsafe { consume(context, output.as_ptr(), output.len()) };
    true
}
