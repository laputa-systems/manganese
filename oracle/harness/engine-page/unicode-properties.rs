use icu_properties::{CodePointMapData, CodePointSetData};
use icu_properties::props::{
    DefaultIgnorableCodePoint, Emoji, EmojiModifierBase, EmojiPresentation,
    ExtendedPictographic, GeneralCategory, GraphemeExtend, IdContinue, IdStart,
    RegionalIndicator, VariationSelector, WhiteSpace,
};

// ICU4X's GeneralCategory discriminants match ICU4C UCharCategory. get32
// retains surrogate categories and returns Unassigned for out-of-range values.
// SAFETY: This uniquely named symbol is paired with the C++ declaration.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn manganese_unicode_general_category(code_point: u32) -> u8 {
    CodePointMapData::<GeneralCategory>::new().get32(code_point) as u8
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
