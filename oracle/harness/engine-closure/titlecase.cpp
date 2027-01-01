#include <AK/String.h>
#include <AK/StringUtils.h>
#include <AK/Utf16String.h>
#include <LibUnicode/ICU.h>
#include <unicode/bytestream.h>
#include <unicode/casemap.h>
#include <unicode/locid.h>
#include <unicode/stringoptions.h>

#include <cstdio>
#include <cstring>
#include <string>
#include <vector>

static size_t count;
static size_t failures;
static bool negative;

static StringView view(std::string const& s)
{
    return { s.data(), s.size() };
}

static void bytes(std::string const& s)
{
    for (unsigned char b : s)
        std::printf("%02x", b);
}

static void units(Utf16String const& s)
{
    for (size_t i = 0; i < s.length_in_code_units(); ++i)
        std::printf("%04x", s.code_unit_at(i));
}

static std::string scalar(unsigned cp)
{
    std::string s;
    if (cp < 0x80) {
        s += static_cast<char>(cp);
    } else if (cp < 0x800) {
        s += static_cast<char>(0xc0 | (cp >> 6));
        s += static_cast<char>(0x80 | (cp & 63));
    } else if (cp < 0x10000) {
        s += static_cast<char>(0xe0 | (cp >> 12));
        s += static_cast<char>(0x80 | ((cp >> 6) & 63));
        s += static_cast<char>(0x80 | (cp & 63));
    } else {
        s += static_cast<char>(0xf0 | (cp >> 18));
        s += static_cast<char>(0x80 | ((cp >> 12) & 63));
        s += static_cast<char>(0x80 | ((cp >> 6) & 63));
        s += static_cast<char>(0x80 | (cp & 63));
    }
    return s;
}

static void check(std::string const& input, std::string const* tag = nullptr)
{
    auto text = String::from_utf8_without_validation(view(input).bytes());
    auto wide = Utf16String::from_wtf8_with_replacement_character(view(input));
    Utf16String name;
    Optional<StringView> locale;
    Optional<Utf16View> wide_locale;
    Optional<Unicode::LocaleData&> data;
    if (tag) {
        locale = view(*tag);
        name = Utf16String::from_utf8(*locale);
        wide_locale = name.utf16_view();
        data = Unicode::LocaleData::for_locale(*wide_locale);
    }
    for (bool preserve : { false, true }) {
        auto action = preserve ? AK::TrailingCodePointTransformation::PreserveExisting : AK::TrailingCodePointTransformation::Lowercase;
        u32 options = preserve ? U_TITLECASE_NO_LOWERCASE : 0;
        std::string expected;
        icu::StringByteSink<std::string> sink(&expected);
        UErrorCode status = U_ZERO_ERROR;
        icu::CaseMap::utf8ToTitle(tag ? tag->c_str() : nullptr, options, nullptr, Unicode::icu_string_piece(view(input)), sink, nullptr, status);
        auto result = text.to_titlecase(locale, action);
        if (negative && count == 0)
            expected.push_back('x');
        ++count;
        if (result.is_error() != !!U_FAILURE(status) || (!result.is_error() && result.value().bytes_as_string_view() != view(expected))) {
            if (++failures <= 12) {
                std::printf("utf8 %s %d input ", tag ? tag->c_str() : "(default)", preserve);
                bytes(input);
                std::printf(" want ");
                bytes(expected);
                std::printf(" got ");
                if (!result.is_error()) {
                    auto output = result.value().bytes_as_string_view();
                    bytes({ output.characters_without_null_termination(), output.length() });
                }
                std::puts("");
            }
        }
        auto original = Unicode::icu_string(wide);
        original.toTitle(nullptr, data.has_value() ? data->locale() : icu::Locale::getDefault(), options);
        auto expected_units = Unicode::icu_string_to_utf16_string(original);
        auto actual = wide.to_titlecase(wide_locale, action);
        ++count;
        if (actual != expected_units && ++failures <= 12) {
            std::printf("utf16 %s %d input ", tag ? tag->c_str() : "(default)", preserve);
            units(wide);
            std::printf(" want ");
            units(expected_units);
            std::printf(" got ");
            units(actual);
            std::puts("");
        }
    }
}

