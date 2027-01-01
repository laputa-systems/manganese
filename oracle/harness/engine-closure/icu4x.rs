// ABI from node-build/rust/icu4x/node-icu4x.h at e4ffde30.
#[link(name = "node_icu4x", kind = "static")]
unsafe extern "C" {
    unsafe fn node_icu4x_normalize(form: u32, input: *const u16, len: usize, output: *mut u16, capacity: usize) -> isize;
    unsafe fn node_icu4x_case(upper: u32, locale: u32, input: *const u16, len: usize, output: *mut u16, capacity: usize) -> isize;
}

use normalization_vectors::Form;

enum Locale { Root = 0, Turkish = 1, Greek = 2, Lithuanian = 3, Azeri = 4 }

fn check(form: Form, source: &[u16], expected: &[u16]) {
    let mut buffer = vec![0xffff; expected.len()];
    let mut call = |capacity| {
        assert!(capacity <= buffer.len());
        // SAFETY: source and buffer are disjoint and both capacities fit the allocation.
        unsafe { node_icu4x_normalize(form as u32, source.as_ptr(), source.len(), buffer.as_mut_ptr(), capacity) }
    };
    let size = call(0);
    if size == -2 {
        assert_eq!(source, expected);
        return;
    }
    assert_eq!(size, expected.len() as isize);
    assert_eq!(call(expected.len()), size);
    assert_eq!(buffer, expected);
}

mod normalization_vectors;

#[test]
fn casing() {
    for (upper, locale, text, expected) in [
        (true, Locale::Root, "straße", "STRASSE"),
        (true, Locale::Turkish, "i", "İ"),
        (false, Locale::Turkish, "I", "ı"),
        (true, Locale::Greek, "άδικος", "ΑΔΙΚΟΣ"),
        (false, Locale::Lithuanian, "I\u{301}", "i\u{307}\u{301}"),
        (true, Locale::Azeri, "i", "İ"),
    ] {
        let source: Vec<u16> = text.encode_utf16().collect();
        let mut result = [0; 16];
        // SAFETY: the two buffers are disjoint and both lengths count u16 elements.
        let size = unsafe {
            node_icu4x_case(u32::from(upper), locale as u32, source.as_ptr(), source.len(), result.as_mut_ptr(), result.len())
        };
        assert_eq!(size, expected.encode_utf16().count() as isize);
        assert!(result[..size as usize].iter().copied().eq(expected.encode_utf16()));
    }
}
