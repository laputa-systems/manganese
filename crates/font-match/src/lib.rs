//! Match faces from the frozen Hydrogen font inventory.
//!
//! ```
//! use font_match::{Slant, Style};
//!
//! let bold = Style::new(700, Slant::Upright).ok_or("invalid weight")?;
//! let face = font_match::match_family("sans-serif", bold).ok_or("unavailable family")?;
//! assert_eq!(face.postscript_name(), "NotoSans-Bold");
//! assert!(font_match::fallback_for_char('日', "ja").is_none());
//! # Ok::<(), &'static str>(())
//! ```

use rust_fontconfig::{FcPattern, UnicodeRange};
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Slant {
    Upright,
    Italic,
    Oblique,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Style {
    weight: u16,
    slant: Slant,
}

impl Style {
    pub const REGULAR: Self = Self { weight: 400, slant: Slant::Upright };

    /// Accepts CSS weights from 1 through 1000 at normal width.
    pub fn new(weight: u16, slant: Slant) -> Option<Self> {
        (1..=1000).contains(&weight).then_some(Self { weight, slant })
    }

    fn fontconfig_weight(self) -> u16 {
        const POINTS: [(u16, u16); 12] = [
            (100, 0), (200, 40), (300, 50), (350, 55), (380, 75), (400, 80),
            (500, 100), (600, 180), (700, 200), (800, 205), (900, 210), (1000, 215),
        ];
        let weight = self.weight.max(100);
        for &[left, right] in POINTS.array_windows() {
            if weight <= right.0 {
                let span = u32::from(right.0 - left.0);
                let offset = u32::from(weight - left.0) * u32::from(right.1 - left.1);
                return left.1 + (offset / span) as u16;
            }
        }
        215
    }

    fn fontconfig_slant(self) -> u16 {
        match self.slant {
            Slant::Upright => 0,
            Slant::Italic => 100,
            Slant::Oblique => 110,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FontFace {
    file_name: &'static str,
    face_index: u32,
    family: &'static str,
    postscript_name: &'static str,
    sha256: &'static str,
}

#[cfg(feature = "embedded-fonts")]
mod embedded {
    include!(concat!(env!("OUT_DIR"), "/embedded_fonts.rs"));
}

impl FontFace {
    /// File name under `fonts/noto/` in the frozen x86-64 Hydrogen archive.
    pub fn file_name(self) -> &'static str {
        self.file_name
    }

    /// Collection index to pass to the font reader.
    pub fn face_index(self) -> u32 {
        self.face_index
    }

    /// Primary family name recorded in the frozen configuration.
    pub fn family(self) -> &'static str {
        self.family
    }

    /// PostScript name of the selected face.
    pub fn postscript_name(self) -> &'static str {
        self.postscript_name
    }

    /// Lowercase SHA-256 of the immutable font bytes.
    pub fn sha256(self) -> &'static str {
        self.sha256
    }

    /// Returns the exact SFNT bytes from the frozen archive, linked into the binary.
    #[cfg(feature = "embedded-fonts")]
    pub fn bytes(self) -> &'static [u8] {
        embedded::font_bytes(self.file_name)
    }
}

