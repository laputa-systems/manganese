use icu_casemap::{CaseMapper, ClosureSink};
use icu_collections::codepointinvlist::CodePointInversionListBuilder;
use icu_properties::{CodePointMapData, CodePointSetData};
use icu_properties::props::{CaseSensitive, GeneralCategory, Script};
use icu_properties::script::ScriptWithExtensions;
use std::ffi::c_void;

// ICU4C's simple default fold leaves surrogates and out-of-range values unchanged.
// SAFETY: This uniquely named symbol is paired with the C++ declaration.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn manganese_unicode_simple_fold(code_point: u32) -> u32 {
    char::from_u32(code_point)
        .map(|ch| CaseMapper::new().simple_fold(ch) as u32)
        .unwrap_or(code_point)
}

// ICU4X's GeneralCategory discriminants match ICU4C UCharCategory. get32
// retains surrogate categories and returns Unassigned for out-of-range values.
// SAFETY: This uniquely named symbol is paired with the C++ declaration.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn manganese_unicode_general_category(code_point: u32) -> u8 {
    CodePointMapData::<GeneralCategory>::new().get32(code_point) as u8
}

// ICU4X's Script values use ICU4C UScriptCode numbers. The caller checks
// the code point bound separately because ICU4C reports an error there.
// SAFETY: This uniquely named symbol is paired with the C++ declaration.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn manganese_unicode_script(code_point: u32) -> u32 {
    u32::from(ScriptWithExtensions::new().get_script_val32(code_point).to_icu4c_value())
}

// ICU4C treats an out-of-range code point as Unknown for Script_Extensions,
// unlike its error-returning Script lookup. Do not truncate invalid script IDs.
// SAFETY: This uniquely named symbol is paired with the C++ declaration.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn manganese_unicode_has_script(code_point: u32, script: u32) -> bool {
    if code_point > 0x10ffff {
        return script == u32::from(Script::Unknown.to_icu4c_value());
    }
    let Ok(script) = u16::try_from(script) else { return false };
    ScriptWithExtensions::new().has_script32(code_point, Script::from_icu4c_value(script))
}

