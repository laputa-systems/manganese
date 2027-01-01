/* Differential test for grapheme and sentence boundaries in LibUnicode/Segmenter.cpp. */
#include <LibUnicode/Segmenter.h>
#include <unicode/locid.h>
#include <unicode/uchar.h>
#include <unicode/uversion.h>
#include <cstdio>
#include <cstdlib>
#include <fstream>
#include <sstream>
#include <string>
#include <vector>

using Unicode::Segmenter;
using Unicode::SegmenterGranularity;
using Inclusive = Segmenter::Inclusive;

static FILE* record;
static size_t cases;
static size_t checks;
static size_t failures;
static size_t rows;
static bool negative;
static bool injected;

static void write_value(size_t value)
{
    uint64_t fixed = value;
    if (fwrite(&fixed, sizeof(fixed), 1, record) != 1)
        abort();
}

static void check(bool value, char const* description)
{
    ++checks;
    if (!value) {
        ++failures;
        if (failures <= 10)
            fprintf(stderr, "check failed: %s case=%zu\n", description, cases);
    }
}

static void encode(uint32_t cp, std::vector<char16_t>& utf16, std::vector<uint8_t>& utf8)
{
    if (cp <= 0xffff)
        utf16.push_back(static_cast<char16_t>(cp));
    else {
        auto supplementary = cp - 0x10000;
        utf16.push_back(static_cast<char16_t>(0xd800 + (supplementary >> 10)));
        utf16.push_back(static_cast<char16_t>(0xdc00 + (supplementary & 1023)));
    }
    if (cp < 0x80)
        utf8.push_back(cp);
    else if (cp < 0x800) {
        utf8.push_back(0xc0 | (cp >> 6));
        utf8.push_back(0x80 | (cp & 63));
    } else if (cp < 0x10000) {
        utf8.push_back(0xe0 | (cp >> 12));
        utf8.push_back(0x80 | ((cp >> 6) & 63));
        utf8.push_back(0x80 | (cp & 63));
    } else {
        utf8.push_back(0xf0 | (cp >> 18));
        utf8.push_back(0x80 | ((cp >> 12) & 63));
        utf8.push_back(0x80 | ((cp >> 6) & 63));
        utf8.push_back(0x80 | (cp & 63));
    }
}

static void save_result(Segmenter& segmenter, Optional<size_t> result)
{
    write_value(result.has_value() ? result.value() : UINT64_MAX);
    write_value(segmenter.current_boundary());
    write_value(segmenter.is_current_boundary_word_like());
}

template<typename Text>
static void exercise(Text const& text, size_t length, std::vector<size_t> const* expected, SegmenterGranularity granularity = SegmenterGranularity::Grapheme, Optional<Utf16View> locale = {})
{
    ++cases;
    auto segmenter = locale.has_value() ? Segmenter::create(*locale, granularity) : Segmenter::create(granularity);
    segmenter->set_segmented_text(text);
    check(segmenter->current_boundary() == 0, "set resets current");
    if (length)
        check(segmenter->memory_size() >= length, "text accounted");
    std::vector<size_t> boundaries;
    segmenter->for_each_boundary(text, [&](size_t boundary) {
        check(segmenter->current_boundary() == boundary, "callback current");
        boundaries.push_back(boundary);
        return IterationDecision::Continue;
    });
    if (expected && length) {
        auto actual_expected = *expected;
        if (negative && !injected) {
            ++actual_expected.back();
            injected = true;
        }
        check(boundaries == actual_expected, "UCD boundaries");
    }
    write_value(boundaries.size());
    for (auto b : boundaries)
        write_value(b);
    write_value(segmenter->current_boundary());
    for (auto inclusive : { Inclusive::No, Inclusive::Yes }) {
        save_result(*segmenter, segmenter->previous_boundary(SIZE_MAX, inclusive));
        save_result(*segmenter, segmenter->next_boundary(SIZE_MAX, inclusive));
    }
    for (size_t i = 0; i <= length + 2; ++i) {
        for (auto inclusive : { Inclusive::No, Inclusive::Yes }) {
            save_result(*segmenter, segmenter->previous_boundary(i, inclusive));
            save_result(*segmenter, segmenter->next_boundary(i, inclusive));
        }
    }
    // An empty callback must not reset a previously set text. For nonempty
    // text, interruption leaves the iterator at the reported boundary.
    size_t callback_count = 0;
    segmenter->for_each_boundary(text, [&](size_t boundary) {
        ++callback_count;
        write_value(boundary);
        return IterationDecision::Break;
    });
    write_value(callback_count);
    write_value(segmenter->current_boundary());

    // Clone a populated iterator and advance once from its current boundary.
    // The donor's clone cannot perform arbitrary seeks before set_text because
    // it does not retain m_segmented_text; its forward fast path does work.
    if (length && boundaries.size() > 1) {
        segmenter->set_segmented_text(text);
        auto clone = segmenter->clone();
        write_value(clone->current_boundary());
        save_result(*clone, clone->next_boundary(0));
        save_result(*segmenter, segmenter->next_boundary(0));
        clone->set_segmented_text(text);
        save_result(*clone, clone->next_boundary(0, Inclusive::Yes));
        if (boundaries.size() > 2) {
            segmenter->set_segmented_text(text);
            (void)segmenter->next_boundary(0);
            auto advanced = segmenter->clone();
            write_value(advanced->current_boundary());
            save_result(*advanced, advanced->next_boundary(boundaries[1]));
            save_result(*segmenter, segmenter->next_boundary(boundaries[1]));
        }
    }
    segmenter->set_segmented_text(text);
    write_value(segmenter->current_boundary());
}

