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

static void record_calendars(std::string const& tag)
{
    auto locale = Utf16String::from_utf8(StringView(tag.data(), tag.size()));
    record(tag.c_str(), "ca", Unicode::available_calendars(locale.utf16_view()));
}

static void record_calendar_fallbacks()
{
    for (std::string language : { "th", "fa", "ar", "am", "und", "zh", "en", "he", "en-US", "th-TH", "de-AF", "ko-KR" }) {
        for (char first = 'a'; first <= 'z'; ++first) {
            for (char second = 'a'; second <= 'z'; ++second) {
                record_calendars(language + "-u-rg-" + first + second + "zzzz");
                record_calendars(language + "-u-sd-" + first + second + "100");
            }
        }
        for (auto suffix : { "-u-rg-th10", "-u-rg-th11111", "-u-sd-ir1", "-u-rg-zzzzzz-sd-th10", "-u-rg-001zzzz-sd-ir111", "-u-rg-419zzzz", "-u-sd-mvzzzz-rg-zzzzzz", "-u-rg-thzzzz-ca-ethioaa-sd-sa11", "-u-ca-invalid", "-u-rg", "-u-rg-yes", "-u-ca-iso8601", "-u-rg-afzzzz", "-u-ca-islamic-rgsa", "-u-rg-tha-foo", "-u-rg-iran", "-x-ir", "-u-rg-sa111" })
            record_calendars(language + suffix);
    }
    for (auto tag : { "zh-yue-u-rg-thzzzz", "en-u-rg-thzzzz-rg-irzzzz", "th-u-rg-rg-irzzzz", "th-u-sd-TH10-rg-IRZZZZ", "ar-001", "th-ZZ", "und-Thai", "th-u-rg-uszzzz-sd-irth", "zh-cmn-Hant-u-rg-irzzzz", "en_US", "ar-IL-x-u-rg-irzzzz", "en-t-fa-ir-u-rg-afzzzz", "en-u-ca-ethiopic-amete-alem", "th-u-ca-unknown", "en-u-ca-islamicc", "i-klingon", "fa-a-foo-u-rg-afzzzz", "th-TH-u-rg-true", "und-u-rg-thzzzz", "en--US", "" })
        record_calendars(tag);
}

static void record_numbers(std::string const& tag)
{
    auto locale = Utf16String::from_utf8(StringView(tag.data(), tag.size()));
    record(tag.c_str(), "nu", Unicode::available_number_systems(locale.utf16_view()));
}

static void record_number_fallbacks(icu::Locale const* locales, int32_t count)
{
    for (int32_t i = 0; i < count; ++i) {
        UErrorCode status = U_ZERO_ERROR;
        auto tag = locales[i].toLanguageTag<std::string>(status);
        VERIFY(U_SUCCESS(status));
        for (auto suffix : { "-u-nu-default", "-u-nu-native", "-u-nu-traditio", "-u-nu-finance", "-u-nu-roman", "-u-nu-foobar", "-u-nu", "-u-nu-arab", "-u-nu-latn" })
            record_numbers(tag + suffix);
    }
    for (auto const& system : Unicode::available_number_systems()) {
        auto name = MUST(system.utf16_view().to_utf8());
        record_numbers("ar-EG-u-nu-" + std::string(name.bytes_as_string_view().characters_without_null_termination(), name.byte_count()));
    }
    for (std::string tag : { "az-Arab-IR", "az-Cyrl-AZ", "el-polyton", "zh-cmn-Hant", "cmn", "zh-yue", "ar-aao", "zh-Hans-TW", "zh-Hant-CN", "yue-Hans-HK", "zh-HK", "bo-Tibt-IN", "yi-Hebr-UA", "iw", "iw-IL", "he", "sh", "in", "mo", "ji", "jw", "sr-Cyrl", "und", "ckb-Arab-IR", "pa-Arab-PK", "ks-Deva-IN", "ff-Adlm", "ccp-Cakm-BD", "ar-Arab-EG", "sd-Deva", "sat-Deva-IN", "ne-Deva-NP", "bn-Beng-BD" }) {
        for (auto suffix : { "", "-u-nu-native", "-u-nu-traditio", "-u-nu-finance", "-u-nu-unknown" })
            record_numbers(tag + suffix);
    }
    for (auto tag : { "zh-Hant-TW-u-nu-finance", "zh-TW-u-nu-hantfin", "ja-u-nu-jpanfin", "en-u-nu-romanlow", "fa-u-nu-true", "ar-EG-u-nu-arab-nu-latn", "ar-EG-u-nu-invalid", "ar-EG-x-u-nu-latn", "ar-EG-u-nu-arab-abc", "AR-EG-U-NU-NATIVE", "ar-u-nu-arab-rg-irzzzz", "ar-EG-u-ca-gregory-nu-latn", "ar-EG-u-nu", "und-u-nu-roman", "en-u-nu-hanidec", "x-private", "en_US", "en--US", "ab-ñ", "" })
        record_numbers(tag);
    std::string prefix = "ar-EG-u-nu";
    for (int i = 0; i < 10; ++i)
        prefix += "-abcdefgh";
    for (auto tail : { "-abcd", "-abcde", "-abcdef", "-abcdefg", "-abcdefgh" })
        record_numbers(prefix + tail);
}

static bool equivalent_storage(std::string const& tag)
{
    auto compact = Utf16String::from_utf8(StringView(tag.data(), tag.size()));
    std::u16string wide(tag.begin(), tag.end());
    Utf16View view { wide.data(), wide.size() };
    return Unicode::available_calendars(view) == Unicode::available_calendars(compact.utf16_view())
        && Unicode::available_collations(view) == Unicode::available_collations(compact.utf16_view())
        && Unicode::available_number_systems(view) == Unicode::available_number_systems(compact.utf16_view());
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
    record_calendar_fallbacks();
    record_number_fallbacks(locales, count);
    for (auto tag : { "zh-yue-u-rg-thzzzz", "zh-cmn-Hant-u-rg-irzzzz", "x-private", "i-klingon", "en", "th-u-rg", "fa-u-rg-zzzzzz-sd-th10", "de-AT-u-co-phonebk", "zh-Hant-TW-u-nu-hanidec", "ar-u-nu-latn", "he-u-nu-traditio", "zh-Hant-TW-u-nu-finance", "ar-EG-u-nu-native", "iw-u-nu-traditio", "az-Arab-IR", "AR-EG-U-NU-NATIVE", "", "bad tag" }) {
        if (!equivalent_storage(tag))
            return 2;
    }
    return std::fflush(stdout) || std::ferror(stdout) ? 2 : 0;
}
