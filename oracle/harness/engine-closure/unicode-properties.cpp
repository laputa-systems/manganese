#include <AK/StringUtils.h>
#include <AK/Utf16View.h>
#include <LibUnicode/CharacterTypes.h>
#include <unicode/uchar.h>
#include <unicode/uniset.h>
#include <unicode/uscript.h>
#include <unicode/uset.h>

#include <array>
#include <cstdio>
#include <cstring>
#include <filesystem>

extern "C" u8 unicode_layout_general_category(u32);
extern "C" u8 unicode_layout_line_break_class(u32);
extern "C" u8 unicode_layout_autospace_class(u32);
extern "C" u8 unicode_layout_cjk_script_class(u32);
extern "C" u8 unicode_layout_joining_type(u32);
extern "C" u8 unicode_layout_vertical_orientation(u32);
extern "C" i32 unicode_layout_paired_bracket_key(u32);
extern "C" size_t unicode_layout_find_forced_line_break(u16 const*, size_t, bool);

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
static size_t script_yes = 0, script_no = 0, extension_yes = 0, extension_no = 0;
static std::array<size_t, 3> cjk_counts {};
static bool negative = false;

static void check(u32 cp, char const* kind, unsigned id, unsigned actual, unsigned expected)
{
    if (negative && cp == 0 && std::strcmp(kind, "grapheme") == 0)
        actual ^= 1;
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
    std::filesystem::path layout_path(argv[1]);
    layout_path += ".layout";
    FILE* layout = std::fopen(layout_path.c_str(), "wbx");
    if (!layout) {
        std::fclose(out);
        return 2;
    }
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
    // Compare every name the donor exposes, including additional aliases. If
    // names overlap, the parser chooses the first matching script ID.
    constexpr auto additional_name = static_cast<UPropertyNameChoice>(U_LONG_PROPERTY_NAME + 1);
    auto name_at = [&](int id, int which) -> char const* {
        auto script = static_cast<UScriptCode>(id);
        if (which == 0) return uscript_getName(script);
        if (which == 1) return uscript_getShortName(script);
        return u_getPropertyValueName(UCHAR_SCRIPT, id, additional_name);
    };
    for (int id = 0; id < USCRIPT_CODE_LIMIT; ++id) {
        for (int which = 0; which < 3; ++which) {
            auto* name = name_at(id, which);
            if (!name) continue;
            int first = id;
            for (int candidate = 0; candidate < id; ++candidate) {
                for (int choice = 0; choice < 3; ++choice) {
                    auto* other = name_at(candidate, choice);
                    if (other && std::strcmp(name, other) == 0 && candidate < first)
                        first = candidate;
                }
            }
            auto parsed = Unicode::script_from_string(StringView { name, std::strlen(name) });
            check(0, "script-alias", id, parsed.has_value() ? parsed->value() : 0xffffffffu, first);
        }
    }
    check(0, "script-invalid-name", 0, Unicode::script_from_string("not_a_script"sv).has_value(), false);
    for (auto const& example : { std::pair { "Latn"sv, USCRIPT_LATIN }, std::pair { "Qaai"sv, USCRIPT_INHERITED } }) {
        auto parsed = Unicode::script_from_string(example.first);
        check(0, "script-known-alias", example.second, parsed.has_value() ? parsed->value() : 0xffffffffu, example.second);
    }
    auto extension_example = [&](u32 cp, UScriptCode script, bool expected) {
        check(cp, "extension-example", script, Unicode::code_point_has_script_extension(cp, Unicode::Script { static_cast<u32>(script) }), expected);
    };
    extension_example(0x30fc, USCRIPT_HIRAGANA, true);
    extension_example(0x30fc, USCRIPT_KATAKANA, true);
    extension_example(0x30fc, USCRIPT_LATIN, false);
    extension_example(0x41, USCRIPT_LATIN, true);
    extension_example(0x41, USCRIPT_HAN, false);
    for (auto const& example : { std::pair { 0x4e00u, Unicode::CJKScriptClass::CJK },
             std::pair { 0x30fcu, Unicode::CJKScriptClass::CJK },
             std::pair { 0x20u, Unicode::CJKScriptClass::Neutral },
             std::pair { 0x41u, Unicode::CJKScriptClass::Other },
             std::pair { 0x110000u, Unicode::CJKScriptClass::Other } }) {
        check(example.first, "cjk-example", 0, static_cast<u8>(Unicode::cjk_script_class(example.first)), static_cast<u8>(example.second));
    }
    auto run = [&](u32 cp) {
        auto icp = static_cast<UChar32>(cp);
        check(cp, "canonicalize-unicode", 0, Unicode::canonicalize(cp, true), static_cast<u32>(u_foldCase(icp, U_FOLD_CASE_DEFAULT)));
        UErrorCode script_status = U_ZERO_ERROR;
        auto script = uscript_getScript(icp, &script_status);
        auto test_script = [&](u32 id) {
            auto script_id = static_cast<UScriptCode>(id);
            bool expected_script = U_SUCCESS(script_status) && script == script_id;
            bool expected_extension = uscript_hasScript(icp, script_id);
            bool actual_script = Unicode::code_point_has_script(cp, Unicode::Script { id });
            bool actual_extension = Unicode::code_point_has_script_extension(cp, Unicode::Script { id });
            check(cp, "script", id, actual_script, expected_script);
            check(cp, "script-extension", id, actual_extension, expected_extension);
            actual_script ? ++script_yes : ++script_no;
            actual_extension ? ++extension_yes : ++extension_no;
        };
        for (u32 id = 0; id < USCRIPT_CODE_LIMIT; ++id) test_script(id);
        for (u32 id : { 0xffffu, 0x10000u, 0x10019u, 0x7fffffffu, 0x80000000u, 0xffffffffu }) test_script(id);
        auto expected_cjk = Unicode::CJKScriptClass::Other;
        if (U_SUCCESS(script_status)) {
            bool neutral = script == USCRIPT_COMMON || script == USCRIPT_INHERITED;
            if (neutral) expected_cjk = Unicode::CJKScriptClass::Neutral;
            for (auto cjk : { USCRIPT_HAN, USCRIPT_HIRAGANA, USCRIPT_KATAKANA, USCRIPT_BOPOMOFO, USCRIPT_HANGUL }) {
                if (script == cjk || (neutral && uscript_hasScript(icp, cjk)))
                    expected_cjk = Unicode::CJKScriptClass::CJK;
            }
        }
        auto actual_cjk = Unicode::cjk_script_class(cp);
        check(cp, "cjk", 0, static_cast<u8>(actual_cjk), static_cast<u8>(expected_cjk));
        check(cp, "cjk-layout", 0, unicode_layout_cjk_script_class(cp), static_cast<u8>(expected_cjk));
        ++cjk_counts[static_cast<u8>(actual_cjk)];
        // Record every changed C++ result separately from the established record.
        // The proof compares these bytes with a separately linked donor object.
        auto bidi = static_cast<u8>(Unicode::bidirectional_class(cp));
        auto line = static_cast<u8>(Unicode::line_break_class(cp));
        auto grapheme = Unicode::code_point_extends_grapheme_cluster(cp);
        auto joining = static_cast<u8>(Unicode::joining_type(cp));
        auto vertical = static_cast<u8>(Unicode::vertical_orientation(cp));
        auto bracket = Unicode::paired_bracket_key(cp);
        auto gcb = u_getIntPropertyValue(icp, UCHAR_GRAPHEME_CLUSTER_BREAK);
        check(cp, "grapheme", 0, grapheme, gcb == U_GCB_EXTEND || gcb == U_GCB_ZWJ || gcb == U_GCB_SPACING_MARK);
        check(cp, "line-wrapper", 0, unicode_layout_line_break_class(cp), line);
        check(cp, "joining-wrapper", 0, unicode_layout_joining_type(cp), joining);
        check(cp, "vertical-wrapper", 0, unicode_layout_vertical_orientation(cp), vertical);
        auto bracket_type = u_getIntPropertyValue(icp, UCHAR_BIDI_PAIRED_BRACKET_TYPE);
        auto expected_bracket = bracket_type == U_BPT_OPEN ? static_cast<i32>(cp)
            : bracket_type == U_BPT_CLOSE ? -u_getBidiPairedBracket(icp) : 0;
        check(cp, "bracket", 0, static_cast<u32>(bracket), static_cast<u32>(expected_bracket));
        check(cp, "bracket-wrapper", 0, static_cast<u32>(unicode_layout_paired_bracket_key(cp)), static_cast<u32>(expected_bracket));
        auto bits = static_cast<u32>(bracket);
        std::array<u8, 9> layout_record { bidi, line, static_cast<u8>(grapheme), joining, vertical,
            static_cast<u8>(bits), static_cast<u8>(bits >> 8), static_cast<u8>(bits >> 16), static_cast<u8>(bits >> 24) };
        if (std::fwrite(layout_record.data(), 1, layout_record.size(), layout) != layout_record.size()) ++failures;
        if (cp <= 0x10ffff) {
            std::array<u16, 5> text { 'A', 0, 0, 0, 0 };
            size_t count = 1;
            if (cp > 0xffff) {
                text[count++] = 0xd800 + ((cp - 0x10000) >> 10);
                text[count++] = 0xdc00 + ((cp - 0x10000) & 0x3ff);
            } else {
                text[count++] = cp;
            }
            auto lf = count;
            text[count++] = '\n';
            auto lb = u_getIntPropertyValue(icp, UCHAR_LINE_BREAK);
            for (bool preserve : { false, true }) {
                auto expected = lb == U_LB_MANDATORY_BREAK || lb == U_LB_NEXT_LINE || (preserve && cp == '\n')
                    ? 1 : preserve ? lf : count;
                auto actual = unicode_layout_find_forced_line_break(text.data(), count, preserve);
                check(cp, "forced-line", preserve, actual, expected);
                check(cp, "forced-line-cpp", preserve, Unicode::find_forced_line_break({ reinterpret_cast<char16_t const*>(text.data()), count }, preserve), expected);
                if (cp <= 0xff) {
                    std::array<u8, 3> latin1 { 'A', static_cast<u8>(cp), '\n' };
                    auto view = Utf16View::from_latin1({ latin1.data(), latin1.size() }, false);
                    check(cp, "forced-line-latin1", preserve, Unicode::find_forced_line_break(view, preserve), expected);
                }
            }
        }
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
    if (std::fclose(out)) ++failures;
    if (std::fclose(layout)) ++failures;
    std::printf("script=%zu/%zu extensions=%zu/%zu cjk=%zu/%zu/%zu\n", script_yes, script_no, extension_yes, extension_no, cjk_counts[0], cjk_counts[1], cjk_counts[2]);
    std::printf("checks=%zu failures=%zu negative=%d\n", checks, failures, negative);
    return failures ? 1 : 0;
}
