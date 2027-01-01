use icu_locale::{LanguageIdentifier, LocaleExpander, LocaleFallbacker};
use icu_locale::subtags::{Language, Region, Script, language, region, script};
use std::ffi::{CStr, c_char};

include!("locale_aliases.rs");
include!("keyword_aliases.rs");
include!("numbering_data.rs");
include!("quotation_data.rs");

fn expand(expander: &LocaleExpander, mut id: LanguageIdentifier, minimize: bool) -> LanguageIdentifier {
    let language = id.language;
    let region = id.region;
    id.language = language_alias(language);
    id.region = region.map(region_alias);

    // The ICU minimizer looks up the uncanonicalized input. Its likely
    // subtag table includes the original CLDR keys and the cross product
    // of their aliases. A mixed pair absent from both uses the language
    // default. See ICU's LikelySubtagsBuilder.makeTable.
    if minimize && id.script.is_none() && !language.is_unknown() {
        if (language == id.language && region != id.region && has_language_alias(language))
            || (language != id.language && region == id.region && region.is_some_and(has_region_alias))
        {
            id.region = None;
        }
    }
    expander.maximize(&mut id);
    if minimize {
        if !language.is_unknown() {
            id.language = language;
        }
        id.region = region.or(id.region);
    }
    id
}

fn transform(mut id: LanguageIdentifier, minimize: bool) -> Option<LanguageIdentifier> {
    let expander = LocaleExpander::new_extended();
    if id.script == Some(script!("Zzzz")) {
        id.script = None;
    }
    if id.region == Some(region!("ZZ")) {
        id.region = None;
    }
    let expanded = expand(&expander, id, minimize);
    if expanded.script.is_none() || expanded.region.is_none() {
        return None;
    }
    if minimize {
        // Restart each comparison with the same language. An expansion
        // can retain "und" (for example, und-Cpmn-CY).
        for (script, region) in [(None, None), (None, expanded.region), (expanded.script, None)] {
            let mut trial = expanded.clone();
            trial.script = script;
            trial.region = region;
            if expand(&expander, trial.clone(), true) == expanded {
                return Some(trial);
            }
        }
    }
    Some(expanded)
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct Subtags {
    language: [u8; 9],
    script: [u8; 5],
    region: [u8; 4],
}

fn subtags(language: &[u8], script: &[u8], region: &[u8], minimize: bool) -> Option<Subtags> {
    let script = if script.is_empty() { None } else { Some(Script::try_from_utf8(script).ok()?) };
    let region = if region.is_empty() { None } else { Some(Region::try_from_utf8(region).ok()?) };
    let mut fields = Subtags::default();

    // ICU4X only represents two- and three-letter languages. Longer BCP 47
    // primary languages have no likely data. ICU still applies a region
    // alias on maximization of a fully specified language, script and region.
    let (script, region) = if language.len() > 3 {
        if minimize || language.len() > 8 || script? == script!("Zzzz") || region? == region!("ZZ") {
            return None;
        }
        fields.language[..language.len()].copy_from_slice(language);
        (script, region.map(region_alias))
    } else {
        let mut id = LanguageIdentifier::UNKNOWN;
        if !language.is_empty() {
            id.language = Language::try_from_utf8(language).ok()?;
        }
        id.script = script;
        id.region = region;
        let id = transform(id, minimize)?;
        let name = id.language.as_str();
        fields.language[..name.len()].copy_from_slice(name.as_bytes());
        (id.script, id.region)
    };
    if let Some(script) = script {
        let name = script.as_str();
        fields.script[..name.len()].copy_from_slice(name.as_bytes());
    }
    if let Some(region) = region {
        let name = region.as_str();
        fields.region[..name.len()].copy_from_slice(name.as_bytes());
    }
    Some(fields)
}

/// # Safety
/// Locale.cpp must pass non-null pointers to initialized NUL-terminated
/// fields, readable and unchanged for this call. The result must be aligned,
/// initialized, exclusively writable and disjoint from those strings.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn manganese_likely_subtags(
    language: *const c_char,
    script: *const c_char,
    region: *const c_char,
    minimize: bool,
    result: &mut Subtags,
) -> bool {
    // SAFETY: All three fields are borrowed directly from the live locale.
    let fields = unsafe {
        subtags(
            CStr::from_ptr(language).to_bytes(),
            CStr::from_ptr(script).to_bytes(),
            CStr::from_ptr(region).to_bytes(),
            minimize,
        )
    };
    let Some(fields) = fields else { return false };
    *result = fields;
    true
}

