#include <AK/Utf16String.h>
#include <LibUnicode/ICU.h>
#include <unicode/locid.h>
#include <unicode/unistr.h>

#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <vector>

using Units = std::vector<u16>;

static Utf16String make(Units const& input)
{
    static u16 const dummy = 0;
    auto* data = input.empty() ? &dummy : input.data();
    return Utf16String::from_utf16({ reinterpret_cast<char16_t const*>(data), input.size() });
}

static Units units(Utf16String const& s)
{
    Units out;
    auto view = s.utf16_view();
    for (size_t i = 0; i < view.length_in_code_units(); ++i)
        out.push_back(view.code_unit_at(i));
    return out;
}

static void print_units(Units const& s)
{
    for (auto c : s)
        std::fprintf(stderr, " %04x", c);
}

static size_t cases = 0;
static size_t failures = 0;
static bool sabotage = false;

static void check(Units const& input, Optional<Utf16View> const& locale = {})
{
    auto source = make(input);
    Optional<Unicode::LocaleData&> data;
    if (locale.has_value())
        data = Unicode::LocaleData::for_locale(*locale);
    for (int op = 0; op != 3; ++op) {
        auto old = Unicode::icu_string(source);
        // The original default-locale ASCII fast path is independent of ICU's default locale.
        if (op != 2 && source.has_ascii_storage() && !locale.has_value()) {
            auto ascii = op == 0 ? source.to_ascii_lowercase() : source.to_ascii_uppercase();
            old = Unicode::icu_string(ascii);
        } else if (op == 0) {
            data.has_value() ? old.toLower(data->locale()) : old.toLower();
        } else if (op == 1) {
            data.has_value() ? old.toUpper(data->locale()) : old.toUpper();
        } else {
            old.foldCase();
        }
        auto expected = units(Unicode::icu_string_to_utf16_string(old));
        auto actual = units(op == 0 ? source.to_lowercase(locale) : op == 1 ? source.to_uppercase(locale) : source.to_casefold());
        if (sabotage && cases == 0)
            expected.push_back(0xbeef);
        ++cases;
        if (actual != expected) {
            ++failures;
            if (failures <= 20) {
                std::fprintf(stderr, "mismatch op=%d input:", op);
                print_units(input);
                std::fprintf(stderr, " old:");
                print_units(expected);
                std::fprintf(stderr, " new:");
                print_units(actual);
                std::fputc('\n', stderr);
            }
        }
    }
}

int main(int argc, char** argv)
{
    sabotage = argc == 2 && std::strcmp(argv[1], "--negative") == 0;
    UErrorCode error = U_ZERO_ERROR;
    icu::Locale::setDefault(icu::Locale::getRoot(), error);
    if (U_FAILURE(error))
        return 2;
    for (unsigned cp = 0; cp <= 0x10ffff; ++cp) {
        if (cp >= 0xd800 && cp <= 0xdfff)
            continue;
        if (cp < 0x10000)
            check({ static_cast<u16>(cp) });
        else {
            unsigned v = cp - 0x10000;
            check({ static_cast<u16>(0xd800 + (v >> 10)), static_cast<u16>(0xdc00 + (v & 1023)) });
        }
    }
    std::vector<Units> samples {
        {}, { 'a', 'Z', 0, 'I' }, { 0xdf, ' ', 0xfb03 }, { 0x130 },
        { 0x39f, 0x3a3, ' ', 0x39f, 0x3a3, 0x391 },
        { 0x3ac, 0x3b9, ' ', 0x3ae }, { 'I', 0x307, ' ', 'I', 0x301 },
        { 'i', 0x307 }, { 0xd800 }, { 0xdc00 }, { 0xd800, 0xd800, 0xdc00, 0xdc00 },
        { 0x39f, 0x3a3, 0xd800, 0x391 }, { 'I', 0xd800, 0x307 },
        { 0xd801, 0xdc28, 0xdc00, 0xd801, 0xdc00 },
    };
    std::vector<Units> locales { {}, { 't', 'r' }, { 'a', 'z', '-', 'L', 'a', 't', 'n' }, { 'l', 't', '-', 'L', 'T' }, { 'e', 'l' }, { 'n', 'o', 't', '_', 'a', '_', 'l', 'o', 'c', 'a', 'l', 'e' }, { 0xd800 }, { 't', 'r', 0, 'x' } };
    for (auto const* default_name : { "", "tr", "lt", "el" }) {
        error = U_ZERO_ERROR;
        icu::Locale::setDefault(icu::Locale(default_name), error);
        if (U_FAILURE(error))
            return 2;
        for (auto const& sample : samples) {
            check(sample);
            for (auto const& name : locales) {
                auto locale = make(name);
                check(sample, locale.utf16_view());
            }
        }
    }
    std::printf("cases=%zu failures=%zu negative=%d\n", cases, failures, sabotage);
    return failures ? 1 : 0;
}