int main(int argc, char** argv)
{
    negative = argc == 2 && std::strcmp(argv[1], "--negative") == 0;
    if (argc != 1 && !negative)
        return 2;
    std::vector<std::string> samples {
        "", "a", "i", "ij", "IJZER", "ijsSEL aa-nl IJ", "íj", "íj́AB", "íj́ES", "iJ́ ij́", "ḭj", "ij\u0300ABC",
        "iİıI", "i\u0307ST", "I\u0307ST", "j\u0307\u0301VAR", "L'été", "DON'T rock'n'ROLL", "aBC 123abc 1iJ",
        "Ἄλφα ΣΟΣ", "ΑΪ ΙΣΟΥΣ", "ǳABC ǆD", "ßa ßÉ K ﬄ ĳSVOGEL", "ﬃFI", "ևԵՎ", "AΣΣA ΣΣ", "אבגד abc",
        "nǰΣ", "ဦးမြင့်အောင်ကနေကောင်းလား", "ไทยภาษาabc", "🐳abc x🕊Y", "foo.bar@Example.test", "₂ϐ ⓐa", "˹aB ˹ijS ˹ıjΣ ˹I\u0307aB", "i\u200Dj", "i\u00ADj", "´ijZ", "𐐨ßẞΣσ",
        "\u0301abc", "a\u0301bc", "a\u00adb", "a\r\nb", "\u200Dfoo", "\u0345abc", "aⒷABC",
        std::string("a\0b", 3), "\xed\xa0\x80" "abc", "a\xed\xbf\xbf" "b", "\xff" "abc", "hi\xc0\x80" "A",
    };
    std::vector<std::string> locales {
        "", "und", "en", "nl", "nl-BE", "nld", "dut", "tr", "tur", "tr-TR", "lt", "lit", "az", "az-Latn", "el", "ell", "hy",
        "hy-arevmda", "nl-u-kn", "tr-u-ca-gregory", "lt-u-co-emoji", "az-u-nu-latn", "az-x-foo", "tr-Latn", "tr-TR-u-kn", "de", "ja", "zh", "th", "not_a_locale", "tr@foo=bar", "tr_x", std::string("tr\0x", 4),
    };
    for (auto* default_locale : { "", "tr", "az", "lt", "nl", "el", "hy", "en_US" }) {
        UErrorCode status = U_ZERO_ERROR;
        icu::Locale::setDefault(icu::Locale(default_locale), status);
        if (U_FAILURE(status))
            return 2;
        for (auto const& sample : samples) {
            check(sample);
            for (auto const& locale : locales)
                check(sample, &locale);
        }
    }
    for (std::string locale : { "nl", "tr", "az", "lt", "und" }) {
        for (std::string first : { "i", "I", "í", "Í", "ı", "İ", "j", "J", "í" }) {
            for (std::string accent : { "", "\u0301", "\u0307", "\u0300", "\u0301\u0301", "\u034f", "\u0323", "\u0303", "\u20dd", "\u0323\u0307" }) {
                for (std::string tail : { "j", "J", "j́", "j́́", "j́\u0300", "j\u034f", "j\u20dd", "j\u0323", "\u0307", "Σ" })
                    check(first + accent + tail + "Σa", &locale);
            }
        }
    }
    std::string block;
    size_t scalar_count = 0;
    for (unsigned cp = 0; cp <= 0x10ffff; ++cp) {
        if (cp >= 0xd800 && cp <= 0xdfff)
            continue;
        block.append(scalar(cp));
        block.append("aB ");
        ++scalar_count;
        if (scalar_count % 128 == 0) {
            check(block);
            block.clear();
        }
    }
    if (!block.empty() || scalar_count != 1112064)
        return 2;
    for (unsigned cp = 0xd800; cp <= 0xdfff; ++cp) {
        check("aB" + scalar(cp) + "Ij");
        check(scalar(cp) + "ß");
    }
    std::printf("cases=%zu failures=%zu negative=%d\n", count, failures, negative);
    return failures ? 1 : 0;
}
