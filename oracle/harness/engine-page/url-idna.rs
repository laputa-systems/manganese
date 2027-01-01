use idna::uts46::{AsciiDenyList, DnsLength, ErrorPolicy, Hyphens, ProcessingSuccess, Uts46};

pub(super) fn to_ascii(domain: &[u16], strict: bool) -> Option<String> {
    // Keep the LibUnicode input bound before converting the URL parser's UTF-16 view.
    if domain.len() > i32::MAX as usize - 16 {
        return None;
    }
    let source = String::from_utf16(domain).ok()?;
    let uts = Uts46::new();
    if strict {
        return uts
            .to_ascii(source.as_bytes(), AsciiDenyList::STD3, Hyphens::Check, DnsLength::VerifyAllowRootDot)
            .ok()
            .map(|s| s.into_owned());
    }
    let mut result = String::new();
    let mut valid = true;
    let status = uts
        .process(
            source.as_bytes(),
            AsciiDenyList::EMPTY,
            Hyphens::Allow,
            ErrorPolicy::FailFast,
            |label, _, _| {
                // UTS #46 §4.1, criterion 4 applies to the decoded label when CheckHyphens is false.
                valid &= !label.starts_with(&['x', 'n', '-', '-']);
                false
            },
            &mut result,
            None,
        )
        .ok()?;
    if !valid {
        return None;
    }
    Some(match status {
        ProcessingSuccess::Passthrough => source,
        ProcessingSuccess::WroteToSink => result,
    })
}

#[cfg(test)]
mod tests {
    use super::to_ascii;

    fn convert(text: &str, strict: bool) -> Option<String> {
        to_ascii(&text.encode_utf16().collect::<Vec<_>>(), strict)
    }

    #[test]
    fn url_modes() {
        for strict in [true, false] {
            assert_eq!(convert("Faß.Example.", strict).as_deref(), Some("xn--fa-hia.example."));
            assert!(to_ascii(&[0xd800], strict).is_none());
            assert!(convert("xn--xn---epa.例", strict).is_none());
            assert!(convert("a\u{200d}.test", strict).is_none());
            assert_eq!(convert("a--b.例", strict).as_deref(), Some("a--b.xn--fsq"));
        }
        for name in ["_test.例", "ab--é.test", "a..例", "-test.例", &"a".repeat(64)] {
            assert!(convert(name, true).is_none());
            assert!(convert(name, false).is_some());
        }
    }

    #[test]
    fn url_parser_accepts_ascii_after_a_validation_error() {
        use super::super::{UrlInput, domain_to_ascii_into};

        for (name, strict, result) in [
            ("XN--XN---EPA", false, Some("xn--xn---epa")),
            ("XN--XN---EPA", true, None),
            ("XN--XN---EPA.例", false, None),
            ("Faß.Example.", false, Some("xn--fa-hia.example.")),
            ("Faß.Example.", true, Some("xn--fa-hia.example.")),
            ("bad host.例", false, None),
        ] {
            let mut output = String::from("https://");
            assert_eq!(domain_to_ascii_into(UrlInput::from(name), strict, &mut output), result.is_some());
            assert_eq!(output, format!("https://{}", result.unwrap_or("")));
        }
    }
}