// CharacterTypes and the regex engine use the UProperty IDs from the same
// Unicode export as the names. Sequence-only emoji properties have no scalars.
// SAFETY: This uniquely named symbol is paired with the C++ declaration.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn manganese_unicode_binary_property(code_point: u32, property: u32) -> bool {
    use icu_properties::{props, EmojiSetData};
    if code_point > 0x10ffff {
        // UChar32 is signed. ICU treats out-of-range inputs as normalization
        // inert and segment starters, and negative inputs as changed by casing.
        return match property {
            37..=41 => true,
            51..=53 | 55 => (code_point as i32) < 0,
            _ => false,
        };
    }
    match property {
        0 => CodePointSetData::new::<props::Alphabetic>().contains32(code_point),
        1 => CodePointSetData::new::<props::AsciiHexDigit>().contains32(code_point),
        2 => CodePointSetData::new::<props::BidiControl>().contains32(code_point),
        3 => CodePointSetData::new::<props::BidiMirrored>().contains32(code_point),
        4 => CodePointSetData::new::<props::Dash>().contains32(code_point),
        5 => CodePointSetData::new::<props::DefaultIgnorableCodePoint>().contains32(code_point),
        6 => CodePointSetData::new::<props::Deprecated>().contains32(code_point),
        7 => CodePointSetData::new::<props::Diacritic>().contains32(code_point),
        8 => CodePointSetData::new::<props::Extender>().contains32(code_point),
        9 => CodePointSetData::new::<props::FullCompositionExclusion>().contains32(code_point),
        10 => CodePointSetData::new::<props::GraphemeBase>().contains32(code_point),
        11 => CodePointSetData::new::<props::GraphemeExtend>().contains32(code_point),
        12 => CodePointSetData::new::<props::GraphemeLink>().contains32(code_point),
        13 => CodePointSetData::new::<props::HexDigit>().contains32(code_point),
        14 => CodePointSetData::new::<props::Hyphen>().contains32(code_point),
        15 => CodePointSetData::new::<props::IdContinue>().contains32(code_point),
        16 => CodePointSetData::new::<props::IdStart>().contains32(code_point),
        17 => CodePointSetData::new::<props::Ideographic>().contains32(code_point),
        18 => CodePointSetData::new::<props::IdsBinaryOperator>().contains32(code_point),
        19 => CodePointSetData::new::<props::IdsTrinaryOperator>().contains32(code_point),
        20 => CodePointSetData::new::<props::JoinControl>().contains32(code_point),
        21 => CodePointSetData::new::<props::LogicalOrderException>().contains32(code_point),
        22 => CodePointSetData::new::<props::Lowercase>().contains32(code_point),
        23 => CodePointSetData::new::<props::Math>().contains32(code_point),
        24 => CodePointSetData::new::<props::NoncharacterCodePoint>().contains32(code_point),
        25 => CodePointSetData::new::<props::QuotationMark>().contains32(code_point),
        26 => CodePointSetData::new::<props::Radical>().contains32(code_point),
        27 => CodePointSetData::new::<props::SoftDotted>().contains32(code_point),
        28 => CodePointSetData::new::<props::TerminalPunctuation>().contains32(code_point),
        29 => CodePointSetData::new::<props::UnifiedIdeograph>().contains32(code_point),
        30 => CodePointSetData::new::<props::Uppercase>().contains32(code_point),
        31 => CodePointSetData::new::<props::WhiteSpace>().contains32(code_point),
        32 => CodePointSetData::new::<props::XidContinue>().contains32(code_point),
        33 => CodePointSetData::new::<props::XidStart>().contains32(code_point),
        34 => CodePointSetData::new::<props::CaseSensitive>().contains32(code_point),
        35 => CodePointSetData::new::<props::SentenceTerminal>().contains32(code_point),
        36 => CodePointSetData::new::<props::VariationSelector>().contains32(code_point),
        37 => CodePointSetData::new::<props::NfdInert>().contains32(code_point),
        38 => CodePointSetData::new::<props::NfkdInert>().contains32(code_point),
        39 => CodePointSetData::new::<props::NfcInert>().contains32(code_point),
        40 => CodePointSetData::new::<props::NfkcInert>().contains32(code_point),
        41 => CodePointSetData::new::<props::SegmentStarter>().contains32(code_point),
        42 => CodePointSetData::new::<props::PatternSyntax>().contains32(code_point),
        43 => CodePointSetData::new::<props::PatternWhiteSpace>().contains32(code_point),
        44 => CodePointSetData::new::<props::Alnum>().contains32(code_point),
        45 => CodePointSetData::new::<props::Blank>().contains32(code_point),
        46 => CodePointSetData::new::<props::Graph>().contains32(code_point),
        47 => CodePointSetData::new::<props::Print>().contains32(code_point),
        48 => CodePointSetData::new::<props::Xdigit>().contains32(code_point),
        49 => CodePointSetData::new::<props::Cased>().contains32(code_point),
        50 => CodePointSetData::new::<props::CaseIgnorable>().contains32(code_point),
        51 => CodePointSetData::new::<props::ChangesWhenLowercased>().contains32(code_point),
        52 => CodePointSetData::new::<props::ChangesWhenUppercased>().contains32(code_point),
        53 => CodePointSetData::new::<props::ChangesWhenTitlecased>().contains32(code_point),
        54 => CodePointSetData::new::<props::ChangesWhenCasefolded>().contains32(code_point),
        55 => CodePointSetData::new::<props::ChangesWhenCasemapped>().contains32(code_point),
        56 => CodePointSetData::new::<props::ChangesWhenNfkcCasefolded>().contains32(code_point),
        57 => CodePointSetData::new::<props::Emoji>().contains32(code_point),
        58 => CodePointSetData::new::<props::EmojiPresentation>().contains32(code_point),
        59 => CodePointSetData::new::<props::EmojiModifier>().contains32(code_point),
        60 => CodePointSetData::new::<props::EmojiModifierBase>().contains32(code_point),
        61 => CodePointSetData::new::<props::EmojiComponent>().contains32(code_point),
        62 => CodePointSetData::new::<props::RegionalIndicator>().contains32(code_point),
        63 => CodePointSetData::new::<props::PrependedConcatenationMark>().contains32(code_point),
        64 => CodePointSetData::new::<props::ExtendedPictographic>().contains32(code_point),
        65 | 71 => EmojiSetData::new::<props::BasicEmoji>().contains32(code_point),
        72 => CodePointSetData::new::<props::IdsUnaryOperator>().contains32(code_point),
        73 => CodePointSetData::new::<props::IdCompatMathStart>().contains32(code_point),
        74 => CodePointSetData::new::<props::IdCompatMathContinue>().contains32(code_point),
        75 => CodePointSetData::new::<props::ModifierCombiningMark>().contains32(code_point),
        _ => false,
    }
}

enum LayoutProperty {
    BidiClass,
    LineBreak,
    GraphemeClusterBreak,
    VerticalOrientation,
    JoiningType,
    EastAsianWidth,
}

