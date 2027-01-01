#include <LibUnicode/ICU.h>
#include <LibUnicode/TextMapping.h>
#include <unicode/casemap.h>
#include <unicode/edits.h>
#include <unicode/stringoptions.h>

#include <array>
#include <cstdio>
#include <cstring>
#include <string>
#include <vector>

using Edit = std::array<size_t, 4>;

struct Output {
    std::u16string units;
    std::vector<Edit> edits;
    size_t allocations = 0;

    UnicodeTextMappingOutput callbacks()
    {
        return {
            this,
            [](void* context, size_t length) {
                auto& self = *static_cast<Output*>(context);
                ++self.allocations;
                self.units.resize(length);
                return reinterpret_cast<u16*>(self.units.data());
            },
            [](void* context, size_t start, size_t length, size_t mapped_start, size_t mapped_length) {
                auto& self = *static_cast<Output*>(context);
                VERIFY(self.allocations == 1);
                self.edits.push_back({ start, length, mapped_start, mapped_length });
            },
        };
    }
};

static size_t comparisons;
static size_t limits;
static size_t failures;
static size_t edit_count;
static bool sabotage;

static void dump(std::u16string const& units, std::vector<Edit> const& edits)
{
    for (auto unit : units)
        std::printf("%04x", unit);
    for (auto const& e : edits)
        std::printf(" [%zu,%zu,%zu,%zu]", e[0], e[1], e[2], e[3]);
}

static Output reference(std::u16string const& text, char const* locale, u8 op, bool preserve)
{
    UErrorCode status = U_ZERO_ERROR;
    icu::Edits edits;
    Output result;
    result.units.resize(4 * text.size() + 4);
    auto* out = result.units.data();
    auto size = static_cast<int>(result.units.size());
    auto n = static_cast<int>(text.size());
    auto written = op == 0 ? icu::CaseMap::toLower(locale, 0, text.data(), n, out, size, &edits, status)
        : op == 1 ? icu::CaseMap::toUpper(locale, 0, text.data(), n, out, size, &edits, status)
                  : icu::CaseMap::toTitle(locale, preserve ? U_TITLECASE_NO_LOWERCASE : 0, nullptr, text.data(), n, out, size, &edits, status);
    VERIFY(U_SUCCESS(status) && written >= 0);
    result.units.resize(written);
    auto it = edits.getFineChangesIterator();
    while (it.next(status)) {
        if (it.oldLength() != it.newLength())
            result.edits.push_back({ static_cast<size_t>(it.sourceIndex()), static_cast<size_t>(it.oldLength()),
                static_cast<size_t>(it.destinationIndex()), static_cast<size_t>(it.newLength()) });
    }
    VERIFY(U_SUCCESS(status));
    return result;
}

static void check(std::u16string const& text, std::u16string const* tag)
{
    char const* name = "";
    if (tag) {
        if (auto data = Unicode::LocaleData::for_locale(Utf16View { tag->data(), tag->size() }); data.has_value())
            name = data->locale().getName();
    }
    auto* source = reinterpret_cast<u16 const*>(text.data());
    auto* locale = tag ? reinterpret_cast<u16 const*>(tag->data()) : nullptr;
    auto locale_length = tag ? tag->size() : 0;
    for (u8 i = 0; i < 4; ++i) {
        u8 op = i == 3 ? 2 : i;
        bool preserve = i == 3;
        auto expected = reference(text, name, op, preserve);
        auto length = expected.units.size();
        Output actual;
        bool ok = unicode_try_apply_case_mapping(source, text.size(), op, locale, locale_length, preserve, length, actual.callbacks());
        if (sabotage && comparisons == 0 && !actual.edits.empty())
            ++actual.edits[0][2];
        ++comparisons;
        edit_count += expected.edits.size();
        if (!ok || actual.allocations != 1 || actual.units != expected.units || actual.edits != expected.edits) {
            if (++failures <= 12) {
                std::printf("op=%d preserve=%d locale=%s input=", op, preserve, name);
                dump(text, {});
                std::printf(" expected=");
                dump(expected.units, expected.edits);
                std::printf(" actual=");
                dump(actual.units, actual.edits);
                std::printf(" ok=%d allocations=%zu\n", ok, actual.allocations);
            }
        }
        if (length) {
            Output short_result;
            bool accepted = unicode_try_apply_case_mapping(source, text.size(), op, locale, locale_length, preserve, length - 1, short_result.callbacks());
            ++limits;
            if (accepted || short_result.allocations || !short_result.edits.empty()) {
                if (++failures <= 12)
                    std::printf("limit op=%d preserve=%d locale=%s limit=%zu\n", op, preserve, name, length - 1);
            }
        }
    }
}

