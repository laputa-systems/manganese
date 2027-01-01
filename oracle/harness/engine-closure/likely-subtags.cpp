#include <AK/Utf16String.h>
#include <LibUnicode/DisplayNames.h>
#include <LibUnicode/Locale.h>
#include <LibUnicode/TextMapping.h>
#include <unicode/locid.h>
#include <unicode/uscript.h>
#include <unicode/uversion.h>
#include "keyword-values.h"

#include <algorithm>
#include <array>
#include <cstdio>
#include <cstring>
#include <fstream>
#include <initializer_list>
#include <set>
#include <sstream>
#include <string>
#include <vector>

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

static bool check_inventory(icu::Locale const* locales, int32_t count, std::set<std::string> const& probes, std::set<std::string>& installed)
{
    std::set<std::string> expected;
    std::istringstream inventory { std::string(kLocaleInventory) };
    for (std::string tag; inventory >> tag;) {
        if (!expected.insert(tag).second)
            return false;
    }
    if (!inventory.eof() || count != 906 || expected.size() != 906)
        return false;
    installed = expected;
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

struct QuotedLocale {
    std::u16string tag;
    std::array<u16, 4> marks {};
    std::array<u16 const*, 4> pointers {};

    bool read()
    {
        for (size_t i = 0; i < marks.size(); ++i) {
            auto length = unicode_quotation_mark(reinterpret_cast<u16 const*>(tag.data()), tag.size(), i % 2 == 0, i >= 2, &pointers[i]);
            if (length > 1 || (length && (!pointers[i] || !*pointers[i])))
                return false;
            marks[i] = length ? *pointers[i] : 0;
        }
        return true;
    }
};

static int record_quotation_marks(std::set<std::string>& tags, std::set<std::string> const& installed)
{
    for (auto const& tag : installed) {
        for (auto suffix : { "", "-u-ca-gregory-nu-latn", "-t-en-us-h0-hybrid", "-x-private-foo", "-posix" })
            tags.insert(tag + suffix);
    }
    for (auto tag : { "", "en--US", "en-GB-oed", "en-a-foo-x-bar", "en-u-ca", "i-klingon", "in", "iw", "ji", "jw",
             "no-NO", "qaa", "qaa-ZZ", "root", "sh", "und", "und-x-private", "x-private", "zh-Hant-UK", "zz", "zz-ZZ",
             "sh-Latn", "sh-Cyrl", "sh-BA", "und-Arab", "und-CN", "und-ZZ", "und-CA", "und-JP", "cmn", "zh-UK", "qaa-Latn" })
        tags.insert(tag);
    std::vector<QuotedLocale> sample;
    size_t count = 0;
    for (auto const& tag : tags) {
        QuotedLocale entry { std::u16string(tag.begin(), tag.end()) };
        if (!entry.read())
            return 2;
        auto const& [start, end, alternate_start, alternate_end] = entry.marks;
        std::printf("%s\t%04x %04x %04x %04x\n", tag.c_str(), start, end, alternate_start, alternate_end);
        if (count++ % 127 == 0)
            sample.push_back(entry);
    }
    for (auto const& stored : sample) {
        for (size_t i = 0; i < stored.marks.size(); ++i) {
            if (stored.marks[i] && *stored.pointers[i] != stored.marks[i])
                return 2;
        }
        QuotedLocale again { stored.tag };
        if (!again.read() || again.pointers != stored.pointers || again.marks != stored.marks)
            return 2;
    }
    return count == 785169 && !std::fflush(stdout) && !std::ferror(stdout) ? 0 : 2;
}

static int record_locales(std::initializer_list<char const*> unresolved, auto record)
{
    int32_t count = 0;
    auto* locales = icu::Locale::getAvailableLocales(count);
    std::set<std::string> installed;
    if (!check_inventory(locales, count, {}, installed))
        return 2;

    for (auto const& tag : installed)
        record(tag);
    for (auto const* fallback : { "en-US", "de-DE", "und" }) {
        UErrorCode status = U_ZERO_ERROR;
        auto locale = icu::Locale::forLanguageTag(fallback, status);
        icu::Locale::setDefault(locale, status);
        if (U_FAILURE(status))
            return 2;
        for (auto const* tag : unresolved)
            record(tag);
    }
    return !std::fflush(stdout) && !std::ferror(stdout) ? 0 : 2;
}

static int record_display_labels(bool negative)
{
    std::set<std::string> scripts;
    for (int index = 0; index < USCRIPT_CODE_LIMIT; ++index)
        scripts.insert(uscript_getShortName(static_cast<UScriptCode>(index)));
    scripts.insert({ "Qaai", "Qaac", "zZzZ", "cYrl", "1234", "US" });
    std::set<std::string> calendars { "gregorian", "islamicc", "ethiopic-amete-alem", "unknown" };
    std::istringstream names { std::string(kCalendarInventory) };
    for (std::string calendar; names >> calendar;)
        calendars.insert(calendar);
    if (!names.eof() || calendars.size() != 22 || USCRIPT_CODE_LIMIT != 213)
        return 2;

    std::set<std::string> regions { "uS", "usa", "A1", "12" };
    for (char a = 'A'; a <= 'Z'; ++a) {
        for (char b = 'A'; b <= 'Z'; ++b)
            regions.insert(std::string { a, b });
    }
    for (int i = 0; i < 1000; ++i)
        regions.insert(std::to_string(1000 + i).substr(1));

    return record_locales({ "und", "qaa", "sh", "az-IR", "az-Arab", "az-Arab-IR", "en-US-u-ca-gregory", "not a tag" }, [&](std::string const& tag) {
        StringView locale { tag.data(), tag.size() };
        auto display = [&](auto function, char const* type, std::set<std::string> const& codes) {
            for (auto const& code : codes) {
                StringView value { code.data(), code.size() };
                if (negative && tag == "en" && code == "US" && !std::strcmp(type, "region"))
                    value = "GB"sv;
                auto result = function(locale, value);
                std::printf("%s\t%s\t%s\t%s\n", tag.c_str(), type, code.c_str(), text(result).c_str());
            }
        };
        display(Unicode::region_display_name, "region", regions);
        display(Unicode::script_display_name, "script", scripts);
        display(Unicode::calendar_display_name, "calendar", calendars);
    });
}

static int record_field_labels(char const* path, bool negative)
{
    std::istringstream inventory { std::string(kLocaleInventory) };
    std::set<std::string> tags;
    for (std::string tag; inventory >> tag;)
        tags.insert(tag);
    if (!inventory.eof() || tags.size() != 906)
        return 2;
    std::ifstream input(path);
    for (std::string tag; input >> tag;)
        tags.insert(tag);
    if (!input.eof() || tags.size() != 1619)
        return 2;

    auto expanded = tags;
    for (auto const& tag : tags) {
        expanded.insert(tag + "-u-ca-islamic");
        expanded.insert(tag + "-u-nu-arab");
    }
    expanded.insert({ "", "und", "not a tag", "en-É", "en--US", "zz-ZZ", "zz-ZZ-u-nu-foobar",
        "en-US-x-foobar", "fr-a-foo", "iw-IL", "zh-Hant-HK", "es-AR", "en-u-ca-gregory-nu-latn" });
    for (auto const& tag : expanded) {
        StringView locale { tag.data(), tag.size() };
        for (auto field : { "era"sv, "year"sv, "quarter"sv, "month"sv, "weekOfYear"sv, "weekday"sv,
                 "day"sv, "dayPeriod"sv, "hour"sv, "minute"sv, "second"sv, "timeZoneName"sv }) {
            for (auto style : { Unicode::Style::Long, Unicode::Style::Short, Unicode::Style::Narrow }) {
                auto wrong = negative && tag == "en" && field == "year"sv && style == Unicode::Style::Long;
                auto label = Unicode::date_time_field_display_name(locale, wrong ? "month"sv : field, style);
                std::printf("%s\t%.*s\t%d\t", tag.c_str(), static_cast<int>(field.length()), field.characters_without_null_termination(), to_underlying(style));
                if (!label.has_value()) {
                    std::puts("missing");
                    continue;
                }
                auto view = label->utf16_view();
                for (size_t i = 0; i < view.length_in_code_units(); ++i)
                    std::printf("%04x", static_cast<unsigned>(view.code_unit_at(i)));
                std::putchar('\n');
            }
        }
    }
    return !std::fflush(stdout) && !std::ferror(stdout) ? 0 : 2;
}

static int record_language_labels(char const* path, bool negative)
{
    std::ifstream input(path);
    std::set<std::string> codes;
    for (std::string code; input >> code;)
        codes.insert(code);
    if (!input.eof() || codes.empty())
        return 2;

    std::set<std::string> installed;
    int32_t count = 0;
    auto* locales = icu::Locale::getAvailableLocales(count);
    if (!check_inventory(locales, count, {}, installed))
        return 2;
    codes.insert(installed.begin(), installed.end());
    codes.insert({ "und", "und-Hans", "und-Latn-US", "und-1901", "und-ZZ", "mul", "zxx", "qaa", "saz-IN",
        "saz-Latn", "en-US-posix", "en-Latn-US", "en-GB-oxendict", "de-CH-1901", "zh-Hans-TW", "zh-Hant-CN",
        "ru-Cyrl-RU", "yue-Hant-HK", "sr-Latn-RS", "sr-Cyrl-ME", "fr-Latn-CA", "sl-rozaj-biske", "es-Latn-419",
        "iw", "tl", "tw", "sh", "de-1996", "iw-Hebr-IL", "cnr", "tnf", "drw", "prs", "swc", "root-PH-1901",
        "en--US", "not a tag" });

    return record_locales({
        "und", "qaa", "sh", "az-IR", "az-Arab", "az-Arab-IR", "en-US-u-ca-gregory", "not a tag",
        "en-Latn-US", "zh-Hans-TW", "tl", "ars", "iw", "mo", "und-ZZ", "root", "und-Latn", "x-private",
        "ars-EG", "ars-Latn", "ARS", "ars-Arab", "ars-u-nu-latn"
    }, [&](std::string const& tag) {
        StringView locale { tag.data(), tag.size() };
        for (auto const& code : codes) {
            StringView value { code.data(), code.size() };
            auto standard = Unicode::language_display_name(locale, value, Unicode::LanguageDisplay::Standard);
            auto mode = negative && tag == "en" && code == "en-US" ? Unicode::LanguageDisplay::Standard : Unicode::LanguageDisplay::Dialect;
            auto dialect = Unicode::language_display_name(locale, value, mode);
            std::printf("%s\t%s\t%s\t%s\n", tag.c_str(), code.c_str(), text(standard).c_str(), text(dialect).c_str());
        }
    });
}

static int record_currency_labels(bool negative)
{
    std::istringstream inventory { std::string(kAllCurrencies) };
    std::set<std::string> currencies;
    for (std::string code; inventory >> code;)
        currencies.insert(code);
    if (!inventory.eof() || currencies.size() != 307)
        return 2;
    currencies.insert({ "ZZZ", "QQQ", "XYZ", "QZZ", "usd", "uSd", "CA1", "zzz", "xxx", "eUr", "eur" });

    return record_locales({
        "und", "qaa", "sh", "az-IR", "az-Arab", "az-Arab-IR", "en-US-u-ca-gregory", "not a tag",
        "en-Latn-US", "zh-Hans-TW", "tl", "ars", "iw", "mo", "und-ZZ", "root", "und-Latn", "x-private"
    }, [&](std::string const& tag) {
        StringView locale { tag.data(), tag.size() };
        for (auto const& code : currencies) {
            StringView value { code.data(), code.size() };
            auto narrow = negative && tag == "en" && code == "USD" ? "EUR"sv : value;
            auto name = Unicode::currency_display_name(locale, value, Unicode::Style::Long);
            auto symbol = Unicode::currency_display_name(locale, value, Unicode::Style::Short);
            auto compact = Unicode::currency_display_name(locale, narrow, Unicode::Style::Narrow);
            std::printf("%s\t%s\t%s\t%s\t%s\n", tag.c_str(), code.c_str(), text(name).c_str(), text(symbol).c_str(), text(compact).c_str());
        }
    });
}

static int record_canonical_tags(bool wide_storage)
{
    if (wide_storage && Unicode::canonicalize_unicode_locale_id(Utf16View { u"\u00e9", 1 }).has_value())
        return 2;
    std::istringstream inventory { std::string(kLocaleInventory) };
    std::set<std::string> tags;
    for (std::string tag; inventory >> tag;) {
        tags.insert(tag);
        if (tag.contains("-u-"))
            continue;
        for (auto const* suffix : { "-u-ca-yes", "-u-kb-yes-xx-yes", "-u-zz-true-co-yes-kh-yes",
                 "-u-co-phonebk-co-trad-ca-islamicc", "-t-m0-names-m0-ungegn", "-t-d0-name-m0-names-d0-foo",
                 "-t-M0-TRUE-M0-NAMES-u-kb-yes", "-t-iw-il-d0-name-d0-name-u-ca-yes-x-t-test" })
            tags.insert(tag + suffix);
        tags.insert("en-t-" + tag + "-m0-names-m0-ies-jes");
    }
    for (auto const* tag : { "jaw", "jaw-BU", "abcdefg-SU", "abcde-IL-u-ca-gregory-t-ja-x-foo",
             "en-t-jaw", "en-t-en-US-posix", "en-t-abcdefgh-h0-hybrid", "en-t-az-NT",
             "en-t-uk-cyrl-dd", "en-t-abcde-SU-u-ca-yes", "de-x-t-iw-il-m0-names" })
        tags.insert(tag);
    for (auto const* key : { "ca", "kn", "co", "nu", "kf", "rg", "tz", "kk", "kb", "ms", "zz", "va" }) {
        for (auto const* type : { "true", "yes", "true-foo", "foo-true", "true-true", "true-true-abc",
                 "foo-true-bar", "foo-true-true", "true-yes", "yes-true", "Foo-TrUe-Foo", "foo-yes", "yes-foo",
                 "foo-true-yes", "trueish", "islamicc-true", "true-foo-xx-yes", "false-true", "foo-true-bar-true",
                 "true-true-true", "false", "foo-true-t-it-a0-true" })
            tags.insert(std::string("en-u-") + key + "-" + type);
    }
    if (wide_storage) {
        // UTS 35 Annex C preserves non-Unicode extension values.
        // ICU 78.3 alone emits invalid bare singletons on these inputs.
        struct Example {
            StringView tag;
            char const* expected;
        };
        for (auto const& example : {
                 Example { "en-x-true"sv, "en-x-true" },
                 Example { "en-u-nu-foo-true-x-true"sv, "en-u-nu-foo-true-x-true" },
                 Example { "en-u-nu-foo-true-a-yes-t-fr"sv, "en-a-yes-t-fr-u-nu-foo-true" },
                 Example { "EN-A-TRUE-X-A-FOO"sv, "en-a-true-x-a-foo" },
                 Example { "en-u-kn-yes-a-yes"sv, "en-a-yes-u-kn" },
                 Example { "jaw-x-yes"sv, "jv-x-yes" },
                 Example { "EN-u-ca-foo-t-iw-il-a0-true-a-YES-x-TRUE"sv, "en-a-yes-t-he-il-a0-true-u-ca-foo-x-true" },
             }) {
            std::u16string wide(example.tag.begin(), example.tag.end());
            if (text(Unicode::canonicalize_unicode_locale_id(example.tag)) != example.expected
                || text(Unicode::canonicalize_unicode_locale_id(Utf16View { wide.data(), wide.size() })) != example.expected)
                return 2;
        }
    }
    std::string long_tag = "abcde-u-ca-yes-x";
    for (int i = 0; i < 40; ++i)
        long_tag += "-local";
    tags.insert(long_tag);

    for (auto const& tag : tags) {
        auto canonical = Unicode::canonicalize_unicode_locale_id(StringView { tag.data(), tag.size() });
        std::u16string wide(tag.begin(), tag.end());
        auto view = wide_storage ? Utf16View { wide.data(), wide.size() } : Utf16View::from_ascii({ tag.data(), tag.size() });
        if (!canonical.has_value() || Unicode::canonicalize_unicode_locale_id(view) != canonical)
            return 2;
        if (std::printf("%s\t%s\n", tag.c_str(), text(canonical).c_str()) < 0)
            return 2;
    }
    return std::fflush(stdout) == 0 ? 0 : 2;
}

static int record_keyword_aliases(char const* file)
{
    std::ifstream input(file);
    std::string key;
    std::string value;
    size_t count = 0;
    while (input >> key >> value) {
        if (key.size() != 2 || value.empty())
            return 2;
        auto tag = StringView { key.data(), key.size() };
        auto canonical = Unicode::canonicalize_unicode_extension_values(tag, Utf16View::from_ascii({ value.data(), value.size() }));
        std::u16string wide(value.begin(), value.end());
        for (auto& ch : wide)
            ch = to_ascii_uppercase(ch);
        if (Unicode::canonicalize_unicode_extension_values(tag, Utf16View { wide.data(), wide.size() }) != canonical)
            return 2;
        std::printf("%s\t%s\t%s\n", key.c_str(), value.c_str(), text(canonical).c_str());
        ++count;
    }
    return count == 30030 && input.eof() && !std::fflush(stdout) && !std::ferror(stdout) ? 0 : 2;
}

static int record_script_directions()
{
    size_t recognized = 0;
    for (int i = 0; i < 26 * 26 * 26 * 26; ++i) {
        char tag[5] {};
        char16_t wide[4];
        auto n = i;
        for (int j = 3; j >= 0; --j) {
            tag[j] = static_cast<char>((j ? 'a' : 'A') + n % 26);
            wide[j] = static_cast<char16_t>((j ? 'A' : 'a') + n % 26);
            n /= 26;
        }
        auto direction = Unicode::is_script_right_to_left(Utf16View::from_ascii({ tag, 4 }));
        if (Unicode::is_script_right_to_left(Utf16View { wide, 4 }) != direction)
            return 2;
        if (direction.has_value()) {
            ++recognized;
            std::printf("%s\t%s\n", tag, *direction ? "YES" : "NO");
        }
    }
    if (recognized != 180 || USCRIPT_CODE_LIMIT != 213)
        return 2;

    auto record_name = [](std::string const& name) {
        auto dir = Unicode::is_script_right_to_left(Utf16View::from_ascii({ name.data(), name.size() }));
        std::printf("%s\t%s\n", name.c_str(), dir.has_value() ? (*dir ? "YES" : "NO") : "?");
    };
    for (int i = 0; i < USCRIPT_CODE_LIMIT; ++i) {
        std::string name = uscript_getName(static_cast<UScriptCode>(i));
        record_name(name);
        for (auto& ch : name)
            ch = to_ascii_lowercase(ch);
        record_name(name);
        std::replace(name.begin(), name.end(), '_', ' ');
        record_name(name);
        std::replace(name.begin(), name.end(), ' ', '-');
        record_name(name);
    }
    return !std::fflush(stdout) && !std::ferror(stdout) ? 0 : 2;
}

int main(int argc, char** argv)
{
    bool negative = argc == 4 && !std::strcmp(argv[3], "--negative");
    UVersionInfo version;
    u_getVersion(version);
    if (version[0] != 78 || version[1] != 3)
        return 2;
    if (argc == 2 && !std::strcmp(argv[1], "--display-labels"))
        return record_display_labels(false);
    if (argc == 3 && !std::strcmp(argv[1], "--display-labels") && !std::strcmp(argv[2], "--negative"))
        return record_display_labels(true);
    if ((argc == 3 || negative) && !std::strcmp(argv[1], "--field-labels"))
        return record_field_labels(argv[2], negative);
    if ((argc == 3 || negative) && !std::strcmp(argv[1], "--language-labels"))
        return record_language_labels(argv[2], negative);
    if (argc == 2 && !std::strcmp(argv[1], "--currency-labels"))
        return record_currency_labels(false);
    if (argc == 3 && !std::strcmp(argv[1], "--currency-labels") && !std::strcmp(argv[2], "--negative"))
        return record_currency_labels(true);
    if (argc == 2 && !std::strcmp(argv[1], "--canonical-tags"))
        return record_canonical_tags(false);
    if (argc == 2 && !std::strcmp(argv[1], "--canonical-wide"))
        return record_canonical_tags(true);
    if (argc == 3 && !std::strcmp(argv[1], "--keyword-aliases"))
        return record_keyword_aliases(argv[2]);
    if (argc == 2 && !std::strcmp(argv[1], "--script-directions"))
        return record_script_directions();
    if (argc != 3 && !negative)
        return 2;
    bool quotes = argc == 3 && !std::strcmp(argv[1], "--quotation-marks");
    std::ifstream input(argv[quotes ? 2 : 1]);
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
    std::set<std::string> installed;
    if (quotes) {
        if (!check_inventory(locales, count, tags, installed))
            return 2;
        return record_quotation_marks(tags, installed);
    }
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

    if (!check_inventory(locales, count, tags, installed))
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