// CharacterTypes.cpp passes the index into this table. ICU4C returns zero
// for out-of-range code points in integer-property queries.
// SAFETY: This uniquely named symbol is paired with the C++ declaration.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn manganese_unicode_layout_property(code_point: u32, selector: u8) -> u8 {
    use icu_properties::props::{
        BidiClass, EastAsianWidth, GraphemeClusterBreak, JoiningType, LineBreak, VerticalOrientation,
    };
    const PROPERTIES: [LayoutProperty; 6] = [
        LayoutProperty::BidiClass,
        LayoutProperty::LineBreak,
        LayoutProperty::GraphemeClusterBreak,
        LayoutProperty::VerticalOrientation,
        LayoutProperty::JoiningType,
        LayoutProperty::EastAsianWidth,
    ];
    if code_point > 0x10ffff {
        return 0;
    }
    let Some(property) = PROPERTIES.get(usize::from(selector)) else {
        return 0;
    };
    match property {
        LayoutProperty::BidiClass => CodePointMapData::<BidiClass>::new().get32(code_point).to_icu4c_value(),
        LayoutProperty::LineBreak => CodePointMapData::<LineBreak>::new().get32(code_point).to_icu4c_value(),
        LayoutProperty::GraphemeClusterBreak => CodePointMapData::<GraphemeClusterBreak>::new().get32(code_point).to_icu4c_value(),
        LayoutProperty::VerticalOrientation => CodePointMapData::<VerticalOrientation>::new().get32(code_point).to_icu4c_value(),
        LayoutProperty::JoiningType => CodePointMapData::<JoiningType>::new().get32(code_point).to_icu4c_value(),
        LayoutProperty::EastAsianWidth => CodePointMapData::<EastAsianWidth>::new().get32(code_point).to_icu4c_value(),
    }
}

// ICU's paired bracket for a closing bracket is its mirroring glyph. The
// comparison checks this relation for every code point, including non-scalars.
// SAFETY: This uniquely named symbol is paired with the C++ declaration.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn manganese_unicode_paired_bracket_key(code_point: u32) -> i32 {
    use icu_properties::props::{BidiMirroringGlyph, BidiPairedBracketType};
    let glyph = CodePointMapData::<BidiMirroringGlyph>::new().get32(code_point);
    match glyph.paired_bracket_type {
        BidiPairedBracketType::Open => code_point as i32,
        BidiPairedBracketType::Close => -(glyph.mirroring_glyph.map(u32::from).unwrap_or(code_point) as i32),
        BidiPairedBracketType::None => 0,
        _ => 0,
    }
}

struct CasePredicate {
    context: *mut c_void,
    matches: extern "C" fn(*mut c_void, u32) -> bool,
    found: bool,
}

impl ClosureSink for CasePredicate {
    fn add_char(&mut self, candidate: char) {
        self.found = self.found || (self.matches)(self.context, candidate as u32);
    }

    // CharacterTypes asks only about scalar membership. Its ranges exclude strings too.
    fn add_string(&mut self, _: &str) {}
}

// SAFETY: This symbol is paired with the private declaration in CharacterTypes.cpp.
// The predicate is called synchronously on additional code points only.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn manganese_unicode_has_case_variant(
    code_point: u32,
    context: *mut c_void,
    matches: extern "C" fn(*mut c_void, u32) -> bool,
) -> bool {
    let Some(ch) = char::from_u32(code_point) else { return false };
    let mut predicate = CasePredicate { context, matches, found: false };
    CaseMapper::new().add_case_closure_to(ch, &mut predicate);
    predicate.found
}

// SAFETY: This symbol is paired with the private declaration in CharacterTypes.cpp.
// The callback consumes inclusive ranges synchronously without retaining the context.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn manganese_unicode_case_ranges(
    from: u32,
    to: u32,
    context: *mut c_void,
    append: extern "C" fn(*mut c_void, u32, u32),
) {
    // UnicodeSet receives signed UChar32 endpoints and pins them to the code point range.
    let pin = |cp: u32| (cp as i32).clamp(0, char::MAX as i32) as u32;
    let (from, to) = (pin(from), pin(to));
    if from > to {
        return;
    }
    let mapper = CaseMapper::new();
    let sensitive = CodePointSetData::new::<CaseSensitive>();
    let mut set = CodePointInversionListBuilder::new();
    set.add_range32(from..=to);
    if from == to {
        if let Some(ch) = char::from_u32(from) {
            mapper.add_case_closure_to(ch, &mut set);
        }
    } else {
        for span in sensitive.iter_ranges() {
            let start = from.max(*span.start());
            let end = to.min(*span.end());
            for ch in (start..=end).filter_map(char::from_u32) {
                mapper.add_case_closure_to(ch, &mut set);
            }
        }
    }
    for span in set.build().iter_ranges() {
        append(context, *span.start(), *span.end());
    }
}
