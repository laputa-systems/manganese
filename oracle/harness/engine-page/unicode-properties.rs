use icu_casemap::{CaseMapper, ClosureSink};
use icu_collections::codepointinvlist::CodePointInversionListBuilder;
use icu_properties::{CodePointMapData, CodePointSetData};
use icu_properties::props::{
    CaseSensitive, DefaultIgnorableCodePoint, Emoji, EmojiModifierBase, EmojiPresentation,
    ExtendedPictographic, GeneralCategory, GraphemeExtend, IdContinue, IdStart,
    RegionalIndicator, Script, VariationSelector, WhiteSpace,
};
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

// Selectors are private to CharacterTypes.cpp, not ICU UProperty values.
// SAFETY: This uniquely named symbol is paired with the C++ declaration.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn manganese_unicode_binary_property(code_point: u32, property: u8) -> bool {
    match property {
        0 => CodePointSetData::new::<IdStart>().contains32(code_point),
        1 => CodePointSetData::new::<IdContinue>().contains32(code_point),
        2 => CodePointSetData::new::<Emoji>().contains32(code_point),
        3 => CodePointSetData::new::<EmojiPresentation>().contains32(code_point),
        4 => CodePointSetData::new::<EmojiModifierBase>().contains32(code_point),
        5 => CodePointSetData::new::<ExtendedPictographic>().contains32(code_point),
        6 => CodePointSetData::new::<RegionalIndicator>().contains32(code_point),
        7 => CodePointSetData::new::<VariationSelector>().contains32(code_point),
        8 => CodePointSetData::new::<DefaultIgnorableCodePoint>().contains32(code_point),
        9 => CodePointSetData::new::<WhiteSpace>().contains32(code_point),
        10 => CodePointSetData::new::<GraphemeExtend>().contains32(code_point),
        11 => CodePointSetData::new::<CaseSensitive>().contains32(code_point),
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
