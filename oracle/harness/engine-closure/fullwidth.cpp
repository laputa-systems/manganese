#include <LibUnicode/FullwidthMapping.h>
#include <LibUnicode/Segmenter.h>
#include <LibUnicode/TextMapping.h>
#include <unicode/uversion.h>
#include <array>
#include <cstdio>
#include <fstream>
#include <sstream>
#include <string>
#include <vector>

extern "C" void donor_apply(u16 const*, size_t, UnicodeTextMappingOutput);
extern "C" void candidate_apply(u16 const*, size_t, UnicodeTextMappingOutput);

namespace Unicode {
FullwidthMappingResult donor_mapping(Utf16String const&);
FullwidthMappingResult candidate_mapping(Utf16String const&);
}

using Units = std::vector<u16>;
using Edit = std::array<size_t, 4>;

struct Mapping {
    Units text;
    std::vector<Edit> edits;
    size_t allocations { 0 };
};

static Mapping apply(void (*map)(u16 const*, size_t, UnicodeTextMappingOutput), Units const& input)
{
    Mapping result;
    u16 empty = 0;
    UnicodeTextMappingOutput output {
        &result,
        [](void* context, size_t length) {
            auto& result = *static_cast<Mapping*>(context);
            ++result.allocations;
            result.text.resize(length);
            return result.text.data();
        },
        [](void* context, size_t start, size_t length, size_t mapped_start, size_t mapped_length) {
            static_cast<Mapping*>(context)->edits.push_back({ start, length, mapped_start, mapped_length });
        },
    };
    map(input.empty() ? &empty : input.data(), input.size(), output);
    return result;
}

static void check_wrapper(Units const& input)
{
    auto source = Utf16String::from_utf16({ reinterpret_cast<char16_t const*>(input.data()), input.size() });
    auto expected = apply(donor_apply, input);
    for (auto map : { Unicode::donor_mapping, Unicode::candidate_mapping }) {
        auto result = map(source);
        auto text = result.text.utf16_view();
        VERIFY(text.length_in_code_units() == expected.text.size());
        for (size_t i = 0; i < expected.text.size(); ++i)
            VERIFY(text.code_unit_at(i) == expected.text[i]);
        VERIFY(result.edits.size() == expected.edits.size());
        for (size_t i = 0; i < expected.edits.size(); ++i) {
            auto const& edit = result.edits[i];
            Edit actual { edit.source_start, edit.source_length, edit.destination_start, edit.destination_length };
            VERIFY(actual == expected.edits[i]);
        }
    }
}

static void known(Units const& input, Units const& text, std::vector<Edit> const& edits = {})
{
    for (auto map : { donor_apply, candidate_apply }) {
        auto result = apply(map, input);
        VERIFY(result.text == text && result.edits == edits && result.allocations == 1);
    }
}

static void encode(Units& units, unsigned cp)
{
    VERIFY(cp <= 0x10ffff);
    if (cp <= 0xffff) {
        units.push_back(cp);
    } else {
        cp -= 0x10000;
        units.push_back(0xd800 + (cp >> 10));
        units.push_back(0xdc00 + (cp & 1023));
    }
}

