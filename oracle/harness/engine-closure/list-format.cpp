#include <AK/NonnullOwnPtr.h>
#include <AK/Utf16String.h>
#include <LibUnicode/ListFormat.h>
#include <unicode/locid.h>
#include <unicode/uversion.h>

#include <cstdio>
#include <cstring>
#include <set>
#include <string>
#include <vector>

static void number(FILE* file, size_t value)
{
    VERIFY(fwrite(&value, sizeof(value), 1, file) == 1);
}

static void field(FILE* file, Utf16String const& string)
{
    auto length = string.length_in_code_units();
    number(file, length);
    for (size_t i = 0; i < length; ++i) {
        auto unit = string.code_unit_at(i);
        VERIFY(fwrite(&unit, sizeof(unit), 1, file) == 1);
    }
}

int main(int argc, char** argv)
{
    if (argc != 3 && (argc != 4 || strcmp(argv[3], "--negative") != 0))
        return 2;
    UVersionInfo version;
    u_getVersion(version);
    if (version[0] != 78 || version[1] != 3)
        return 1;

    std::set<std::string> locales;
    FILE* names = fopen(argv[1], "rb");
    if (!names)
        return 2;
    char name[128];
    while (fgets(name, sizeof(name), names)) {
        auto end = strcspn(name, "\r\n");
        VERIFY(end && end + 1 < sizeof(name));
        locales.emplace(name, end);
    }
    VERIFY(!ferror(names) && fclose(names) == 0);
    size_t from_producer = locales.size();
    if (from_producer != 725)
        return 1;
    int32_t count;
    auto const* available = icu::Locale::getAvailableLocales(count);
    for (int32_t i = 0; i < count; ++i) {
        UErrorCode status = U_ZERO_ERROR;
        locales.insert(available[i].toLanguageTag<std::string>(status));
        VERIFY(U_SUCCESS(status));
    }
    locales.insert({ "und", "es-MX-u-ca-islamic", "iw-IL", "ar-XB", "en-US-posix", "zh-Hant-HK", "zh-TW", "uz-Cyrl", "not a tag" });
    if (locales.size() != 954)
        return 1;

    locales.insert({ "", "sh", "sh-CS", "mo-RO", "tl", "in-ID", "iw", "ji", "en-US-u-kf-upper", "zh-Hant-TW",
        "en-gb-oed", "ja-JP-u-ca-japanese", "und-u-co-phonebk", "iw-IL-u-co-phonebk", "es-419", "x-demo", "fr_FR",
        "zh-min-nan", "no-bok", "it-IT-u-ca-gregorian", "tr-TR-x-İ", "de-u-co-phonebk", "el-GR-u-foo-nu-latn",
        "art-lojban", "es-x-fallback", "en-u-ca-foobar", "de-1901", "qaa", "fil-PH", "it-IT", "ab-CD" });
    locales.insert({ "az-Arab", "az-IR", "ars", "und-ZZ", "sh-Cyrl", "unknown", "zh-Hans", "qaa-ZZ", "qaa-Latn",
        "es-x-demo", "und-CN", "und-Hans", "und-Arab", "und-IT", "und-Latn", "und-US", "und-u-ca-persian",
        "he-Latn", "fr-Arab", "fr-CA-x-unspecified", "zh-Hant-MO", "zh-CN", "zh-HK", "zh", "zh-YY", "zh-TW-x-local",
        "en-GB-oxendict", "tl-PH", "sr-YU", "en-Cyrl", "no-NO-NY", "es-ES_tradnl", "pa-PK", "uz-AF", "uz-Arab-AF",
        "de-DE-1901", "de-CH-1996", "bs-Arab", "fil", "as", "it-VA", "ca-ES-valencia", "root", "eng", "cmn", "yue-CN" });

    std::vector<std::u16string> cases[] = {
        {}, { u"A" }, { u"a", u"b" }, { u"A", u"B", u"A" }, { u"a", u"iglesia" },
        { u"a", u"hielo" }, { u"c", u"oeste" }, { u"c", u"8" }, { u"c", u"11.5" },
        { u"a", u"ב" }, { u"ב", u"Apple" }, { u"🌍", u"美", u"لغة", u"👍🏽" },
        { u"" }, { u"a", u"" }, { u"", u"foo", u"" }, { u"", u"", u"" },
        { std::u16string(1, 0xd800), std::u16string(1, 0xdc00), std::u16string(u"a\0b", 3) },
        { u"Été", u"été", u"Été", u"漢", u"A", u"🐈", u"" },
    };

    FILE* file = fopen(argv[2], "wbx");
    if (!file)
        return 2;
    size_t checks = 0;
    for (auto const& locale : locales) {
        auto tag = Utf16String::from_utf8(StringView { locale.data(), locale.size() });
        field(file, tag);
        for (auto type : { Unicode::ListFormatType::Conjunction, Unicode::ListFormatType::Disjunction, Unicode::ListFormatType::Unit }) {
            for (auto width : { Unicode::Style::Long, Unicode::Style::Short, Unicode::Style::Narrow }) {
                auto fmt = Unicode::ListFormat::create(tag, argc == 4 ? Unicode::ListFormatType::Unit : type, width);
                for (auto const& items : cases) {
                    Vector<Utf16String> input;
                    for (auto const& item : items)
                        input.append(Utf16String::from_utf16(Utf16View { item.data(), item.size() }));
                    auto text = fmt->format(input);
                    auto parts = fmt->format_to_parts(input);
                    field(file, text);
                    number(file, parts.size());
                    size_t index = 0;
                    for (auto const& part : parts) {
                        VERIFY(!part.value.is_empty());
                        field(file, part.type);
                        field(file, part.value);
                        for (size_t i = 0; i < part.value.length_in_code_units(); ++i) {
                            VERIFY(index < text.length_in_code_units());
                            VERIFY(text.code_unit_at(index) == part.value.code_unit_at(i));
                            ++index;
                        }
                    }
                    VERIFY(index == text.length_in_code_units());
                    ++checks;
                }
            }
        }
    }
    VERIFY(fclose(file) == 0);
    printf("ICU=%u.%u producer=%zu locales=%zu checks=%zu\n", version[0], version[1], from_producer, locales.size(), checks);
    return locales.size() == 1015 && checks == 164430 ? 0 : 1;
}
