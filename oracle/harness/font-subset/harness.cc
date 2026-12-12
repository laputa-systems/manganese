#include "hb.h"
#include "hb-ot.h"
#include "hb-subset.h"

#include <algorithm>
#include <array>
#include <cstdint>
#include <cstdio>
#include <memory>
#include <span>
#include <string_view>
#include <utility>
#include <vector>

using Bytes = std::span<const uint8_t>;
using Output = std::vector<uint8_t>;
template <typename T, void (*Destroy)(T*)>
using Handle = std::unique_ptr<T, decltype(Destroy)>;

static uint16_t u16(Bytes in) {
    return (uint16_t(in[0]) << 8) | in[1];
}

static uint32_t u32(Bytes in) {
    return (uint32_t(u16(in)) << 16) | u16(in.subspan(2));
}

static void put16(Output& out, uint16_t value) {
    out.push_back(value >> 8);
    out.push_back(value);
}

static void put32(Output& out, uint32_t value) {
    put16(out, value >> 16);
    put16(out, value);
}

class Table {
public:
    Table(hb_face_t* face, hb_tag_t tag) : blob_(hb_face_reference_table(face, tag), hb_blob_destroy) {}

    Bytes bytes() const {
        unsigned length = 0;
        const char* data = hb_blob_get_data(blob_.get(), &length);
        return {reinterpret_cast<const uint8_t*>(data), length};
    }

private:
    Handle<hb_blob_t, hb_blob_destroy> blob_;
};

static Output observation(hb_face_t* face, const hb_map_t* gids, unsigned original_count) {
    const Table head_table(face, HB_TAG('h','e','a','d'));
    const Table hhea_table(face, HB_TAG('h','h','e','a'));
    const Table hmtx_table(face, HB_TAG('h','m','t','x'));
    const Table glyf_table(face, HB_TAG('g','l','y','f'));
    const Table loca_table(face, HB_TAG('l','o','c','a'));
    const auto head = head_table.bytes();
    const auto hhea = hhea_table.bytes();
    const auto hmtx = hmtx_table.bytes();
    const auto glyf = glyf_table.bytes();
    const auto loca = loca_table.bytes();
    if (head.size() < 54 || hhea.size() < 36) return {0};

    const bool long_loca = u16(head.subspan(50)) == 1;
    const unsigned stride = long_loca ? 4 : 2;
    const unsigned long_metrics = u16(hhea.subspan(34));
    const unsigned count = hb_face_get_glyph_count(face);
    if (long_metrics == 0 || long_metrics > count ||
        loca.size() < stride * (count + 1) || hmtx.size() < 2 * (count + long_metrics)) {
        return {0};
    }

    Output out{1};
    put16(out, u16(head.subspan(18)));
    out.insert(out.end(), hhea.begin() + 4, hhea.begin() + 10);
    put16(out, count);
    put16(out, hb_map_get_population(gids));
    for (unsigned old = 0; old < original_count; ++old) {
        const auto gid = hb_map_get(gids, old);
        if (gid == HB_MAP_VALUE_INVALID) continue;
        if (gid >= count) return {0};
        const unsigned advance_offset = 4 * std::min(gid, long_metrics - 1);
        const unsigned bearing_offset = gid < long_metrics ? advance_offset + 2 : 2 * (long_metrics + gid);
        const auto start = loca.subspan(stride * gid);
        const auto end = start.subspan(stride);
        const unsigned first = long_loca ? u32(start) : 2 * u16(start);
        unsigned last = long_loca ? u32(end) : 2 * u16(end);
        if (last < first || last > glyf.size()) return {0};
        while (last > first && glyf[last - 1] == 0) --last;
        put16(out, old);
        put16(out, gid);
        put16(out, u16(hmtx.subspan(advance_offset)));
        put16(out, u16(hmtx.subspan(bearing_offset)));
        put32(out, last - first);
        const auto outline = glyf.subspan(first, last - first);
        out.insert(out.end(), outline.begin(), outline.end());
    }

    Handle<hb_font_t, hb_font_destroy> font(hb_font_create(face), hb_font_destroy);
    hb_ot_font_set_funcs(font.get());
    Handle<hb_set_t, hb_set_destroy> charset(hb_set_create(), hb_set_destroy);
    hb_face_collect_unicodes(face, charset.get());
    std::vector<std::pair<unsigned, unsigned>> mappings;
    hb_codepoint_t cp = HB_SET_VALUE_INVALID;
    while (hb_set_next(charset.get(), &cp)) {
        hb_codepoint_t gid = 0;
        if (hb_font_get_nominal_glyph(font.get(), cp, &gid) && gid != 0) {
            mappings.emplace_back(cp, gid);
        }
    }
    put32(out, mappings.size());
    for (const auto& [character, glyph] : mappings) {
        put32(out, character);
        put16(out, glyph);
    }
    return out;
}

