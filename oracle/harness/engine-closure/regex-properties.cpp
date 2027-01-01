#include <AK/String.h>
#include <AK/Utf16View.h>
#include <LibUnicode/CharacterTypes.h>
#include <LibUnicode/ICU.h>
#include <unicode/uchar.h>
#include <unicode/uniset.h>
#include <unicode/uset.h>

#include <array>
#include <cstdio>
#include <cstring>

static size_t checks;
static size_t failures;
static size_t sequences;
static size_t singles;

static void check(bool ok, char const* operation, u32 id, u32 index)
{
    ++checks;
    if (!ok && ++failures <= 32)
        std::fprintf(stderr, "%s property=%u index=%08x\n", operation, id, index);
}

static void check_names(UProperty property, u32 id, u32 value)
{
    for (u32 choice = 0; choice < 3; ++choice) {
        auto kind = static_cast<UPropertyNameChoice>(choice);
        bool category = property == UCHAR_GENERAL_CATEGORY || property == UCHAR_GENERAL_CATEGORY_MASK;
        auto* text = category ? u_getPropertyValueName(property, value, kind) : u_getPropertyName(property, kind);
        if (!text)
            continue;
        StringView spelling { text, std::strlen(text) };
        if (category)
            check(Unicode::general_category_from_string(spelling) == Unicode::GeneralCategory { id }, text, id, choice);
        else
            check(Unicode::property_from_string(spelling) == Unicode::Property { id }, text, id, choice);
    }
}

static bool check_strings(UProperty property)
{
    auto strings = Unicode::get_property_strings(Unicode::Property { static_cast<u32>(property) });
    if (property < UCHAR_BASIC_EMOJI || property > UCHAR_RGI_EMOJI) {
        check(strings.is_empty(), "unexpected strings", property, 0);
        return true;
    }

    UErrorCode status = U_ZERO_ERROR;
    auto* set = icu::UnicodeSet::fromUSet(u_getBinaryPropertySet(property, &status));
    if (U_FAILURE(status) || !set)
        return false;
    size_t index = 0;
    for (int i = 0; i < set->getRangeCount(); ++i) {
        for (auto cp = set->getRangeStart(i); cp <= set->getRangeEnd(i); ++cp) {
            check(index < strings.size() && strings[index] == String::from_code_point(cp), "singleton", property, index);
            ++index;
            ++singles;
        }
    }
    for (auto const& sequence : set->strings()) {
        check(index < strings.size() && strings[index] == Unicode::icu_string_to_string(sequence), "sequence", property, index);
        ++index;
        ++sequences;
    }
    check(index == strings.size(), "size", property, index);
    return true;
}

int main(int argc, char** argv)
{
    bool negative = argc == 2 && std::strcmp(argv[1], "--negative") == 0;
    if (argc != 1 && !negative)
        return 2;
    UVersionInfo version {};
    u_getVersion(version);
    if (version[0] != 78 || version[1] != 3)
        return 2;
    for (u32 i = 0; i < U_CHAR_CATEGORY_COUNT; ++i)
        check_names(UCHAR_GENERAL_CATEGORY, i, i);
    constexpr std::array<u32, 8> groups {
        U_GC_LC_MASK, U_GC_L_MASK, U_GC_M_MASK, U_GC_N_MASK,
        U_GC_P_MASK, U_GC_S_MASK, U_GC_Z_MASK, U_GC_C_MASK
    };
    for (u32 i = 0; i < groups.size(); ++i)
        check_names(UCHAR_GENERAL_CATEGORY_MASK, U_CHAR_CATEGORY_COUNT + 1 + i, groups[i]);
    check(Unicode::property_from_string("Any"sv) == Unicode::Property { UCHAR_BINARY_LIMIT + 1 }, "Any", 0, 0);
    check(Unicode::property_from_string("ASCII"sv) == Unicode::Property { UCHAR_BINARY_LIMIT + 2 }, "ASCII", 0, 0);
    check(Unicode::property_from_string("Assigned"sv) == Unicode::Property { UCHAR_BINARY_LIMIT + 3 }, "Assigned", 0, 0);
    for (auto invalid : { ""sv, "letter"sv, "L\0"sv, "white_space"sv, "White Space"sv, "WSpace "sv, "Script"sv, "RGI_EMOJI"sv }) {
        check(!Unicode::property_from_string(invalid).has_value(), "invalid property", 0, invalid.length());
        check(!Unicode::general_category_from_string(invalid).has_value(), "invalid category", 0, invalid.length());
    }
    for (u32 id = 0; id < UCHAR_BINARY_LIMIT; ++id) {
        auto property = static_cast<UProperty>(id);
        check_names(property, id, 0);
        if (!check_strings(property))
            return 2;
        auto compare = [&](u32 cp) {
            bool expected = u_hasBinaryProperty(static_cast<UChar32>(cp), property);
            if (negative && cp == 0x41 && id == UCHAR_ALPHABETIC)
                expected = !expected;
            check(Unicode::code_point_has_property(cp, Unicode::Property { id }) == expected, "scalar", id, cp);
        };
        for (u32 cp = 0; cp <= 0x10ffff; ++cp)
            compare(cp);
        for (u32 cp : { 0x110000u, 0x110041u, 0x7fffffffu, 0x80000000u, 0x80000061u, 0xfffeffffu, 0xffffffffu })
            compare(cp);
    }

    std::printf("properties=%d singles=%zu sequences=%zu checks=%zu failures=%zu negative=%d\n",
        UCHAR_BINARY_LIMIT, singles, sequences, checks, failures, negative);
    return failures != 0;
}