int main(int argc, char** argv)
{
    if (argc < 2 || argc > 3)
        return 2;
    std::string mode = argc == 3 ? argv[2] : "";
    if (!mode.empty() && mode != "--negative-text" && mode != "--negative-edit")
        return 2;

    size_t total = 0, text_diffs = 0, edit_diffs = 0, allocation_diffs = 0;
    bool injected = false;
    auto check = [&](Units const& input) {
        auto original = apply(donor_apply, input);
        auto replacement = apply(candidate_apply, input);
        if (!injected && mode == "--negative-text" && input == Units { 0x41 }) {
            replacement.text.at(0) = 0;
            injected = true;
        }
        if (!injected && mode == "--negative-edit" && !replacement.edits.empty()) {
            ++replacement.edits[0][2];
            injected = true;
        }
        ++total;
        text_diffs += original.text != replacement.text;
        edit_diffs += original.edits != replacement.edits;
        allocation_diffs += original.allocations != 1 || replacement.allocations != 1;
        if (original.text != replacement.text || original.edits != replacement.edits) {
            fprintf(stderr, "mapping difference at %zu:", total);
            for (auto unit : input)
                fprintf(stderr, " %04X", unit);
            fprintf(stderr, "\n");
        }
    };

    for (unsigned cp = 0; cp <= 0x10ffff; ++cp) {
        Units input;
        encode(input, cp);
        check(input);
    }
    for (u16 first = 0xff61; first <= 0xff9f; ++first) {
        for (u16 voice = 0xff9e; voice <= 0xff9f; ++voice) {
            check({ first, voice });
            check({ 0x41, first, voice, 0x42, 0xff76, 0xff9e });
            check({ 0xff76, 0xff9e, 0, first, voice, 0 });
            check({ 0xd800, first, voice, 0xdc00 });
        }
    }
    for (unsigned first = 0xff00; first <= 0xffff; ++first) {
        for (unsigned second = 0xff00; second <= 0xffff; ++second)
            check({ static_cast<u16>(first), static_cast<u16>(second) });
    }

    known({ 0x41 }, { 0xff21 });
    known({ 0xff76, 0xff9e }, { 0x30ac }, { { 0, 2, 0, 1 } });
    known({ 0x41, 0xff76, 0xff9e, 0x42 }, { 0xff21, 0x30ac, 0xff22 }, { { 1, 2, 1, 1 } });
    known({ 0xff9e }, { 0x3099 });
    known({ 0xff21 }, { 0xff21 });
    known({ 0x2985, 0x2986 }, { 0x2985, 0x2986 });
    known({ 0xffa1 }, { 0x1100 });
    known({ 0xaf }, { 0xffe3 });
    known({ 0xff76, 0x301, 0xff9e }, { 0x30ab, 0x301, 0x3099 });
    auto empty = Unicode::candidate_mapping(Utf16String {});
    VERIFY(empty.text.is_empty() && empty.edits.is_empty());
    for (auto const& input : std::vector<Units> { { 0x41 }, { 0xe9 }, { 0, 0x41, 0 },
             { 0xff76, 0xff9e }, { 0x41, 0xff76, 0xff9e, 0x42 }, { 0xd800, 0xff76, 0xff9e, 0xdc00 } })
        check_wrapper(input);

    std::ifstream file(argv[1]);
    if (!file)
        return 2;
    size_t rows = 0, boundaries = 0;
    std::string line;
    while (std::getline(file, line)) {
        std::istringstream stream(line.substr(0, line.find('#')));
        std::string token;
        Units input;
        std::vector<size_t> expected;
        while (stream >> token) {
            if (token == "÷")
                expected.push_back(input.size());
            else if (token != "×")
                encode(input, std::stoul(token, nullptr, 16));
        }
        if (input.empty())
            continue;
        VERIFY(expected.size() >= 2 && expected.front() == 0 && expected.back() == input.size());
        auto segmenter = Unicode::Segmenter::create(Unicode::SegmenterGranularity::Grapheme);
        segmenter->set_segmented_text(Utf16View { reinterpret_cast<char16_t const*>(input.data()), input.size() });
        for (size_t i = 1; i < expected.size(); ++i) {
            VERIFY(segmenter->next_boundary(expected[i - 1]) == expected[i]);
            ++boundaries;
        }
        ++rows;
        check(input);
        input.insert(input.begin(), { 0xff76, 0xff9e, 0 });
        input.insert(input.end(), { 0xff76, 0xff9e });
        check(input);
    }
    for (auto const& input : std::vector<Units> { {}, { 0 }, { 0, 0x41, 0 }, { 0xff76, 0xff9e },
             { 0x41, 0xff76, 0xff9e, 0x42, 0xff8a, 0xff9f }, { 0xff76, 0x301, 0xff9e },
             { 0xd800, 0xff76, 0xff9e, 0xdc00 }, { 0xff76, 0xff9e, 0xff9e }, { 0xff76, 0xfe0f, 0xff9e },
             { 0xffa1, 0xffc2 }, { 0x41, 0x301 }, { 0xd800, 0xdc00 }, { 0xd800, 0xd800, 0xdc00, 0xdc00 } })
        check(input);

    VERIFY(file.eof() && rows == 766 && boundaries == 1391 && total == 1181697);
    VERIFY(injected == !mode.empty());
    printf("ICU=%s cases=%zu rows=%zu boundaries=%zu text=%zu edits=%zu allocations=%zu injected=%d\n",
        U_ICU_VERSION, total, rows, boundaries, text_diffs, edit_diffs, allocation_diffs, injected);
    return text_diffs || edit_diffs || allocation_diffs ? 1 : 0;
}
