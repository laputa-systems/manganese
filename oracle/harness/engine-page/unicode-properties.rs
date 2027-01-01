use icu_properties::{CodePointMapData, CodePointSetData};
use icu_properties::props::{
    DefaultIgnorableCodePoint, Emoji, EmojiModifierBase, EmojiPresentation,
    ExtendedPictographic, GeneralCategory, GraphemeExtend, IdContinue, IdStart,
    RegionalIndicator, Script, VariationSelector, WhiteSpace,
};
use icu_properties::script::ScriptWithExtensions;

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
        _ => false,
    }
}
