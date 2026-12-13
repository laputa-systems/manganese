use std::path::Path;

fn render(body: &str) -> std::io::Result<svg::Image> {
    let xml = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="16">{body}</svg>"#);
    svg::render(Path::new(env!("CARGO_BIN_EXE_svg")), xml.as_bytes())
}

#[test]
fn premultiplied() {
    let image = render("<rect width='10' height='5' fill='red' opacity='.5'/>").unwrap();
    assert_eq!((image.width, image.height), (32, 16));
    assert_eq!(&image.premultiplied_rgba[..4], &[128, 0, 0, 128]);
    assert_eq!(&image.premultiplied_rgba[40..44], &[0; 4]);
}

#[test]
fn hostile_images() {
    for body in [
        "<image href='file:///etc/passwd'/>",
        "<use href='https://example.com/image.svg#id'/>",
        "<rect fill='url(https://example.com/paint)'/>",
        "<use id='a' href='#b'/><use id='b' href='#a'/>",
        "<g id='a'><use href='#a'/></g>",
        &format!("{}{}", "<g>".repeat(80), "</g>".repeat(80)),
        &" ".repeat(svg::MAX_INPUT),
    ] {
        assert_eq!(render(body).unwrap_err().kind(), std::io::ErrorKind::InvalidData);
    }
    for xml in [
        "<svg xmlns='http://www.w3.org/2000/svg' width='200000' height='9'/>",
        "<!DOCTYPE svg [<!ENTITY a 'x'>]><svg xmlns='http://www.w3.org/2000/svg'>&a;</svg>",
    ] {
        assert!(svg::render(Path::new(env!("CARGO_BIN_EXE_svg")), xml.as_bytes()).is_err());
    }
}

#[test]
fn gradient_curve_and_blur() {
    let image = render("<linearGradient id='g'><stop stop-color='red'/><stop offset='1' stop-color='blue'/></linearGradient><filter id='b'><feGaussianBlur stdDeviation='1'/></filter><circle cx='12' cy='8' r='6' fill='url(#g)' filter='url(#b)'/>").unwrap();
    let row = &image.premultiplied_rgba[8 * 32 * 4..];
    assert!(row[32] > row[34] && row[64] < row[66]);
    assert!((1..255).contains(&row[27]));
}

#[cfg(feature = "embedded-fonts")]
#[test]
fn frozen_text() {
    let image = render("<text y='12' font-family='sans-serif' font-size='12'>Hi</text>").unwrap();
    assert!(image.premultiplied_rgba.as_chunks::<4>().0.iter().filter(|p| p[3] > 0).count() > 12);
}

#[cfg(not(feature = "embedded-fonts"))]
#[test]
fn unavailable_fonts_do_not_silently_erase_text() {
    assert!(render("<text y='12'>Hello</text>").is_err());
}

#[test]
fn isolated_pattern_allocation() {
    let body = "<pattern id='p' width='16384' height='16384' patternUnits='userSpaceOnUse'><rect width='1' height='1'/></pattern><rect width='1' height='1' fill='url(#p)'/>";
    assert!(render(body).is_err());
    assert_eq!(render("<rect width='1' height='1'/>").unwrap().premultiplied_rgba[3], 255);
}
