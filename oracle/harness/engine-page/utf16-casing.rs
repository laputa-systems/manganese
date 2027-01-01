use core::ffi::c_void;

use super::casing::{fold_units, map_units};

/// Map the caller's UTF-16 units and borrow the result for the callback.
/// `language` is the ASCII language from the already-resolved ICU locale.
///
/// # Safety
/// Nonempty input and language buffers must be aligned, initialized, and
/// readable for the call, in single allocations no larger than `isize::MAX`
/// bytes. The caller must supply a context valid for all accesses by the
/// callback until it returns. The callback may read the borrowed output only
/// during that call, must not modify any buffer, and must not unwind across FFI.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn manganese_utf16_casing(
    text: *const u16,
    length: usize,
    mapping: u8,
    language: *const u8,
    language_length: usize,
    context: *mut c_void,
    consume: unsafe extern "C" fn(*mut c_void, *const u16, usize),
) -> bool {
    // SAFETY: The caller supplies readable buffers; zero lengths allow null.
    let input = if length == 0 { &[] } else { unsafe { core::slice::from_raw_parts(text, length) } };
    // SAFETY: The caller guarantees the same for the language bytes.
    let language = if language_length == 0 { &[] } else { unsafe { core::slice::from_raw_parts(language, language_length) } };
    let locale: Vec<u16> = language.iter().map(|&unit| u16::from(unit)).collect();
    let output = match mapping {
        0 => map_units(input, false, Some(&locale), usize::MAX),
        1 => map_units(input, true, Some(&locale), usize::MAX),
        2 => fold_units(input, usize::MAX),
        _ => return false,
    };
    let Some(output) = output else { return false };
    // SAFETY: The callback and context are valid, and output lives through the call.
    unsafe { consume(context, output.as_ptr(), output.len()) };
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" fn count(context: *mut c_void, _output: *const u16, length: usize) {
        // SAFETY: The test passes an exclusive pointer to a usize.
        unsafe { *context.cast::<usize>() = length + 1 };
    }

    #[test]
    fn empty_and_invalid_mapping() {
        let mut calls = 0usize;
        let context = (&mut calls as *mut usize).cast();
        // SAFETY: Zero-length buffers may be null; context is valid for the callback.
        assert!(unsafe { manganese_utf16_casing(core::ptr::null(), 0, 2, core::ptr::null(), 0, context, count) });
        assert_eq!(calls, 1);
        // SAFETY: The same valid arguments are used with an invalid operation.
        assert!(!unsafe { manganese_utf16_casing(core::ptr::null(), 0, 9, core::ptr::null(), 0, context, count) });
        assert_eq!(calls, 1);
    }
}