enum class UcdTokenKind {
    Boundary,
    Join,
    CodePoint,
};

struct UcdToken {
    UcdTokenKind kind;
    uint32_t code_point { 0 };
};

// The UCD test data is foreign text; convert it to typed tokens at the edge.
static UcdToken parse_ucd_token(std::string const& token)
{
    if (token == "÷")
        return { UcdTokenKind::Boundary };
    if (token == "×")
        return { UcdTokenKind::Join };
    size_t consumed = 0;
    auto cp = std::stoul(token, &consumed, 16);
    if (consumed != token.size() || cp > 0x10ffff || (cp >= 0xd800 && cp <= 0xdfff))
        abort();
    return { UcdTokenKind::CodePoint, static_cast<uint32_t>(cp) };
}

static Utf16View view(std::vector<char16_t> const& units)
{
    static char16_t dummy;
    return { units.empty() ? &dummy : units.data(), units.size() };
}

static String string(std::vector<uint8_t> const& bytes)
{
    return String::from_utf8_without_validation({ bytes.data(), bytes.size() });
}

static void sentences(std::string const& path)
{
    constexpr auto kind = SegmenterGranularity::Sentence;
    for (auto tag : {
             u"en", u"de", u"th",
             u"ar", u"el", u"el-GR",
             u"fr-u-ss-standard", u"de-u-ss-standard", u"en-u-ss-standard",
             u"el-u-ss-standard", u"en-US-u-ss-standard", u"en-GB-u-ca-gregory-ss-standard",
             u"en-u-ss-STANDARD", u"en-x-ss-standard", u"el-GR-u-ss-standard",
             u"xx-u-ss-standard", u"el-Latn-u-ss-standard", u"el-Grek-u-ss-standard",
             u"zh-Latn-u-ss-standard", u"en-Grek-u-ss-standard", u"en-Cyrl-u-ss-standard",
             u"en-US-u-ss-standard", u"en-Latn-u-ss-standard", u"en-US-posix-u-ss-standard",
             u"de-Cyrl-u-ss-standard", u"ru-Latn-u-ss-standard", u"ru-Cyrl-u-ss-standard",
             u"hi-Latn-u-ss-standard", u"ht-Latn-u-ss-standard", u"ht-Cyrl-u-ss-standard",
             u"und-u-ss-standard", u"und-ZZ-u-ss-standard", u"und-Latn-u-ss-standard",
             u"pa-PK-u-ss-standard", u"uz-AF-u-ss-standard", u"az-RU-u-ss-standard",
             u"kk-CN-u-ss-standard", u"sr-ME-u-ss-standard", u"zh-Hant-u-ss-standard",
             u"zh-Hans-u-ss-standard", u"yue-CN-u-ss-standard",
         }) {
        Utf16View locale { tag, std::char_traits<char16_t>::length(tag) };
        for (std::vector<char16_t> const& text : std::vector<std::vector<char16_t>> {
                 {}, { 0xd800, '!', ' ', 'A', 0xdc00 }, { 'A', '.', 0, 'B' }, { 0x391, ';', ' ', 0x392, '.' },
                 { 'A', 0x37e, ' ', 'B' }, { 'M', 'r', '.', ' ', 'A' }, { 'D', 'r', '.', ' ', 'A' },
                 { 'A', 13, 10, 'B', 0x2029, 'A', 0x85, 'C' }, { 0x5b57, 0x3002, 0x6587, 0x3002 },
                 { 'A', '.', ' ', 'M', '.', ' ', 'A' }, { 'A', '.', ' ', 'B' }, { 'A', '.', ' ' },
                 { 0x37e, ' ', 'B', '.', '\r', '\n', '\r' }, { ' ', ' ', 0x200e, 0x301 }, { 0x37e, '\n', ' ' },
                 { 'M', 'r', '.', ' ', 'D', 'r', '.', ' ', 'M', 'r', '.' }, { 'A', '!', 0x301, ' ', ')', 0x301, 'A' } }) {
            exercise(view(text), text.size(), nullptr, kind, locale);
        }
    }
    std::ifstream data(path);
    std::string line;
    size_t exceptions = 0;
    while (std::getline(data, line)) {
        std::istringstream row(line);
        std::string language;
        if (!(row >> language))
            abort();
        std::u16string tag(language.begin(), language.end());
        tag += u"-u-ss-standard";
        Utf16View locale { tag.data(), tag.size() };
        std::vector<char16_t> units;
        std::vector<uint8_t> bytes;
        uint32_t cp;
        while (row >> cp)
            encode(cp, units, bytes);
        if (units.empty() || !row.eof())
            abort();
        ++exceptions;
        std::vector<char16_t> prefix;
        for (char16_t unit : units) {
            prefix.push_back(unit);
            if (unit == '.' && prefix.size() < units.size()) {
                exercise(view(prefix), prefix.size(), nullptr, kind, locale);
                auto different = prefix;
                different.insert(different.end(), { ' ', 'Z', 'z', '.' });
                exercise(view(different), different.size(), nullptr, kind, locale);
            }
        }
        for (auto after : { "", " A.", "  A.", " A. M.", "\tA.", "\nA." }) {
            auto test = units;
            auto utf8 = bytes;
            for (char c : std::string(after))
                encode(c, test, utf8);
            exercise(view(test), test.size(), nullptr, kind, locale);
            exercise(string(utf8), utf8.size(), nullptr, kind, locale);
        }
    }
    check(data.eof() && exceptions == 873, "CLDR exceptions");
    int32_t count = 0;
    auto locales = icu::Locale::getAvailableLocales(count);
    check(count == 906, "ICU locale count");
    for (int32_t i = 0; i < count; ++i) {
        UErrorCode error = U_ZERO_ERROR;
        auto locale = locales[i];
        locale.setUnicodeKeywordValue("ss", "standard", error);
        auto name = locale.toLanguageTag<std::string>(error);
        if (U_FAILURE(error))
            abort();
        std::u16string tag(name.begin(), name.end());
        Utf16View language { tag.data(), tag.size() };
        std::vector<char16_t> text { 'M', 'r', '.', ' ', 'D', 'r', '.', ' ', 'A', ';', ' ', 'B', 0x37e, ' ', 'C' };
        exercise(view(text), text.size(), nullptr, kind, language);
    }
}

