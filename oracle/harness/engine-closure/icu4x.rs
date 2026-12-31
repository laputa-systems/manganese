// ABI from node-build/rust/icu4x/node-icu4x.h at e4ffde30.
#[link(name = "node_icu4x", kind = "static")]
unsafe extern "C" {
    unsafe fn node_icu4x_normalize(form: u32, input: *const u16, len: usize, output: *mut u16, capacity: usize) -> isize;
    unsafe fn node_icu4x_case(upper: u32, locale: u32, input: *const u16, len: usize, output: *mut u16, capacity: usize) -> isize;
}

// LibJS NormalizationForm orders decomposition before composition in both pairs.
#[derive(Clone, Copy)]
enum Form { Nfd = 1, Nfc = 0, Nfkd = 3, Nfkc = 2 }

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

#[test]
fn unicode_normalization() {
    let data = std::fs::read_to_string(std::env::var_os("NORMALIZATION_TEST").unwrap()).unwrap();
    let mut rows = 0;
    for line in data.lines() {
        let row = line.split('#').next().unwrap().trim();
        if row.is_empty() || row.starts_with('@') { continue; }
        let columns: Vec<Vec<u16>> = row.strip_suffix(';').unwrap().split(';').map(|column| {
            column.split_whitespace().map(|hex| {
                char::from_u32(u32::from_str_radix(hex, 16).unwrap()).unwrap()
            }).collect::<String>().encode_utf16().collect()
        }).collect();
        assert_eq!(columns.len(), 5);
        for (i, text) in columns.iter().enumerate() {
            check(Form::Nfd, text, &columns[if i < 3 { 2 } else { 4 }]);
            check(Form::Nfc, text, &columns[if i < 3 { 1 } else { 3 }]);
            check(Form::Nfkd, text, &columns[4]);
            check(Form::Nfkc, text, &columns[3]);
        }
        rows += 1;
    }
    assert_eq!(rows, 20034);
}

#[test]
fn isolated_surrogates() {
    let decomposed = [0xd800, 0x65, 0x301, 0xdc00];
    let composed = [0xd800, 0xe9, 0xdc00];
    for form in [Form::Nfc, Form::Nfkc] { check(form, &decomposed, &composed); }
    for form in [Form::Nfd, Form::Nfkd] { check(form, &composed, &decomposed); }
}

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
