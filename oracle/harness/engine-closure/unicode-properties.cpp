#include <AK/StringUtils.h>
#include <LibUnicode/CharacterTypes.h>
#include <unicode/uchar.h>
#include <unicode/uniset.h>
#include <unicode/uset.h>

#include <array>
#include <cstdio>
#include <cstring>

extern "C" u8 unicode_layout_general_category(u32);
extern "C" u8 unicode_layout_line_break_class(u32);
extern "C" u8 unicode_layout_autospace_class(u32);

static constexpr std::array<uint32_t, 8> groups {
    U_GC_LC_MASK, U_GC_L_MASK, U_GC_M_MASK, U_GC_N_MASK,
    U_GC_P_MASK, U_GC_S_MASK, U_GC_Z_MASK, U_GC_C_MASK
};
static constexpr std::array<UProperty, 11> properties {
    UCHAR_ID_START, UCHAR_ID_CONTINUE, UCHAR_EMOJI, UCHAR_EMOJI_PRESENTATION,
    UCHAR_EMOJI_MODIFIER_BASE, UCHAR_EXTENDED_PICTOGRAPHIC, UCHAR_REGIONAL_INDICATOR,
    UCHAR_VARIATION_SELECTOR, UCHAR_DEFAULT_IGNORABLE_CODE_POINT, UCHAR_WHITE_SPACE,
    UCHAR_GRAPHEME_EXTEND
};
static size_t checks = 0, failures = 0;
static bool negative = false;

static void check(u32 cp, char const* kind, unsigned id, unsigned actual, unsigned expected)
{
    if (negative && checks == 0)
        expected ^= 1;
    ++checks;
    if (actual != expected) {
        ++failures;
        if (failures <= 20)
            std::fprintf(stderr, "%s cp=%08x id=%u actual=%u expected=%u\n", kind, cp, id, actual, expected);
    }
}