/// Returns the byte length of a static alias, or zero without writing a pointer.
/// # Safety
/// The key must be readable for two bytes and the nonempty value for
/// `length` bytes. Neither may change or overlap `result` during this call.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn manganese_keyword_alias(
    key: *const u8,
    value: *const u8,
    length: usize,
    result: &mut *const u8,
) -> usize {
    // SAFETY: The caller checked the two-byte key and holds its storage.
    let key = unsafe { std::slice::from_raw_parts(key, 2) };
    // SAFETY: The caller holds the lowercase type for the stated length.
    let value = unsafe { std::slice::from_raw_parts(value, length) };
    let namespace = if key[1].is_ascii_digit() { "t" } else { "u" };
    let Ok(index) = KEYWORD_ALIASES.binary_search_by(|&((extension, name, alias), _)| {
        (extension, name.as_bytes(), alias.as_bytes()).cmp(&(namespace, key, value))
    }) else {
        return 0;
    };
    let alias = KEYWORD_ALIASES[index].1.as_bytes();
    *result = alias.as_ptr();
    alias.len()
}

type AvailableLocale = extern "C" fn(*const c_char, usize) -> bool;

fn locale_resource<T>(
    language: &[u8],
    script: &[u8],
    region: &[u8],
    lookup: impl Fn(&str) -> Option<T>,
) -> Option<T> {
    let mut id = LanguageIdentifier::UNKNOWN;
    if !language.is_empty() {
        id.language = numbering_language(Language::try_from_utf8(language).ok()?);
    }
    if !region.is_empty() {
        id.region = Some(Region::try_from_utf8(region).ok()?);
    }
    if !script.is_empty() {
        let script = Script::try_from_utf8(script).ok()?;
        id.script = Some(script);
        if let Some(value) = lookup(&id.to_string()) {
            return Some(value);
        }
        // ICU tries language-region before language-script for an implied script.
        let mut implied = id.clone();
        implied.script = None;
        LocaleExpander::new_extended().maximize(&mut implied);
        if implied.script == id.script {
            id.script = None;
        } else {
            id.region = None;
        }
    } else if id.region.is_some() {
        if let Some(value) = lookup(&id.to_string()) {
            return Some(value);
        }
        let mut implied = id.clone();
        LocaleExpander::new_extended().maximize(&mut implied);
        if implied.script == Some(script!("Latn")) {
            // ICU 78's regional default-script table omits Latin entries.
            let mut base = LanguageIdentifier::UNKNOWN;
            base.language = id.language;
            LocaleExpander::new_extended().maximize(&mut base);
            if base.script != implied.script {
                id.region = None;
            }
        }
    }
    let fallback = LocaleFallbacker::new().for_config(Default::default());
    let mut iter = fallback.fallback_for(id.into());
    loop {
        if let Some(value) = lookup(&iter.get().to_string()) {
            return Some(value);
        }
        if iter.get().is_unknown() {
            return None;
        }
        iter.step();
    }
}

fn numbering_system(language: &[u8], script: &[u8], region: &[u8], keyword: &[u8], available: AvailableLocale) -> Option<&'static CStr> {
    // ICU 78 ignores a numbers keyword that cannot fit in ULOC_KEYWORDS_CAPACITY.
    let column = match keyword {
        b"" | b"default" => 0,
        b"native" => 1,
        b"traditio" => 2,
        b"finance" => 3,
        value if value.len() >= 96 => 0,
        name => return numbering_name(name),
    };
    locale_resource(language, script, region, |tag| {
        let row = numbering_preferences(tag)?;
        available(tag.as_ptr().cast(), tag.len()).then_some(row[column])
    })
}

