// Compare the overlay's actual LibUnicode boundary with pinned ICU4C and the
// Unicode NormalizationTest vectors. Build once against each implementation;
// compare the output files byte-for-byte. No browser or donor is modified.
#include <LibUnicode/Normalize.h>
#include <LibUnicode/TextMapping.h>

#include <cassert>
#include <cstdint>
#include <fstream>
#include <iostream>
#include <sstream>
#include <string>
#include <vector>

using Units = std::vector<u16>;

struct Sink {
    Units units { 0xdead };
    size_t allocations { 0 };
};

static UnicodeTextMappingOutput output_for(Sink& sink)
{
    return { &sink, [](void* context, size_t count) -> u16* {
                auto& sink = *static_cast<Sink*>(context);
                ++sink.allocations;
                sink.units.resize(count);
                return sink.units.data();
            },
        nullptr };
}

static Units units_of(Utf16View view)
{
    Units result;
    for (size_t i = 0; i < view.length_in_code_units(); ++i)
        result.push_back(view.code_unit_at(i));
    return result;
}

static void check(Units const& input, Units const& expected, u8 form, std::ofstream& record, bool utf8)
{
    static u16 const dummy = 0;
    auto* data = input.empty() ? &dummy : input.data();
    auto kind = static_cast<Unicode::NormalizationForm>(form);
    auto view = Utf16View { reinterpret_cast<char16_t const*>(data), input.size() };
    auto normalized = Unicode::normalize(view, kind);
    assert(units_of(normalized.utf16_view()) == expected);

    Sink exact;
    assert(unicode_normalize(data, input.size(), form, expected.size(), output_for(exact)));
    assert(exact.allocations == 1 && exact.units == expected);
    if (!expected.empty()) {
        Sink short_output;
        assert(!unicode_normalize(data, input.size(), form, expected.size() - 1, output_for(short_output)));
        assert(short_output.allocations == 0 && short_output.units == Units { 0xdead });
    }
    if (utf8) {
        auto source = MUST(view.to_utf8());
        auto result = Unicode::normalize(source.bytes_as_string_view(), kind);
        auto back = Utf16String::from_utf8(result.bytes_as_string_view());
        assert(units_of(back.utf16_view()) == expected);
    }
    uint64_t count = exact.units.size();
    record.write(reinterpret_cast<char const*>(&count), sizeof(count));
    record.write(reinterpret_cast<char const*>(exact.units.data()), exact.units.size() * sizeof(u16));
    assert(record.good());
}

static Units parse_column(std::string const& column)
{
    Units result;
    std::istringstream codes(column);
    unsigned value;
    while (codes >> std::hex >> value) {
        assert(value <= 0x10ffff && !(value >= 0xd800 && value <= 0xdfff));
        if (value < 0x10000) {
            result.push_back(value);
        } else {
            value -= 0x10000;
            result.push_back(0xd800 + (value >> 10));
            result.push_back(0xdc00 + (value & 0x3ff));
        }
    }
    return result;
}

int main(int argc, char** argv)
{
    assert(argc == 3);
    std::ifstream vectors(argv[1]);
    std::ofstream record(argv[2], std::ios::binary);
    assert(vectors && record);
    size_t rows = 0;
    std::string line;
    while (std::getline(vectors, line)) {
        if (auto comment = line.find('#'); comment != std::string::npos)
            line.erase(comment);
        if (line.find(';') == std::string::npos || line[0] == '@')
            continue;
        std::vector<Units> columns;
        std::istringstream fields(line);
        std::string column;
        while (std::getline(fields, column, ';') && columns.size() < 5)
            columns.push_back(parse_column(column));
        assert(columns.size() == 5);
        for (size_t i = 0; i < 5; ++i) {
            check(columns[i], columns[i < 3 ? 2 : 4], 0, record, true);
            check(columns[i], columns[i < 3 ? 1 : 3], 1, record, true);
            check(columns[i], columns[4], 2, record, true);
            check(columns[i], columns[3], 3, record, true);
        }
        ++rows;
    }
    assert(rows == 20034);
    for (u8 form = 0; form < 4; ++form) {
        check({}, {}, form, record, true);
        check({ 0x65, 0, 0x301 }, { 0x65, 0, 0x301 }, form, record, true);
        check({ 0xd800, 0xd800, 0xdc00, 0xdc00 }, { 0xd800, 0xd800, 0xdc00, 0xdc00 }, form, record, false);
        check({ 0x65, 0xd800, 0x301 }, { 0x65, 0xd800, 0x301 }, form, record, false);
        Units source { 0xd800, 0x65, 0x301, 0xdc00 };
        Units expected = (form == 1 || form == 3) ? Units { 0xd800, 0xe9, 0xdc00 } : source;
        check(source, expected, form, record, false);
    }
    // Cross the old 16384-unit ICU preflight boundary with a combining run.
    for (u8 form = 0; form < 4; ++form) {
        Units source(16383, 0x61);
        source.insert(source.end(), { 0x65, 0x301, 0x301, 0xd800, 0xfdfa });
        Units expected(16383, 0x61);
        if (form == 1 || form == 3)
            expected.insert(expected.end(), { 0xe9, 0x301, 0xd800 });
        else
            expected.insert(expected.end(), { 0x65, 0x301, 0x301, 0xd800 });
        if (form >= 2)
            expected.insert(expected.end(), { 0x635, 0x644, 0x649, 0x20, 0x627, 0x644, 0x644, 0x647, 0x20, 0x639, 0x644, 0x64a, 0x647, 0x20, 0x648, 0x633, 0x644, 0x645 });
        else
            expected.push_back(0xfdfa);
        check(source, expected, form, record, false);
    }
    // Adjacent WTF-8 surrogate encodings are separate UTF-8 boundaries, not a pair.
    char const wtf8[] { 'e', char(0xcc), char(0x81), char(0xed), char(0xa0), char(0x80), char(0xed), char(0xb0), char(0x80), 'e', char(0xcc), char(0x81) };
    char const composed[] { char(0xc3), char(0xa9), char(0xed), char(0xa0), char(0x80), char(0xed), char(0xb0), char(0x80), char(0xc3), char(0xa9) };
    for (u8 form = 0; form < 4; ++form) {
        auto result = Unicode::normalize(StringView { wtf8, sizeof(wtf8) }, static_cast<Unicode::NormalizationForm>(form));
        auto expected = (form == 1 || form == 3) ? StringView { composed, sizeof(composed) } : StringView { wtf8, sizeof(wtf8) };
        assert(result.bytes_as_string_view() == expected);
        auto bytes = result.bytes_as_string_view();
        record.write(bytes.characters_without_null_termination(), bytes.length());
    }
    // This is deliberately wrong: the test must distinguish an unnormalized result.
    auto negative = Unicode::normalize(Utf16View { u"e\u0301", 2 }, Unicode::NormalizationForm::NFC);
    assert(units_of(negative.utf16_view()) != Units({ 0x65, 0x301 }));
    // Exercise the separate Latin-1-backed Utf16View path.
    u8 latin1[] { 0xe9, 0, 0xe9 };
    auto latin = Utf16View::from_latin1({ latin1, 3 }, false);
    auto decomposed = Unicode::normalize(latin, Unicode::NormalizationForm::NFD);
    assert(units_of(decomposed.utf16_view()) == Units({ 0x65, 0x301, 0, 0x65, 0x301 }));
    std::cerr << "rows=" << rows << " comparisons=" << rows * 20 + 24 << " negative-control=detected latin1=ok\n";
}