static void scalar(std::u16string& text, unsigned cp)
{
    if (cp <= 0xffff) {
        text.push_back(cp);
    } else {
        text.push_back(0xd800 + ((cp - 0x10000) >> 10));
        text.push_back(0xdc00 + (cp & 0x3ff));
    }
}

int main(int argc, char** argv)
{
    sabotage = argc == 2 && !std::strcmp(argv[1], "--negative");
    if (argc != 1 && !sabotage)
        return 2;
    check(u"AİBC", nullptr);
    std::vector<std::u16string> samples {
        u"", u"iıİI", u"aßİ", u"ßΣΟΣ", u"σŠ", u"i\u0307ß", u"I\u0307xy", u"ÌĮ\u0301", u"I\u0323\u0301", u"J\u0300I\u0301",
        u"i̇ßj̇", u"Ааßbc", u"iJ", u"Íj\u0301", u"íj", u"I\u0301J\u0301Σ", u"ıjΣ", u"ĳsselﬃ", u"ևԵՎ", u"ÀB École",
        u"a‑b'", u"Ή ή ένα ᾆ Ι", u"άι", u"ΐ ΰ ή ή αΐ βῤ Ρω", u"α\u0301υ", u"ϊαΉΣ", u"ΟΣ I\u0307 ΒΜΙ", u"˹aB",
        u"Μάιος Straße", u"ΜΑΪΟΥ Ήταν", u"ß\u0307İΣ Σß", u"ﬁß ﬄ", u"👩ß\u200dĳ", u"\u0345ß", u"\u0600abc",
        std::u16string(u"a\0ß", 3), { 0xd800, u'ß', 0xdc00 }, { u'i', 0xdc00, u'İ' }, { 0xd83d, 0xde01, 0xd800 },
    };
    std::vector<std::u16string> locales {
        u"", u"en", u"de", u"el", u"el-GR", u"ell", u"nl", u"nld", u"dut", u"az", u"tr", u"tur", u"tr-u-ca-gregory", u"lt",
        u"hy", u"hy-AM", u"hy-arevmda", u"hy-x-modern", u"ja", u"und", u"xyz", u"not_a_locale", std::u16string(u"tr\0-x", 5),
    };
    for (auto const& sample : samples) {
        check(sample, nullptr);
        for (auto const& tag : locales)
            check(sample, &tag);
    }
    for (std::u16string tag : { u"el", u"lt", u"az", u"nl", u"tr", u"und" }) {
        for (char16_t first : u"ααέιίηύΣÅIJÍijıĮÌİßև") {
            for (char16_t mark : u"\u0300\u0301\u0307\u0308\u0323\u034f\u0345\u0313\u0342\u0344") {
                for (char16_t last : u"ΣaIΥΙΗß\u0301\u0307\u0308\u0345jJ")
                    check({ first, mark, last }, &tag);
            }
        }
    }
    for (unsigned cp = 0xd800; cp <= 0xdfff; ++cp) {
        std::u16string broken { u'ß', static_cast<char16_t>(cp), u'İ' };
        check(broken, nullptr);
    }
    std::u16string batch;
    size_t count = 0;
    for (unsigned cp = 0; cp <= 0x10ffff; ++cp) {
        if (cp >= 0xd800 && cp <= 0xdfff)
            continue;
        scalar(batch, cp);
        batch.append(u"Ab ");
        if (++count % 128 == 0) {
            check(batch, nullptr);
            batch.clear();
        }
    }
    for (std::u16string tag : { u"el", u"lt", u"lt-LT", u"hy", u"tr", u"nl" }) {
        for (int block : { 0, 0x100, 0x200, 0x300, 0x500, 0x1e00, 0x1f00, 0xfb00 }) {
            for (int cp = block; cp < block + 256; ++cp) {
                std::u16string sample;
                scalar(sample, cp);
                sample.append(u"\u0301\u0307JΣ");
                check(sample, &tag);
                sample.insert(0, u"Σ");
                check(sample, &tag);
            }
        }
    }
    VERIFY(count == 1112064 && batch.empty());
    std::printf("cases=%zu limits=%zu edits=%zu failures=%zu negative=%d\n", comparisons, limits, edit_count, failures, sabotage);
    return failures ? 1 : 0;
}
