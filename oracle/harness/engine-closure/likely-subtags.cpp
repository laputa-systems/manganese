#include <AK/Utf16String.h>
#include <LibUnicode/Locale.h>
#include <unicode/locid.h>
#include <unicode/uversion.h>
#include "keyword-values.h"

#include <cstdio>
#include <cstring>
#include <fstream>
#include <set>
#include <sstream>
#include <string>

static std::string text(Optional<Utf16String> const& result)
{
    if (!result.has_value())
        return "<fail>";
    auto encoded = MUST(result->utf16_view().to_utf8());
    auto bytes = encoded.bytes_as_string_view();
    return { bytes.characters_without_null_termination(), bytes.length() };
}

static bool record(FILE* out, char const* key, Utf16View tag, bool negative)
{
    auto maximum = Unicode::add_likely_subtags(tag);
    auto minimum = Unicode::remove_likely_subtags(tag);
    auto const& first = negative && !std::strcmp(key, "en") ? minimum : maximum;
    auto const& second = negative && !std::strcmp(key, "en-Latn-US") ? maximum : minimum;
    return std::fprintf(out, "%s\t%s\t%s\n", key, text(first).c_str(), text(second).c_str()) > 0;
}

static bool check_inventory(icu::Locale const* locales, int32_t count, std::set<std::string> const& probes)
{
    std::set<std::string> expected;
    std::istringstream inventory { std::string(kLocaleInventory) };
    for (std::string tag; inventory >> tag;) {
        if (!expected.insert(tag).second)
            return false;
    }
    if (!inventory.eof() || count != 906 || expected.size() != 906)
        return false;
    auto installed = expected;
    for (int32_t i = 0; i < count; ++i) {
        UErrorCode status = U_ZERO_ERROR;
        auto const& locale = locales[i];
        auto tag = locale.toLanguageTag<std::string>(status);
        if (U_FAILURE(status) || !expected.contains(tag))
            return false;
        if (*locale.getScript() && *locale.getCountry())
            installed.insert(std::string(locale.getLanguage()) + "-" + locale.getCountry());
    }
    if (installed.size() != 950)
        return false;
    auto available = [](std::string const& tag) {
        return Unicode::is_locale_available(StringView { tag.data(), tag.size() });
    };
    for (auto const& tag : installed) {
        if (!available(tag))
            return false;
    }
    for (auto const& tag : probes) {
        if (available(tag) != installed.contains(tag))
            return false;
    }
    return !available("ars") && !available("no-NO") && !available("az-Arab") && !available("qaa-ZZ");
}

int main(int argc, char** argv)
{
    bool negative = argc == 4 && !std::strcmp(argv[3], "--negative");
    if (argc != 3 && !negative)
        return 2;
    UVersionInfo version;
    u_getVersion(version);
    if (version[0] != 78 || version[1] != 3)
        return 2;
    std::ifstream input(argv[1]);
    std::set<std::string> tags;
    std::string line;
    while (std::getline(input, line)) {
        if (line.empty() || line.find_first_not_of("abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-") != std::string::npos)
            return 2;
        tags.insert(line);
    }
    if (!input.eof() || tags.empty())
        return 2;

    int32_t count = 0;
    auto* locales = icu::Locale::getAvailableLocales(count);
    for (int32_t i = 0; i < count; ++i) {
        UErrorCode status = U_ZERO_ERROR;
        auto tag = locales[i].toLanguageTag<std::string>(status);
        if (U_FAILURE(status))
            return 2;
        for (auto suffix : { "", "-u-ca-gregory-nu-latn", "-t-en-us-h0-hybrid", "-x-private-foo" })
            tags.insert(tag + suffix);
    }
    for (auto tag : { "", "en", "en-Latn-US", "x-private", "und-x-private", "en_US", "i-klingon",
             "en--US", "not a tag", "é", "en-u-ca", "en-t-iw-il-h0-hybrid", "en-US-posix",
             "en-a-foo-x-bar", "und-Cpmn-CY", "und-Arab-KH", "und-Hans-UK", "tl-Latn-PH",
             "zh-Hant-UK", "azj-Latn-SU", "aze-Latn-SU", "pi-Latn-BU", "ha-Arab-736" })
        tags.insert(tag);
    tags.insert("en-" + std::string(4096, 'a'));

    if (!check_inventory(locales, count, tags))
        return 2;
    auto* out = std::fopen(argv[2], "wbx");
    if (!out)
        return 2;
    for (auto const& input_tag : tags) {
        auto tag = Utf16String::from_utf8(StringView(input_tag.data(), input_tag.size()));
        if (!record(out, input_tag.c_str(), tag.utf16_view(), negative))
            return 2;
    }
    char16_t const nul[] { 'e', 'n', 0, '-', 'U', 'S' };
    char16_t const high[] { 0xd800, 'a' };
    char16_t const low[] { 'a', 0xdfff };
    if (!record(out, "<nul>", { nul, 6 }, false)
        || !record(out, "<high>", { high, 2 }, false)
        || !record(out, "<low>", { low, 2 }, false)
        || std::fclose(out))
        return 2;
    std::printf("ICU=%u.%u locales=%d tags=%zu negative=%d\n", version[0], version[1], count, tags.size() + 3, negative);
    return 0;
}
