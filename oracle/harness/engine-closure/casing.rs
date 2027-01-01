#[path = "../engine-page/casing.rs"]
mod casing;

fn check(source: &[u16], upper: bool, locale: Option<&str>, expected: &[u16]) {
    let locale = locale.map(|name| name.encode_utf16().collect::<Vec<_>>());
    let map = |limit| casing::map_units(source, upper, locale.as_deref(), limit);
    assert_eq!(map(expected.len()).as_deref(), Some(expected), "source {source:x?}, locale {locale:?}, upper {upper}");
    assert_eq!(map(expected.len() + 1).as_deref(), Some(expected));
    if let Some(short) = expected.len().checked_sub(1) {
        assert_eq!(map(short), None);
    }
}

fn string(source: &str, upper: bool, locale: Option<&str>, expected: &str) {
    check(&source.encode_utf16().collect::<Vec<_>>(), upper, locale, &expected.encode_utf16().collect::<Vec<_>>());
}

#[test]
fn root_and_locale_mappings() {
    string("straße ﬃ", true, None, "STRASSE FFI");
    string("İ", false, None, "i\u{307}");
    string("istanbul Iİıi", true, Some("tr-TR"), "İSTANBUL IİIİ");
    string("I\u{307} I\u{301}", false, Some("tr"), "i ı\u{301}");
    string("i", true, Some("az-Latn-AZ-u-co-standard"), "İ");
    string("I\u{301} J\u{300}", false, Some("lt-LT"), "i\u{307}\u{301} j\u{307}\u{300}");
    string("i\u{307}", true, Some("lt"), "I");
    string("άι ή", true, Some("el"), "ΑΪ Ή");
    string("ΟΣ ΟΣΑ", false, None, "ος οσα");
    string("i", true, Some("en-US"), "I");
    string("i", true, Some("not_a_locale"), "I");
}

#[test]
fn utf16_boundaries_and_limits() {
    check(&[], true, None, &[]);
    check(&[0xd800, 0xd800, 0xdc00, 0xdc00], true, None, &[0xd800, 0xd800, 0xdc00, 0xdc00]);
    check(&[0x039f, 0x03a3, 0xd800, 0x0391], false, None, &[0x03bf, 0x03c2, 0xd800, 0x03b1]);
    check(&[0x49, 0xd800, 0x0307], false, Some("tr"), &[0x131, 0xd800, 0x0307]);
    check(&[0x0069, 0xd800, 0x0307], true, Some("lt"), &[0x49, 0xd800, 0x0307]);
    check(&[0xd801, 0xdc28, 0xdc00, 0xd801, 0xdc00], true, None, &[0xd801, 0xdc00, 0xdc00, 0xd801, 0xdc00]);
    check(&[0x49, 0x0307], false, Some("tr"), &[0x69]);
}

#[test]
fn fold_expansion_at_the_unit_limit() {
    let input = [0x00df, 0xd800, 0x0130];
    let expected = [0x73, 0x73, 0xd800, 0x69, 0x0307];
    assert_eq!(casing::map(&input, casing::Mapping::Fold, None, 5).as_deref(), Some(expected.as_slice()));
    assert_eq!(casing::map(&input, casing::Mapping::Fold, None, 4), None);
    assert_eq!(casing::map(&[], casing::Mapping::Fold, None, 0), Some(Vec::new()));
}
