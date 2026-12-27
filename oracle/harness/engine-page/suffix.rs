struct SuffixEntry {
    start: u32,
    len: u16,
    exact: bool,
    children: bool,
}

impl SuffixEntry {
    fn name(&self) -> &'static [u8] {
        let start = self.start as usize;
        &SUFFIX_NAMES[start..start + usize::from(self.len)]
    }

    fn lookup(name: &[u8]) -> Option<&'static Self> {
        let index = SUFFIX_ENTRIES.binary_search_by(|entry| entry.name().cmp(name)).ok()?;
        Some(&SUFFIX_ENTRIES[index])
    }
}

/// Check a normalized domain supplied by LibURL.
///
/// # Safety
/// Null, empty and longer-than-isize spans are rejected without reading.
/// Otherwise `bytes` must point into one live allocation containing at
/// least `length` initialized bytes, immutable until this call returns.
/// Byte alignment is sufficient. The span must not wrap the address space.
///
/// SAFETY: PublicSuffixData.cpp is the sole caller and the static page
/// supplies the only definition of this symbol.
#[unsafe(no_mangle)]
unsafe extern "C" fn manganese_page_public_suffix(bytes: *const u8, length: usize, include_star: bool) -> bool {
    if bytes.is_null() || length == 0 || length > isize::MAX as usize { return false; }
    // SAFETY: the caller lends the checked span for this synchronous lookup.
    let domain = unsafe { std::slice::from_raw_parts(bytes, length) };
    let name = domain.strip_suffix(b".").unwrap_or(domain);
    if name.is_empty() { return false; }
    if include_star && !name.contains(&b'.') { return true; }
    if let Some(entry) = SuffixEntry::lookup(name) {
        return entry.exact;
    }
    name.splitn(2, |b| *b == b'.').nth(1)
        .and_then(SuffixEntry::lookup)
        .is_some_and(|parent| parent.children)
}

#[cfg(test)]
#[test]
fn page_suffix_agrees_with_host() {
    let mut names = std::collections::BTreeSet::new();
    for line in std::str::from_utf8(SUFFIX_DATA).unwrap().lines() {
        let rule = line.trim();
        if rule.is_empty() || rule.starts_with("//") { continue; }
        let ascii = idna::domain_to_ascii(rule.trim_start_matches('!')).unwrap();
        let starts = std::iter::once(0).chain(ascii.match_indices('.').map(|(i, _)| i + 1));
        for i in starts {
            names.insert(ascii[i..].to_owned());
        }
    }
    for name in names {
        for key in [name.to_string(), format!("test.{name}"), format!("more.test.{name}"), format!("{name}.")] {
            let reference = suffix_lists().all.suffix(key.as_bytes());
            for star in [true, false] {
                let expected = reference.is_some_and(|item| item.as_bytes() == key.as_bytes() && (star || item.is_known()));
                // SAFETY: the test supplies a live string through the call.
                let matched = unsafe { manganese_page_public_suffix(key.as_ptr(), key.len(), star) };
                assert_eq!(matched, expected, "{key} with star={star}");
            }
        }
    }
}

#[cfg(test)]
#[test]
fn page_suffix_rule_types() {
    fn matches(domain: &str, star: bool) -> bool {
        // SAFETY: these normalized domains outlive the call.
        unsafe { manganese_page_public_suffix(domain.as_ptr(), domain.len(), star) }
    }
    let tail = &b".com"[1..];
    // SAFETY: the callback rejects null pointers and oversized spans before
    // reading. The final call borrows three initialized bytes of a static.
    unsafe {
        assert!(!manganese_page_public_suffix(std::ptr::null(), 1, true));
        assert!(!manganese_page_public_suffix(tail.as_ptr(), usize::MAX, true));
        assert!(manganese_page_public_suffix(tail.as_ptr(), tail.len(), false));
    }
    for (domain, known, implicit) in [
        ("", false, false),
        (".", false, false),
        ("com", true, true),
        ("example.com", false, false),
        ("github.io", true, true),
        ("tenant.github.io", false, false),
        ("xn--55qx5d.cn", true, true),
        ("foo.ck", true, true),
        ("www.ck", false, false),
        ("city.kawasaki.jp", false, false),
        ("kawasaki.jp", false, false),
        ("ward.kawasaki.jp", true, true),
        ("unknown.invalid", false, false),
        ("invalid", false, true),
    ] {
        assert_eq!(matches(domain, false), known, "{domain}");
        assert_eq!(matches(domain, true), implicit, "{domain}");
    }
}
