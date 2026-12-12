use font_match::{Slant, Style};

#[test]
fn preserves_family_style_and_coverage() {
    let style = Style::new(700, Slant::Italic).unwrap();
    let sans = font_match::match_family("sans-serif", style).unwrap();
    assert_eq!(sans.postscript_name(), "NotoSans-BoldItalic");
    assert_eq!(sans.face_index(), 0);
    assert!(font_match::match_family("Arial", Style::REGULAR).is_none());
    assert!(font_match::match_family("Noto Sans\0 Serif", Style::REGULAR).is_none());
    let oblique = Style::new(721, Slant::Oblique).unwrap();
    assert_eq!(
        font_match::match_family("MATH", oblique).unwrap().postscript_name(),
        "NotoSansMath-Regular",
    );
    assert!(font_match::match_family("math ", oblique).is_none());
    assert_eq!(
        font_match::match_family("serif ", Style::new(210, Slant::Upright).unwrap())
            .unwrap().postscript_name(),
        "NotoSerif-Regular",
    );
    assert_eq!(
        font_match::fallback_for_char('👪', "und-zsye").unwrap().postscript_name(),
        "NotoSansSymbols2-Regular"
    );
    for (character, locale) in [('日', "ja"), ('汉', "zh-CN"), ('한', "ko"), ('😀', "und-zsye")] {
        assert!(font_match::fallback_for_char(character, locale).is_none());
    }
}

#[cfg(feature = "embedded-fonts")]
#[test]
fn matches_to_the_embedded_archive_bytes() {
    let faces = font_match::faces();
    assert_eq!(faces.len(), 25);
    for face in faces {
        assert_eq!(face.face_index(), 0);
        let bytes = face.bytes();
        assert!(bytes.starts_with(&[0, 1, 0, 0]) && bytes.len() > 100_000, "{}", face.file_name());
    }
    let face = font_match::match_family("serif", Style::REGULAR).unwrap();
    assert_eq!(face.file_name(), "NotoSerif-Regular.ttf");
    assert_eq!(face.bytes(), font_match::faces().find(|entry| entry == &face).unwrap().bytes());
}