static void graphemes()
{
    check(rows == 766, "UCD row count");
    exercise(view({}), 0, nullptr);
    exercise(string({}), 0, nullptr);
    for (char16_t surrogate : { char16_t(0xd800), char16_t(0xdc00), char16_t(0xfffd) }) {
        for (char16_t other : { char16_t(0x0300), char16_t(0x0600), char16_t(0x200d), char16_t(0x0915), char16_t(0x094d), char16_t(0xd800), char16_t(0xdc00) }) {
            for (auto units : { std::vector<char16_t> { surrogate, other }, std::vector<char16_t> { other, surrogate }, std::vector<char16_t> { surrogate, 0x0300, other } })
                exercise(view(units), units.size(), nullptr);
        }
    }
    // Invalid UTF-8, including incomplete sequences and encoded surrogates.
    constexpr uint8_t alphabet[] = { 0, 0x61, 0x0d, 0xc2, 0xe0, 0xed, 0xf0, 0x80, 0xbf, 0xa0, 0xff, 0xf4, 0x90 };
    for (auto a : alphabet)
        for (auto b : alphabet)
            for (auto c : alphabet) {
                std::vector<uint8_t> bytes { a, b, c };
                exercise(string(bytes), bytes.size(), nullptr);
            }
    // Latin-1 storage is distinct from UTF-8 and UTF-16 storage.
    uint8_t latin[] = { 0xe9, 0, 0xff, 'x' };
    exercise(Utf16View::from_latin1({ latin, sizeof(latin) }, false), sizeof(latin), nullptr);
    std::vector<char16_t> other_text { 0x61, 0x301, 0x20, 0x5b57, 0x3002, 0x62 };
    for (auto granularity : { SegmenterGranularity::Word, SegmenterGranularity::Line, SegmenterGranularity::Sentence })
        exercise(view(other_text), other_text.size(), nullptr, granularity);
    auto ascii = Segmenter::create_for_ascii_grapheme(4);
    for (size_t i = 0; i != 7; ++i) {
        for (auto inclusive : { Inclusive::No, Inclusive::Yes }) {
            save_result(*ascii, ascii->previous_boundary(i, inclusive));
            save_result(*ascii, ascii->next_boundary(i, inclusive));
        }
    }
    auto s = Segmenter::create(SegmenterGranularity::Grapheme);
    char16_t text[] = { 0x61, 0x0300, 0x62 };
    s->set_segmented_text(Utf16View(text, 3));
    (void)s->next_boundary(0);
    auto before = s->current_boundary();
    size_t calls = 0;
    s->for_each_boundary(Utf16View {}, [&](size_t) { ++calls; return IterationDecision::Continue; });
    check(calls == 0 && s->current_boundary() == before, "empty callback preserves state");
    write_value(s->current_boundary());
    // Change storage representations and text lengths on one live iterator.
    std::vector<uint8_t> bytes { 0xf0, 0x9f, 0x98, 0x80, 0x61 };
    s->set_segmented_text(string(bytes));
    save_result(*s, s->next_boundary(1, Inclusive::Yes));
    s->set_segmented_text(Utf16View(text, 3));
    save_result(*s, s->next_boundary(1, Inclusive::Yes));
    s->set_segmented_text(Utf16View {});
    save_result(*s, s->next_boundary(3, Inclusive::Yes));
    s->set_segmented_text(string(bytes));
    save_result(*s, s->previous_boundary(SIZE_MAX, Inclusive::No));
    // Callbacks may move the iterator or replace the text before returning.
    char16_t simple[] = { 'a', 'b', 'c' };
    char16_t replacement[] = { 'x', 'y' };
    unsigned calls_with_seek = 0;
    s->for_each_boundary(Utf16View(simple, 3), [&](size_t boundary) {
        write_value(boundary);
        if (calls_with_seek++ == 0)
            (void)s->next_boundary(0);
        return IterationDecision::Continue;
    });
    write_value(calls_with_seek);
    unsigned calls_with_set = 0;
    s->for_each_boundary(Utf16View(simple, 3), [&](size_t boundary) {
        write_value(boundary);
        if (calls_with_set++ == 0)
            s->set_segmented_text(Utf16View(replacement, 2));
        return IterationDecision::Continue;
    });
    write_value(calls_with_set);
    check(calls_with_seek == 3 && calls_with_set == 3, "callback state changes");
    unsigned calls_with_preceding_start = 0;
    s->for_each_boundary(Utf16View(simple, 3), [&](size_t boundary) {
        write_value(boundary);
        if (calls_with_preceding_start++ == 0)
            (void)s->previous_boundary(0);
        return IterationDecision::Continue;
    });
    write_value(calls_with_preceding_start);
    std::vector<char16_t> dense;
    for (size_t i = 0; i < 8192; ++i)
        dense.insert(dense.end(), { 0xd83c, 0xdf0d, 0x0301, 'x' });
    s->set_segmented_text(view(dense));
    size_t offset = 0;
    for (size_t i = 0; i < 16384; ++i) {
        auto boundary = s->next_boundary(offset);
        offset += i % 2 == 0 ? 3 : 1;
        check(boundary.has_value() && *boundary == offset && s->current_boundary() == offset, "dense forward");
    }
    check(!s->next_boundary(offset).has_value(), "dense end");
    for (size_t i = 0; i < 16384; ++i) {
        auto boundary = s->previous_boundary(offset);
        offset -= i % 2 == 0 ? 1 : 3;
        check(boundary.has_value() && *boundary == offset && s->current_boundary() == offset, "dense reverse");
    }
    check(!s->previous_boundary(offset).has_value(), "dense start");

    // A long sparse-boundary input also exercises retained memory accounting.
    std::vector<char16_t> long_text(32768, 0x0300);
    long_text[0] = 0x61;
    s->set_segmented_text(view(long_text));
    check(s->memory_size() >= long_text.size() * sizeof(char16_t), "long text accounted");
    save_result(*s, s->next_boundary(0));
    auto long_clone = s->clone();
    check(long_clone->memory_size() > 0, "clone accounted");
    long_clone->set_segmented_text(Utf16View {});
    save_result(*long_clone, long_clone->next_boundary(0, Inclusive::Yes));
}

