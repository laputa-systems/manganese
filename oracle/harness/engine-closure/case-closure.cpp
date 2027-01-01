#include <AK/StringUtils.h>
#include <LibUnicode/CharacterTypes.h>
#include <unicode/uchar.h>
#include <unicode/uniset.h>

#include <algorithm>
#include <array>
#include <cstdio>
#include <cstring>
#include <vector>

extern "C" u32 unicode_get_case_closure(u32, u32*, u32);

static size_t checks, failures, intervals;
static bool negative;

static void check(bool ok, char const* kind, u32 cp)
{
    ++checks;
    if (!ok && ++failures <= 10)
        std::fprintf(stderr, "%s U+%04X\n", kind, cp);
}

static void check_ranges(u32 from, u32 to, icu::UnicodeSet const& expected)
{
    ++intervals;
    auto actual = Unicode::expand_range_case_insensitive(from, to);
    bool same = actual.size() == static_cast<size_t>(expected.getRangeCount());
    for (size_t i = 0; same && i < actual.size(); ++i) {
        same = actual[i].from == static_cast<u32>(expected.getRangeStart(i))
            && actual[i].to == static_cast<u32>(expected.getRangeEnd(i));
    }
    if (negative && from == 0x212a && to == from)
        same = !same;
    check(same, "range", from);
}

static void interval(u32 from, u32 to)
{
    icu::UnicodeSet expected(static_cast<UChar32>(from), static_cast<UChar32>(to));
    expected.closeOver(USET_CASE_INSENSITIVE);
    check_ranges(from, to, expected);
}

static void check_buffer(u32 cp, std::vector<u32> const& points)
{
    constexpr u32 guard = 0xdeadbeef;
    std::vector<u32> output(points.size() + 2, guard);
    check(unicode_get_case_closure(cp, nullptr, 0) == 0, "zero capacity", cp);
    for (size_t capacity = 1; capacity <= points.size() + 1; ++capacity) {
        std::fill(output.begin(), output.end(), guard);
        auto count = unicode_get_case_closure(cp, output.data(), capacity);
        auto needed = std::min(capacity, points.size());
        check(count == needed && std::equal(points.begin(), points.begin() + needed, output.begin())
            && output[needed] == guard, "closure prefix", cp);
    }
}

static void check_match(u32 cp, u32 from, u32 to, bool unicode, icu::UnicodeSet const& closure)
{
    bool expected = false;
    for (int32_t i = 0; !expected && i < closure.getRangeCount(); ++i) {
        auto start = std::max(from, static_cast<u32>(closure.getRangeStart(i)));
        auto end = std::min(to, static_cast<u32>(closure.getRangeEnd(i)));
        for (auto other = start; other <= end; ++other) {
            auto canonical = [&](u32 value) {
                return unicode ? static_cast<u32>(u_foldCase(value, U_FOLD_CASE_DEFAULT))
                               : Unicode::canonicalize(value, false);
            };
            if (other == cp || canonical(other) == canonical(cp)) {
                expected = true;
                break;
            }
        }
    }
    check(Unicode::code_point_matches_range_ignoring_case(cp, from, to, unicode) == expected,
        unicode ? "unicode match" : "legacy match", cp);
}

int main(int argc, char** argv)
{
    negative = argc == 2 && !std::strcmp(argv[1], "--negative");
    if (argc != 1 && !negative)
        return 2;

    std::array<icu::UnicodeSet, UCHAR_BINARY_LIMIT> properties;
    for (int id = 0; id < UCHAR_BINARY_LIMIT; ++id) {
        UErrorCode status = U_ZERO_ERROR;
        properties[id].applyIntPropertyValue(static_cast<UProperty>(id), 1, status);
        if (U_FAILURE(status))
            return 2;
        properties[id].closeOver(USET_CASE_INSENSITIVE);
    }
    size_t sensitive = 0;
    for (u32 cp = 0; cp <= 0x10ffff; ++cp) {
        auto icp = static_cast<UChar32>(cp);
        icu::UnicodeSet closure(icp, icp);
        closure.closeOver(USET_CASE_INSENSITIVE);
        check_ranges(cp, cp, closure);
        if (cp % 256 == 0)
            interval(cp, cp + 255);
        auto varies = static_cast<bool>(u_hasBinaryProperty(icp, UCHAR_CASE_SENSITIVE));
        check(Unicode::code_point_has_property(cp, Unicode::Property { UCHAR_CASE_SENSITIVE }) == varies,
            "case sensitive", cp);
        if (!varies) {
            u32 point = 0xffffffff;
            check(unicode_get_case_closure(cp, &point, 1) == 1 && point == cp, "identity", cp);
            continue;
        }
        ++sensitive;
        interval(cp, cp + 1);
        auto folded = u_foldCase(icp, U_FOLD_CASE_DEFAULT);
        icu::UnicodeSet reference(folded, folded);
        reference.closeOver(USET_CASE_INSENSITIVE);
        std::vector<u32> points;
        for (int32_t i = 0; i < reference.getRangeCount(); ++i) {
            for (auto code = reference.getRangeStart(i); code <= reference.getRangeEnd(i); ++code)
                points.push_back(code);
        }
        check_buffer(cp, points);
        for (bool unicode : { false, true }) {
            for (auto point : points)
                check_match(cp, point, point, unicode, closure);
            check_match(cp, 'A', 'Z', unicode, closure);
            check_match(cp, 'a', 'z', unicode, closure);
            check_match(cp, cp + 1, cp + 31, unicode, closure);
        }
        for (u32 id = 0; id < properties.size(); ++id) {
            auto insensitive = Unicode::code_point_has_property(cp, Unicode::Property { id }, CaseSensitivity::CaseInsensitive);
            check(insensitive == properties[id].contains(icp), "insensitive property", cp);
        }
    }
    constexpr std::array limits { 0u, 1u, 0xd800u, 0xdfffu, 0x10ffffu, 0x110000u, 0x7fffffffu, 0x80000000u, 0xffffffffu };
    for (auto from : limits) {
        for (auto to : limits)
            interval(from, to);
    }
    interval('B', 'A');
    check(Unicode::code_point_matches_range_ignoring_case(0x212a, 'k', 'k', true), "Kelvin sign", 0x212a);
    check(!Unicode::code_point_matches_range_ignoring_case(0x017f, 'S', 'S', false), "long s", 0x017f);
    std::printf("sensitive=%zu intervals=%zu checks=%zu failures=%zu negative=%d\n", sensitive, intervals, checks, failures, negative);
    return failures != 0;
}