struct Face {
    identity: FontFace,
    family_names: Vec<(&'static str, String)>,
    languages: Vec<&'static str>,
    coverage: FcPattern,
    slant: u16,
    weight: u16,
    generic: u16,
    order: u16,
    version: u32,
}

struct FamilyName {
    name: &'static str,
    strong: bool,
    index: u16,
}

struct Substitution {
    first: &'static str,
    generic: u16,
    languages: Vec<&'static str>,
    families: Vec<FamilyName>,
}

impl Substitution {
    fn from_fields(fields: [&'static str; 4]) -> Self {
        let [first, generic, languages, families] = fields;
        let families = list(families, '|').map(|item| {
            let [index, strong, name] = fields_at(item, ':');
            FamilyName { name, strong: strong == "1", index: decimal(index) }
        }).collect();
        Self {
            first,
            generic: decimal(generic),
            languages: list(languages, ',').collect(),
            families,
        }
    }

    fn family_distance(&self, face: &Face, strong: bool) -> u16 {
        self.families.iter()
            .find(|name| name.strong == strong && face.family_names.iter().any(|(_, key)| *key == name.name))
            .map_or(u16::MAX, |name| name.index)
    }
}

struct FrozenRegistry {
    faces: Vec<Face>,
    families: BTreeMap<&'static str, Substitution>,
    spaced_families: BTreeMap<&'static str, Substitution>,
    fallback: Substitution,
    emoji: Substitution,
    math: Substitution,
}

static REGISTRY: LazyLock<FrozenRegistry> = LazyLock::new(|| {
    let faces = include_str!("faces.tsv").lines().map(|line| {
        let [file_name, index, weight, slant, generic, order, version, postscript_name, names, langs, charset, sha256]
            = fields_at(line, '\t');
        let family_names: Vec<_> = names.split('|').map(|name| (name, family_key(name))).collect();
        let unicode_ranges = charset.split(',').map(|field| {
            let (start, end) = field.split_once('-').unwrap_or((field, field));
            UnicodeRange { start: hexadecimal(start), end: hexadecimal(end) }
        }).collect();
        Face {
            identity: FontFace {
                file_name, face_index: decimal(index), family: family_names[0].0, postscript_name, sha256,
            },
            family_names,
            languages: list(langs, ',').collect(),
            coverage: FcPattern { unicode_ranges, ..FcPattern::default() },
            slant: decimal(slant),
            weight: decimal(weight),
            generic: decimal(generic),
            order: decimal(order),
            version: decimal(version),
        }
    }).collect();
    let mut lines = include_str!("substitutions.tsv").lines();
    let [fallback, emoji, math] = std::array::from_fn(|_| {
        Substitution::from_fields(fields_at(lines.next().expect("frozen fallback pattern"), '\t'))
    });
    let read_substitution = |line: &'static str| {
        let (key, fields) = line.split_once('\t').expect("frozen family key");
        (key, Substitution::from_fields(fields_at(fields, '\t')))
    };
    let families = lines.by_ref().take_while(|line| !line.is_empty()).map(read_substitution).collect();
    let spaced_families = lines.map(read_substitution).collect();
    FrozenRegistry { faces, families, spaced_families, fallback, emoji, math }
});

fn fields_at<const N: usize>(row: &str, separator: char) -> [&str; N] {
    let mut fields = row.split(separator);
    let values = std::array::from_fn(|_| fields.next().expect("frozen font metadata column"));
    assert!(fields.next().is_none(), "extra frozen font metadata column");
    values
}

fn decimal<T: std::str::FromStr>(input: &str) -> T {
    input.parse().ok().expect("frozen decimal font metadata")
}

fn hexadecimal(input: &str) -> u32 {
    u32::from_str_radix(input, 16).expect("frozen hexadecimal font metadata")
}

fn list(value: &str, separator: char) -> impl Iterator<Item = &str> {
    value.split(separator).filter(|item| !item.is_empty())
}

fn family_key(value: &str) -> String {
    value.chars().filter(|&c| c != ' ').flat_map(char::to_lowercase).collect()
}

fn language_distance(requested: &str, available: &str) -> u16 {
    if requested.eq_ignore_ascii_case(available) {
        return 0;
    }
    let base = requested.split_once('-').map_or(requested, |(base, _)| base);
    let other_base = available.split_once('-').map_or(available, |(base, _)| base);
    if !base.eq_ignore_ascii_case("und") && base.eq_ignore_ascii_case(other_base) {
        1
    } else {
        2
    }
}

fn language_rank(face: &Face, requested: &[&str]) -> u16 {
    requested.iter().enumerate().map(|(index, lang)| {
        let best = face.languages.iter().map(|available| language_distance(lang, available)).min().unwrap_or(2);
        1000 * best + 100 * index as u16
    }).min().unwrap_or(0)
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
struct Rank {
    strong_family: u16,
    generic: bool,
    language: u16,
    weak_family: u16,
    slant: u16,
    weight: u16,
    order: u16,
    version: Reverse<u32>,
}

fn ranks<'a>(query: &Substitution, langs: &[&str], style: Style,
    faces: &'a [Face]) -> Vec<(Rank, &'a Face)> {
    let slant = style.fontconfig_slant();
    let weight = style.fontconfig_weight();
    faces.iter().map(|face| {
        (Rank {
            strong_family: query.family_distance(face, true),
            generic: query.generic != 0 && query.generic != face.generic,
            language: language_rank(face, langs),
            weak_family: query.family_distance(face, false),
            slant: slant.abs_diff(face.slant),
            weight: weight.abs_diff(face.weight),
            order: face.order,
            version: Reverse(face.version),
        }, face)
    }).collect()
}

fn settle_languages(ranked: &mut [(Rank, &Face)], languages: &[&str]) {
    ranked.sort_by_key(|(rank, _)| *rank);
    let mut pending = languages.to_vec();
    for (rank, face) in ranked {
        let matched = pending.iter().position(|lang| {
            face.languages.iter().any(|available| language_distance(lang, available) < 2)
        });
        if let Some(index) = matched {
            pending.remove(index);
        } else {
            rank.language = 10000;
        }
    }
}

/// Returns the frozen archive's font inventory in Fontconfig scan order.
pub fn faces() -> impl ExactSizeIterator<Item = FontFace> + Clone {
    REGISTRY.faces.iter().map(|face| face.identity)
}

/// Resolves one Linux system family at normal width. An unavailable family returns
/// `None` so the caller can try the next family in its CSS list.
pub fn match_family(family: &str, style: Style) -> Option<FontFace> {
    if family.len() > 2048 || family.contains('\0') {
        return None;
    }
    let registry = &*REGISTRY;
    let key = family.to_lowercase();
    let query = registry.families.get(key.as_str())
        .or_else(|| registry.spaced_families.get(family_key(family).as_str()))?;
    let first = if query.first == "=" { family } else { query.first };
    let fallback_allowed = family.is_empty()
        || ["sans", "serif", "monospace"].iter().any(|name| family.eq_ignore_ascii_case(name));
    let acceptable = |face: &Face| {
        fallback_allowed || face.family_names.iter().any(|(name, _)| {
            name.eq_ignore_ascii_case(first) || name.eq_ignore_ascii_case(family)
        })
    };
    let mut ranked = ranks(query, &query.languages, style, &registry.faces);
    let (_, direct) = ranked.iter().min_by_key(|(rank, _)| *rank)?;
    if acceptable(direct) {
        return Some(direct.identity);
    }
    settle_languages(&mut ranked, &query.languages);
    let (_, sorted) = ranked.into_iter().min_by_key(|(rank, _)| *rank)?;
    acceptable(sorted).then_some(sorted.identity)
}

/// Resolves Chromium's Linux single-character fallback. Pass the Blink language
/// tag, or an empty string to omit language preference. Missing coverage returns `None`.
pub fn fallback_for_char(character: char, locale: &str) -> Option<FontFace> {
    let registry = &*REGISTRY;
    let (query, languages) = match locale.to_ascii_lowercase().as_str() {
        "" => (&registry.fallback, Vec::new()),
        "und-zsye" => (&registry.emoji, registry.emoji.languages.clone()),
        "und-zmth" => (&registry.math, registry.math.languages.clone()),
        "en" | "und" => (&registry.fallback, vec![locale]),
        _ => (&registry.fallback, vec![locale, "en"]),
    };
    let mut ranked = ranks(query, &languages, Style::REGULAR, &registry.faces);
    settle_languages(&mut ranked, &languages);
    ranked.into_iter()
        .filter(|(_, face)| face.coverage.contains_char(character))
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, face)| face.identity)
}