/// Returns a static, NUL-terminated BCP 47 numbering system identifier.
/// # Safety
/// Inputs must be readable, unchanged NUL-terminated ASCII strings for
/// this call. The callback must read only the indicated bytes of its
/// borrowed tag and may neither retain it nor unwind.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn manganese_numbering_system(
    language: *const c_char,
    script: *const c_char,
    region: *const c_char,
    keyword: *const c_char,
    available: AvailableLocale,
) -> *const c_char {
    // SAFETY: The caller holds the locale and its lowercase keyword for this call.
    let result = unsafe {
        numbering_system(
            CStr::from_ptr(language).to_bytes(),
            CStr::from_ptr(script).to_bytes(),
            CStr::from_ptr(region).to_bytes(),
            CStr::from_ptr(keyword).to_bytes(),
            available,
        )
    };
    // Ladybird retries unknown systems with the root locale.
    result.unwrap_or(c"latn").as_ptr()
}

fn locale_bundle<T>(
    language: &[u8],
    script: &[u8],
    region: &[u8],
    has_variant: bool,
    lookup: impl Fn(&str) -> Option<T>,
    root_value: impl Fn() -> Option<T>,
) -> Option<T> {
    let (language, script, region): (&[u8], &[u8], &[u8]) = match (language, script) {
        (b"sh", b"" | b"Latn") => (b"sr", b"Latn", region),
        (b"ars", b"" | b"Arab") => (b"ar", b"", b"SA"),
        (b"tl", b"" | b"Latn") => (b"fil", script, region),
        _ => (language, script, region),
    };
    let root = (language == b"root" && matches!(script, b"" | b"Latn"))
        || (language.is_empty() && script.is_empty() && region.is_empty() && !has_variant);
    if root {
        return root_value();
    }
    locale_resource(language, script, region, |tag| {
        lookup(tag).or_else(|| {
            if quotation_parent_is_root(tag) { root_value() } else { None }
        })
    })
}

/// Returns four static UTF-16 quotation marks or null for an unavailable locale.
/// # Safety
/// The three inputs must be readable, unchanged NUL-terminated strings. The
/// callback only reads its borrowed tag during the call and must not unwind.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn manganese_quotation_marks(
    language: *const c_char,
    script: *const c_char,
    region: *const c_char,
    has_variant: bool,
    available: AvailableLocale,
) -> *const u16 {
    // SAFETY: These are the language bytes of the caller's live locale.
    let language = unsafe { CStr::from_ptr(language) }.to_bytes();
    // SAFETY: The script field belongs to the same live locale.
    let script = unsafe { CStr::from_ptr(script) }.to_bytes();
    // SAFETY: The region field belongs to the same live locale.
    let region = unsafe { CStr::from_ptr(region) }.to_bytes();
    let marks = locale_bundle(language, script, region, has_variant, |tag| {
        available(tag.as_ptr().cast(), tag.len()).then(|| quotation_marks(tag)).flatten()
    }, || quotation_marks("und"));
    marks.map_or(std::ptr::null(), |value| value.as_ptr())
}

/// Returns a static resource tag, or null to retry with the process default.
/// # Safety
/// The locale fields must be live, unchanged NUL-terminated strings. The
/// callback may only borrow the tag for this call. It must not unwind and
/// must return a static, NUL-terminated tag or null for a missing resource.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn manganese_display_locale(
    language: *const c_char,
    script: *const c_char,
    region: *const c_char,
    has_variant: bool,
    lookup: extern "C" fn(*const c_char, usize) -> *const c_char,
) -> *const c_char {
    // SAFETY: All three pointers belong to the caller's live locale.
    let (language, script, region) = unsafe {
        (CStr::from_ptr(language), CStr::from_ptr(script), CStr::from_ptr(region))
    };
    locale_bundle(language.to_bytes(), script.to_bytes(), region.to_bytes(), has_variant, |tag| {
        let name = lookup(tag.as_ptr().cast(), tag.len());
        (!name.is_null()).then_some(name)
    }, || Some(c"und".as_ptr())).unwrap_or(std::ptr::null())
}
