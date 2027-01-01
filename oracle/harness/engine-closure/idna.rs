#[path = "../engine-page/url-idna.rs"]
mod url_idna;
use libunicode_rust::idna::{ToAsciiOptions, idna_to_ascii_utf16};
use std::{env, fs};
use url_idna::to_ascii as candidate;

fn reference(domain: &[u16], strict: bool) -> Option<String> {
    idna_to_ascii_utf16(domain, ToAsciiOptions {
        check_hyphens: strict,
        check_bidi: true,
        check_joiners: true,
        use_std3_ascii_rules: strict,
        transitional_processing: false,
        verify_dns_length: strict,
        ignore_invalid_punycode: false,
    })
}

fn source(text: &str) -> Vec<u16> {
    let mut units = Vec::new();
    let text = text.trim_matches([' ', '\t']);
    if text == "\"\"" { return units; }
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => match chars.next().unwrap() {
                'u' => {
                    let hex = chars.by_ref().take(4).collect::<String>();
                    assert_eq!(hex.len(), 4);
                    units.push(u16::from_str_radix(&hex, 16).unwrap());
                }
                'x' => {
                    assert_eq!(chars.next(), Some('{'));
                    let hex = chars.by_ref().take_while(|c| *c != '}').collect::<String>();
                    let ch = char::from_u32(u32::from_str_radix(&hex, 16).unwrap()).unwrap();
                    units.extend_from_slice(ch.encode_utf16(&mut [0; 2]));
                }
                other => panic!("unexpected escape {other}"),
            },
            _ => units.extend_from_slice(ch.encode_utf16(&mut [0; 2])),
        }
    }
    units
}

fn main() {
    let path = env::args_os().nth(1).unwrap();
    let contents = fs::read_to_string(path).unwrap();
    let mut cases = Vec::new();
    for (line, text) in contents.lines().enumerate() {
        let text = text.split('#').next().unwrap();
        if text.trim().is_empty() { continue; }
        let item = text.split(';').next().unwrap();
        assert!(text.split(';').count() >= 7);
        cases.push((line + 1, source(item)));
    }
    assert_eq!(cases.len(), 6391);
    println!("UTS46 rows={}", cases.len());
    for (line, d) in cases.clone() {
        let mut with_suffix = d;
        with_suffix.extend(".例".encode_utf16());
        cases.push((line, with_suffix));
    }
    for d in [vec![0xd800], vec![0xdc00], vec![0x61, 0x00, 0xe9], vec![0x61, 0xd800, 0x62],
        vec![0x61; 63], vec![0x61; 64], vec![0x61; 256]] {
        cases.push((0, d));
    }
    for text in ["", "example.org.", "bücher.de.", "_srv.例", "foo--bar.example", "-test.例", "2.مثال", "⭐.example", "faß.example"] {
        cases.push((0, text.encode_utf16().collect()));
    }
    for n in [1, 62, 63, 64, 249, 250, 251, 252, 253, 254, 255, 256, 999, 1000, 1001, 1999, 2000, 2001, 4096] {
        for prefix in ["a", "é", "例", "aé", "x.", "xn--e", "a-", "\u{301}"] {
            for suffix in ["", ".test", "。例", "."] {
                let s = prefix.repeat(n) + suffix;
                cases.push((n, s.encode_utf16().collect()));
            }
        }
    }
    assert_eq!(cases.len(), 13406);
    for strict in [false, true] {
        let mut valid = 0;
        for (line, domain) in &cases {
            let expected = reference(domain, strict);
            assert_eq!(candidate(domain, strict), expected, "strict={strict} row={line} length={}", domain.len());
            valid += usize::from(expected.is_some());
        }
        assert_eq!(valid, if strict { 1192 } else { 2076 });
        let mut count = 0;
        for ch in (0..=0x10ffff).filter_map(char::from_u32) {
            let mut name = [0x61; 5];
            let length = ch.encode_utf16(&mut name[1..]).len();
            let unit = &name[1..=length];
            assert_eq!(candidate(unit, strict), reference(unit, strict), "strict={strict} scalar={ch:?}");
            name[length + 1] = b'.' as u16;
            name[length + 2] = 0x8a66;
            let label = &name[..length + 3];
            assert_eq!(candidate(label, strict), reference(label, strict), "strict={strict} label={ch:?}");
            count += 1;
        }
        assert_eq!(count, 1_112_064);
        println!("strict={strict} cases={} valid={valid} scalars={count} labels={count}", cases.len());
    }
}
