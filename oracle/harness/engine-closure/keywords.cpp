#include <AK/Utf16String.h>
#include <LibUnicode/UnicodeKeywords.h>
#include <unicode/locid.h>
#include <unicode/uversion.h>

#include <cstdio>
#include <cstring>
#include <string>

static void record(char const* tag, char const* category, Vector<Utf16String> const& values)
{
    std::printf("%s\t%s", tag, category);
    for (auto const& value : values) {
        auto bytes = MUST(value.utf16_view().to_utf8());
        std::putchar('\t');
        std::fwrite(bytes.bytes().data(), 1, bytes.byte_count(), stdout);
    }
    std::putchar('\n');
}

static void record_locale(std::string const& tag)
{
    auto locale = Utf16String::from_utf8(StringView(tag.data(), tag.size()));
    record(tag.c_str(), "ca", Unicode::available_calendars(locale.utf16_view()));
    record(tag.c_str(), "co", Unicode::available_collations(locale.utf16_view()));
    record(tag.c_str(), "nu", Unicode::available_number_systems(locale.utf16_view()));
}

static void record_collations(std::string const& tag)
{
    auto locale = Utf16String::from_utf8(StringView(tag.data(), tag.size()));
    record(tag.c_str(), "co", Unicode::available_collations(locale.utf16_view()));
}

static void record_collation_fallbacks()
{
    for (std::string language : { "ar", "ars", "bn", "de", "es", "fi", "ja", "kn", "ko", "ln", "si", "sv", "vi", "yue", "zh" }) {
        for (char first = 'A'; first <= 'Z'; ++first) {
            for (char second = 'A'; second <= 'Z'; ++second)
                record_collations(language + "-" + first + second);
        }
        for (auto script : { "Hant", "Hans", "Hani", "Zzzz", "Jpan", "Kore", "Arab", "Beng", "Latn", "Sinh", "Knda", "Zyyy", "Deva", "Zinh" }) {
            auto tag = language + "-" + script;
            record_collations(tag);
            record_collations(tag + "-AT");
            record_collations(tag + "-US-u-co-emoji");
        }
        for (auto suffix : { "-u-co-default", "-x-foobar", "-u-co-search", "-u-rg-uszzzz", "-u-rg-cnzzzz", "-u-co-foobar", "-u-co-emoji", "-fonipa", "-1901", "-u-va-posix", "-u-kn", "-001", "-419", "-000", "-999" })
            record_collations(language + suffix);
    }
    for (auto tag : { "cmn", "cmn-Hant", "zh-yue", "zh-cmn-Hant", "zh-Hant-CN", "zh-Hans-HK", "zh-TW-u-rg-cnzzzz", "zh-u-rg-twzzzz", "zh-u-co-stroke", "en-u-co-emoji", "yue-Hans-HK", "und-Hant", "de-AT-u-co-phonebk", "en--US", "zh-min-nan", "zh-guoyu", "arb", "ar-aao", "de_AT", "Zh-hk", "ZH-hANT", "deu", "zho-TW", "root", "x-private", "" })
        record_collations(tag);
}

int main(int argc, char** argv)
{
    bool negative = argc == 2 && !std::strcmp(argv[1], "--negative");
    if (argc != 1 && !negative)
        return 2;
    UVersionInfo version;
    u_getVersion(version);
    if (version[0] != 78 || version[1] != 3)
        return 2;
    record("*", "ca", Unicode::available_calendars());
    auto collations = Unicode::available_collations();
    if (collations.size() != 12)
        return 2;
    if (negative)
        swap(collations[0], collations[1]);
    record("*", "co", collations);
    record("*", "cu", Unicode::available_currencies());
    record("*", "nu", Unicode::available_number_systems());

    int32_t count = 0;
    auto* locales = icu::Locale::getAvailableLocales(count);
    if (count != 906)
        return 2;
    for (int32_t i = 0; i < count; ++i) {
        UErrorCode status = U_ZERO_ERROR;
        auto tag = locales[i].toLanguageTag<std::string>(status);
        if (U_FAILURE(status))
            return 2;
        record_locale(tag);
    }
    for (auto tag : { "und", "ar-u-nu-latn", "en-u-rg-thzzzz", "en-u-rg-afzzzz", "vi-u-co-trad", "th-TH-u-ca-iso8601", "zh-Hant-TW-u-nu-hanidec", "bad tag" })
        record_locale(tag);
    record_collation_fallbacks();
    return std::fflush(stdout) || std::ferror(stdout) ? 2 : 0;
}
