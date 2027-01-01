#include <AK/String.h>
#include <AK/StringBuilder.h>
#include <LibUnicode/ICU.h>
#include <unicode/bytestream.h>
#include <unicode/casemap.h>
#include <unicode/locid.h>

#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <string>
#include <vector>

static size_t cases = 0;
static size_t failures = 0;
static bool negative = false;
static size_t search_cases = 0;
static size_t search_failures = 0;
static FILE* records;

static StringView view(std::string const& s)
{
    return { s.data(), s.size() };
}

static std::string bytes(StringView s)
{
    return { s.characters_without_null_termination(), s.length() };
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

static void hex(std::string const& s)
{
    for (unsigned char b : s)
        std::fprintf(stderr, "%02x", b);
}

static void check(std::string const& input, std::string const* locale = nullptr)
{
    auto source = String::from_utf8_without_validation(view(input).bytes());
    Optional<StringView> locale_view;
    if (locale)
        locale_view = view(*locale);
    for (int op = 0; op < 3; ++op) {
        StringBuilder builder;
        icu::StringByteSink sink { &builder };
        UErrorCode status = U_ZERO_ERROR;
        char const* name = locale ? locale->c_str() : nullptr;
        if (op == 0)
            icu::CaseMap::utf8ToLower(name, 0, Unicode::icu_string_piece(view(input)), sink, nullptr, status);
        else if (op == 1)
            icu::CaseMap::utf8ToUpper(name, 0, Unicode::icu_string_piece(view(input)), sink, nullptr, status);
        else
            icu::CaseMap::utf8Fold(0, Unicode::icu_string_piece(view(input)), sink, nullptr, status);
        auto expected = bytes(builder.string_view());
        auto result = op == 0 ? source.to_lowercase(locale_view) : op == 1 ? source.to_uppercase(locale_view) : source.to_casefold();
        bool result_error = result.is_error();
        auto actual = result_error ? std::string {} : bytes(result.value().bytes_as_string_view());
        if (negative && cases == 0)
            expected += 'X';
        ++cases;
        if (result_error != U_FAILURE(status) || (!result_error && actual != expected)) {
            ++failures;
            if (failures <= 25) {
                std::fprintf(stderr, "mismatch op=%d locale=", op);
                if (locale) hex(*locale); else std::fprintf(stderr, "(default)");
                std::fprintf(stderr, " input="); hex(input);
                std::fprintf(stderr, " old="); hex(expected);
                std::fprintf(stderr, " new="); hex(actual);
                std::fprintf(stderr, " errors=%d/%d\n", U_FAILURE(status), result_error);
            }
        }
        unsigned char length[8];
        auto n = actual.size();
        for (int i = 0; i < 8; ++i)
            length[i] = static_cast<unsigned char>((n >> (i * 8)) & 255);
        if (std::fwrite(length, 1, sizeof(length), records) != sizeof(length)
            || std::fwrite(actual.data(), 1, actual.size(), records) != actual.size())
            std::abort();
    }
}

static std::string fold_reference(std::string const& input)
{
    StringBuilder builder;
    icu::StringByteSink sink { &builder };
    UErrorCode status = U_ZERO_ERROR;
    icu::CaseMap::utf8Fold(0, Unicode::icu_string_piece(view(input)), sink, nullptr, status);
    if (U_FAILURE(status))
        std::abort();
    return bytes(builder.string_view());
}

static void check_search(std::string const& haystack, std::string const& needle)
{
    auto left = String::from_utf8_without_validation(view(haystack).bytes());
    auto right = String::from_utf8_without_validation(view(needle).bytes());
    ++search_cases;
    if (left.equals_ignoring_case(right) != (fold_reference(haystack) == fold_reference(needle)))
        ++search_failures;
    for (size_t start = 0; start <= haystack.size(); ++start) {
        auto actual = left.find_byte_offset_ignoring_case(view(needle), start);
        auto expected = std::string::npos;
        if (start < haystack.size())
            expected = fold_reference(haystack.substr(start)).find(fold_reference(needle));
        ++search_cases;
        if (actual.has_value() != (expected != std::string::npos)
            || (actual.has_value() && actual.value() != start + expected))
            ++search_failures;
    }
}

int main(int argc, char** argv)
{
    if (argc < 2 || argc > 3)
        return 2;
    negative = argc == 3 && std::strcmp(argv[2], "--negative") == 0;
    if (argc == 3 && !negative)
        return 2;
    records = std::fopen(argv[1], "wbx");
    if (!records)
        return 2;
    UErrorCode status = U_ZERO_ERROR;
    icu::Locale::setDefault(icu::Locale::getRoot(), status);
    if (U_FAILURE(status))
        return 2;
    // ICU 78.3 only tailors the raw ID after a language boundary.
    auto source = String::from_utf8_without_validation("I"sv.bytes());
    auto keyword = source.to_lowercase("tr@foo=bar"sv);
    auto region = source.to_lowercase("tr_TR@foo=bar"sv);
    if (keyword.is_error() || keyword.value().bytes_as_string_view() != "i"sv
        || region.is_error() || region.value().bytes_as_string_view() != "\xc4\xb1"sv) {
        std::fprintf(stderr, "raw ICU locale-ID casing differs\n");
        return 1;
    }
    // Include surrogate encodings: ICU's UTF-8 interface treats them as
    // malformed bytes rather than UTF-16 scalar values.
    for (unsigned cp = 0; cp <= 0x10ffff; ++cp)
        check(scalar(cp));
    std::vector<std::string> samples {
        {}, std::string("aZ\0I", 4), "I", "i", "Stra\xc3\x9f" "e", "\xef\xac\x83",
        "\xce\x9f\xce\xa3 \xce\x9f\xce\xa3\xce\x91", "\xce\xac\xce\xb9 \xce\xae",
        "I\xcc\x87 I\xcc\x81", "i\xcc\x87", "\xc4\xb0", "\xef\xbb\xbfI",
        "\xd6\x87", "\xef\xac\x93", "ijssel",
        std::string("\xed\xa0\x80\xed\xb0\x80", 6), std::string("I\xff\xcc\x87", 4),
        std::string("\xce\x9f\xce\xa3\xff\xce\x91", 7),
        std::string("\xc0\xaf\xf5\x80\x80\x80\xe1\x80", 8),
    };
    std::vector<std::string> locales {
        "", "tr", "TR", "tr_TR", "tr-TR", "az-Latn", "lt-LT", "el", "el_GR",
        "not_a_locale", "trouble", "tr@foo=bar", "tr-x", "invalid_!", std::string("tr\0x", 4),
        "tur", "AZE_AZ", "lit-LT", "ell_GR", "el@calendar=gregorian", "TR@x", "tr_@x",
        "x-tr", "en-u-tr", "tr--bad", "lithuanian", "hy", "hye_AM", "nl", "nld_NL", std::string("\xff", 1),
    };
    for (auto const* default_name : { "", "tr", "az", "lt", "el", "hy", "en_US" }) {
        status = U_ZERO_ERROR;
        icu::Locale::setDefault(icu::Locale(default_name), status);
        if (U_FAILURE(status))
            return 2;
        for (auto const& sample : samples) {
            check(sample);
            for (auto const& locale : locales)
                check(sample, &locale);
        }
    }
    // Every possible byte and byte pair, including truncated and malformed UTF-8.
    for (unsigned a = 0; a < 256; ++a) {
        check(std::string(1, static_cast<char>(a)));
        for (unsigned b = 0; b < 256; ++b) {
            std::string input { static_cast<char>(a), static_cast<char>(b) };
            check(input);
        }
    }
    // Deterministic binary mixtures probe malformed bytes as casing context boundaries.
    unsigned state = 0x12345678;
    for (int i = 0; i < 10000; ++i) {
        std::string input = (i & 1) ? "\xce\x9f\xce\xa3" : "I";
        for (int j = 0; j < 8; ++j) {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            input += static_cast<char>(state);
        }
        input += (i & 1) ? "\xce\x91" : "\xcc\x87";
        auto const& locale = locales[static_cast<size_t>(i) % locales.size()];
        check(input, &locale);
    }
    for (auto const& haystack : samples) {
        for (auto const& needle : samples)
            check_search(haystack, needle);
    }
    if (std::fclose(records) != 0)
        return 2;
    std::printf("cases=%zu failures=%zu negative=%d search_cases=%zu search_failures=%zu\n", cases, failures, negative, search_cases, search_failures);
    return failures || search_failures ? 1 : 0;
}