int main(int argc, char** argv)
{
    bool sentence = argc >= 5 && std::string(argv[3]) == "--sentences";
    int args = sentence ? 5 : 3;
    if (argc != args && argc != args + 1)
        return 2;
    UVersionInfo version {};
    u_getVersion(version);
    if (version[0] != 78 || version[1] != 3)
        return 2;
    negative = argc == args + 1 && std::string(argv[args]) == "--negative";
    if (argc != args && !negative)
        return 2;
    record = fopen(argv[2], "wbx");
    if (!record)
        return 2;
    std::ifstream input(argv[1]);
    if (!input)
        return 2;
    std::string line;
    while (std::getline(input, line)) {
        line = line.substr(0, line.find('#'));
        std::istringstream stream(line);
        std::vector<char16_t> units;
        std::vector<uint8_t> bytes;
        std::vector<size_t> unit_boundaries;
        std::vector<size_t> byte_boundaries;
        std::string token;
        while (stream >> token) {
            auto parsed = parse_ucd_token(token);
            switch (parsed.kind) {
            case UcdTokenKind::Boundary:
                unit_boundaries.push_back(units.size());
                byte_boundaries.push_back(bytes.size());
                break;
            case UcdTokenKind::Join:
                break;
            case UcdTokenKind::CodePoint:
                encode(parsed.code_point, units, bytes);
                break;
            }
        }
        if (units.empty())
            continue;
        ++rows;
        if (sentence) {
            exercise(view(units), units.size(), &unit_boundaries, SegmenterGranularity::Sentence);
            exercise(string(bytes), bytes.size(), &byte_boundaries, SegmenterGranularity::Sentence);
            continue;
        }
        exercise(view(units), units.size(), &unit_boundaries);
        exercise(string(bytes), bytes.size(), &byte_boundaries);
        // Exercise the locale-data lookup and locale-sensitive donor provider.
        for (auto locale : { u"en", u"th", u"hi", u"ja", u"zh", u"ar", u"my", u"km" }) {
            auto locale_length = std::char_traits<char16_t>::length(locale);
            auto local = Segmenter::create(Utf16View(locale, locale_length), SegmenterGranularity::Grapheme);
            std::vector<size_t> found;
            local->for_each_boundary(view(units), [&](size_t boundary) {
                found.push_back(boundary);
                return IterationDecision::Continue;
            });
            check(found == unit_boundaries, "locale UCD boundaries");
            write_value(found.size());
            for (auto boundary : found)
                write_value(boundary);
        }
    }
    if (sentence) {
        check(rows == 512, "sentence row count");
        sentences(argv[4]);
    } else {
        graphemes();
    }
    if (fclose(record))
        return 2;
    printf("ICU=%u.%u rows=%zu cases=%zu checks=%zu failures=%zu negative=%d\n", version[0], version[1], rows, cases, checks, failures, negative);
    return failures ? 1 : 0;
}