static Output subset(Bytes request, bool raw) {
    if (request.size() < 7 || request[0] > 1) return {0};
    const unsigned index = u16(request.subspan(1));
    const unsigned glyph_count = u16(request.subspan(3));
    const unsigned character_count = u16(request.subspan(5));
    const unsigned offset = 7 + 2 * glyph_count + 4 * character_count;
    if (offset >= request.size()) return {0};
    const auto sfnt = request.subspan(offset);
    Handle<hb_blob_t, hb_blob_destroy> blob(
        hb_blob_create(reinterpret_cast<const char*>(sfnt.data()), sfnt.size(),
                       HB_MEMORY_MODE_READONLY, nullptr, nullptr), hb_blob_destroy);
    if (index >= hb_face_count(blob.get())) return {0};
    Handle<hb_face_t, hb_face_destroy> face(hb_face_create(blob.get(), index), hb_face_destroy);
    const unsigned count = hb_face_get_glyph_count(face.get());
    if (count == 0 || hb_face_get_upem(face.get()) < 16 || hb_face_get_upem(face.get()) > 16384) {
        return {0};
    }
    for (const auto tag : {HB_TAG('h','e','a','d'), HB_TAG('g','l','y','f'), HB_TAG('l','o','c','a'),
                           HB_TAG('h','m','t','x'), HB_TAG('c','m','a','p')}) {
        if (Table(face.get(), tag).bytes().empty()) return {0};
    }
    for (const auto tag : {HB_TAG('C','O','L','R'), HB_TAG('C','B','D','T'), HB_TAG('C','B','L','C'),
                           HB_TAG('E','B','D','T'), HB_TAG('E','B','L','C'), HB_TAG('s','b','i','x'),
                           HB_TAG('S','V','G',' ')}) {
        if (!Table(face.get(), tag).bytes().empty()) return {0};
    }

    Handle<hb_subset_input_t, hb_subset_input_destroy> input(hb_subset_input_create_or_fail(),
                                                             hb_subset_input_destroy);
    if (!input) return {0};
    unsigned flags = HB_SUBSET_FLAGS_NO_BIDI_CLOSURE;
    if (request[0] == 1) flags |= HB_SUBSET_FLAGS_RETAIN_GIDS;
    for (unsigned i = 0; i < glyph_count; ++i) {
        const auto glyph = u16(request.subspan(7 + i * 2));
        if (glyph >= count) return {0};
        if (glyph == 0) flags |= HB_SUBSET_FLAGS_NOTDEF_OUTLINE;
        hb_set_add(hb_subset_input_glyph_set(input.get()), glyph);
    }
    for (unsigned i = 0; i < character_count; ++i) {
        const auto cp = u32(request.subspan(7 + 2 * glyph_count + i * 4));
        if (cp > 0x10ffff || (cp >= 0xd800 && cp <= 0xdfff)) return {0};
        hb_set_add(hb_subset_input_unicode_set(input.get()), cp);
    }
    hb_subset_input_set_flags(input.get(), flags);
    auto* drop = hb_subset_input_set(input.get(), HB_SUBSET_SETS_DROP_TABLE_TAG);
    for (const auto tag : {HB_TAG('G','S','U','B'), HB_TAG('G','P','O','S'), HB_TAG('G','D','E','F'),
                           HB_TAG('B','A','S','E'), HB_TAG('M','A','T','H')}) {
        hb_set_add(drop, tag);
    }
    Handle<hb_subset_plan_t, hb_subset_plan_destroy> plan(
        hb_subset_plan_create_or_fail(face.get(), input.get()), hb_subset_plan_destroy);
    if (!plan) return {0};
    Handle<hb_face_t, hb_face_destroy> result(hb_subset_plan_execute_or_fail(plan.get()), hb_face_destroy);
    if (!result) return {0};
    if (raw) {
        Handle<hb_blob_t, hb_blob_destroy> output(hb_face_reference_blob(result.get()), hb_blob_destroy);
        unsigned size = 0;
        const auto* bytes = reinterpret_cast<const uint8_t*>(hb_blob_get_data(output.get(), &size));
        if (!size) return {0};
        return Output(bytes, bytes + size);
    }
    return observation(result.get(), hb_subset_plan_old_to_new_glyph_mapping(plan.get()), count);
}

int main(int argc, char** argv) {
    const bool raw = argc == 2 && std::string_view(argv[1]) == "--sfnt";
    std::array<uint8_t, 4> header;
    const std::array<uint8_t, 4> magic{'M','G','B','1'};
    if (fread(header.data(), 1, header.size(), stdin) != header.size() || header != magic) return 1;
    if (fwrite(magic.data(), 1, magic.size(), stdout) != magic.size() || fflush(stdout) != 0) return 1;
    for (;;) {
        const auto got = fread(header.data(), 1, header.size(), stdin);
        if (got == 0 && feof(stdin)) return 0;
        if (got != header.size()) return 1;
        const auto size = u32(header);
        if (size > (1u << 20)) return 1;
        Output request(size);
        if (fread(request.data(), 1, size, stdin) != size) return 1;
        const auto reply = subset(request, raw);
        Output length;
        put32(length, reply.size());
        if (fwrite(length.data(), 1, length.size(), stdout) != length.size() ||
            fwrite(reply.data(), 1, reply.size(), stdout) != reply.size() || fflush(stdout) != 0) return 1;
    }
}