int main(int argc, char** argv)
{
    if (argc != 2 && argc != 3)
        return 2;
    UVersionInfo version {};
    u_getVersion(version);
    if (version[0] != 78 || version[1] != 3) return 2;
    std::printf("ICU=%u.%u\n", version[0], version[1]);
    negative = argc == 3 && std::strcmp(argv[2], "--negative") == 0;
    if (argc == 3 && !negative)
        return 2;
    FILE* out = std::fopen(argv[1], "wbx");
    if (!out)
        return 2;
    std::array<icu::UnicodeSet, U_CHAR_CATEGORY_COUNT + 8> categories;
    std::array<icu::UnicodeSet, properties.size()> binary;
    for (size_t i = 0; i < categories.size(); ++i) {
        uint32_t mask = i < U_CHAR_CATEGORY_COUNT ? U_MASK(i) : groups[i - U_CHAR_CATEGORY_COUNT];
        UErrorCode status = U_ZERO_ERROR;
        categories[i].applyIntPropertyValue(UCHAR_GENERAL_CATEGORY_MASK, static_cast<int32_t>(mask), status).closeOver(USET_CASE_INSENSITIVE).freeze();
        if (U_FAILURE(status)) return 2;
    }
    for (size_t i = 0; i < properties.size(); ++i) {
        UErrorCode status = U_ZERO_ERROR;
        binary[i].applyIntPropertyValue(properties[i], 1, status).closeOver(USET_CASE_INSENSITIVE).freeze();
        if (U_FAILURE(status)) return 2;
    }
    auto assigned = Unicode::property_from_string("Assigned"sv);
    if (!assigned.has_value()) return 2;
    auto run = [&](u32 cp) {
        auto icp = static_cast<UChar32>(cp);
        auto category = static_cast<u8>(u_charType(icp));
        std::array<unsigned char, 16> record {};
        auto put = [&](size_t bit, bool value) { if (value) record[bit / 8] |= 1u << (bit % 8); };
        check(cp, "category", 0, unicode_layout_general_category(cp), category);
        for (size_t i = 0; i < categories.size(); ++i) {
            uint32_t mask = i < U_CHAR_CATEGORY_COUNT ? U_MASK(i) : groups[i - U_CHAR_CATEGORY_COUNT];
            auto id = i < U_CHAR_CATEGORY_COUNT ? i : i + 1;
            bool base = (U_MASK(category) & mask) != 0;
            bool sensitive = Unicode::code_point_has_general_category(cp, Unicode::GeneralCategory { static_cast<u32>(id) }, CaseSensitivity::CaseSensitive);
            bool insensitive = Unicode::code_point_has_general_category(cp, Unicode::GeneralCategory { static_cast<u32>(id) }, CaseSensitivity::CaseInsensitive);
            check(cp, "category-sensitive", id, sensitive, base);
            check(cp, "category-insensitive", id, insensitive, base || categories[i].contains(icp));
            put(i * 2, sensitive);
            put(i * 2 + 1, insensitive);
        }
        for (size_t i = 0; i < properties.size(); ++i) {
            bool base = u_hasBinaryProperty(icp, properties[i]);
            bool sensitive = Unicode::code_point_has_property(cp, Unicode::Property { static_cast<u32>(properties[i]) }, CaseSensitivity::CaseSensitive);
            bool insensitive = Unicode::code_point_has_property(cp, Unicode::Property { static_cast<u32>(properties[i]) }, CaseSensitivity::CaseInsensitive);
            check(cp, "binary-sensitive", properties[i], sensitive, base);
            check(cp, "binary-insensitive", properties[i], insensitive, base || binary[i].contains(icp));
            put(76 + i * 2, sensitive);
            put(77 + i * 2, insensitive);
        }
        bool start = Unicode::code_point_has_identifier_start_property(cp);
        bool part = Unicode::code_point_has_identifier_continue_property(cp);
        check(cp, "id-start", 0, start, u_isIDStart(icp));
        check(cp, "id-part", 0, part, u_isIDPart(icp));
        put(98, start); put(99, part);
        bool is_assigned = Unicode::code_point_has_property(cp, *assigned);
        check(cp, "assigned", 0, is_assigned, u_isdefined(icp));
        check(cp, "assigned-insensitive", 0, Unicode::code_point_has_property(cp, *assigned, CaseSensitivity::CaseInsensitive), u_isdefined(icp));
        put(100, is_assigned);
        check(cp, "emoji-helper", 0, Unicode::code_point_has_emoji_property(cp), u_hasBinaryProperty(icp, UCHAR_EMOJI));
        check(cp, "emoji-presentation-helper", 0, Unicode::code_point_has_emoji_presentation_property(cp), u_hasBinaryProperty(icp, UCHAR_EMOJI_PRESENTATION));
        check(cp, "emoji-base-helper", 0, Unicode::code_point_has_emoji_modifier_base_property(cp), u_hasBinaryProperty(icp, UCHAR_EMOJI_MODIFIER_BASE));
        check(cp, "pictographic-helper", 0, Unicode::code_point_has_extended_pictographic_property(cp), u_hasBinaryProperty(icp, UCHAR_EXTENDED_PICTOGRAPHIC));
        check(cp, "regional-helper", 0, Unicode::code_point_has_regional_indicator_property(cp), u_hasBinaryProperty(icp, UCHAR_REGIONAL_INDICATOR));
        check(cp, "variation-helper", 0, Unicode::code_point_has_variation_selector_property(cp), u_hasBinaryProperty(icp, UCHAR_VARIATION_SELECTOR));
        check(cp, "ignorable-helper", 0, Unicode::code_point_has_default_ignorable_code_point_property(cp), u_hasBinaryProperty(icp, UCHAR_DEFAULT_IGNORABLE_CODE_POINT));
        check(cp, "whitespace-helper", 0, Unicode::code_point_has_white_space_property(cp), u_hasBinaryProperty(icp, UCHAR_WHITE_SPACE));
        check(cp, "mark-helper", 0, Unicode::code_point_has_mark_general_category(cp), (U_MASK(category) & U_GC_M_MASK) != 0);
        check(cp, "punctuation-helper", 0, Unicode::code_point_has_punctuation_general_category(cp), (U_MASK(category) & U_GC_P_MASK) != 0);
        check(cp, "separator-helper", 0, Unicode::code_point_has_separator_general_category(cp), (U_MASK(category) & U_GC_Z_MASK) != 0);
        check(cp, "space-helper", 0, Unicode::code_point_has_space_separator_general_category(cp), category == U_SPACE_SEPARATOR);
        check(cp, "symbol-helper", 0, Unicode::code_point_has_symbol_general_category(cp), (U_MASK(category) & U_GC_S_MASK) != 0);
        record[13] = unicode_layout_general_category(cp);
        record[14] = unicode_layout_line_break_class(cp);
        record[15] = unicode_layout_autospace_class(cp);
        if (std::fwrite(record.data(), 1, record.size(), out) != record.size()) ++failures;
    };
    for (u32 cp = 0; cp <= 0x10ffff; ++cp) run(cp);
    for (u32 cp : { 0x110000u, 0x1fffffu, 0x7fffffffu, 0x80000000u, 0xffffffffu }) run(cp);
    if (std::fclose(out)) return 2;
    std::printf("checks=%zu failures=%zu negative=%d\n", checks, failures, negative);
    return failures ? 1 : 0;
}
