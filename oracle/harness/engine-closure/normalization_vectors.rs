use super::check;

// LibJS NormalizationForm orders decomposition before composition in both pairs.
#[derive(Clone, Copy)]
pub(super) enum Form { Nfd = 1, Nfc = 0, Nfkd = 3, Nfkc = 2 }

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
    check(Form::Nfc, &[], &[]);
    check(Form::Nfc, &[0xd800, 0xd800, 0xdc00, 0xdc00], &[0xd800, 0xd800, 0xdc00, 0xdc00]);
    check(Form::Nfc, &[0x65, 0xd800, 0x301], &[0x65, 0xd800, 0x301]);
    let decomposed = [0xd800, 0x65, 0x301, 0xdc00];
    let composed = [0xd800, 0xe9, 0xdc00];
    for form in [Form::Nfc, Form::Nfkc] { check(form, &decomposed, &composed); }
    for form in [Form::Nfd, Form::Nfkd] { check(form, &composed, &decomposed); }
}
