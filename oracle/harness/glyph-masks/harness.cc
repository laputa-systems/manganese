#include "include/core/SkData.h"
#include "include/core/SkFont.h"
#include "include/core/SkFontArguments.h"
#include "include/core/SkFontTypes.h"
#include "include/ports/SkTypeface_fontations.h"
#include "src/core/SkArenaAlloc.h"
#include "src/core/SkDescriptor.h"
#include "src/core/SkGlyph.h"
#include "src/core/SkScalerContext.h"

#include <array>
#include <bit>
#include <cmath>
#include <cstdint>
#include <iostream>
#include <span>
#include <vector>

namespace {
using Bytes = std::vector<uint8_t>;

uint32_t Read(std::span<const uint8_t> bytes) {
    uint32_t value = 0;
    for (uint8_t byte : bytes) {
        value = (value << 8) | byte;
    }
    return value;
}

void Append(Bytes& bytes, uint32_t value, size_t length) {
    for (size_t remaining = length; remaining > 0; --remaining) {
        bytes.push_back(static_cast<uint8_t>(value >> (8 * (remaining - 1))));
    }
}

Bytes Record(std::span<const uint8_t> input) {
    if (input.size() < 13 || input[0] > 1 || input[1] > 3 || input[2] > 3 || input[3] > 3) {
        return {0};
    }
    const auto glyphID = static_cast<SkGlyphID>(Read(input.subspan(4, 2)));
    const auto faceIndex = Read(input.subspan(6, 2));
    const auto size = std::bit_cast<float>(Read(input.subspan(8, 4)));
    const size_t axisCount = input[12];
    if (!(size >= 1 && size <= 256) || input.size() <= 13 + axisCount * 8) {
        return {0};
    }
    std::vector<SkFontArguments::VariationPosition::Coordinate> coordinates;
    for (size_t axis = 0; axis < axisCount; ++axis) {
        const auto entry = input.subspan(13 + axis * 8, 8);
        const float value = std::bit_cast<float>(Read(entry.last(4)));
        if (!std::isfinite(value)) {
            return {0};
        }
        coordinates.push_back({Read(entry.first(4)), value});
    }
    SkFontArguments arguments;
    arguments.setCollectionIndex(static_cast<int>(faceIndex));
    arguments.setVariationDesignPosition({coordinates.data(), static_cast<int>(axisCount)});
    const auto fontData = input.subspan(13 + axisCount * 8);
    auto typeface = SkTypeface_Make_Fontations(
            SkData::MakeWithoutCopy(fontData.data(), fontData.size()), arguments);
    if (!typeface || glyphID >= typeface->countGlyphs()) {
        return {0};
    }
    SkFont font(typeface, size);
    font.setHinting(static_cast<SkFontHinting>(input[1]));
    font.setSubpixel(true);
    font.setEdging(input[0] == 0 ? SkFont::Edging::kAlias : SkFont::Edging::kAntiAlias);
    SkScalerContextRec rec{};
    SkScalerContextEffects effects;
    SkScalerContext::MakeRecAndEffectsFromFont(font, &rec, &effects);
    rec.ignorePreBlend();
    auto descriptor = SkScalerContext::DescriptorGivenRecAndEffects(rec, effects);
    auto context = typeface->createScalerContext(effects, descriptor.get());
    SkArenaAlloc arena(4096);
    SkGlyph glyph = context->makeGlyph(SkPackedGlyphID(glyphID, uint32_t(input[2]),
                                                      uint32_t(input[3])), &arena);
    if (glyph.maskFormat() != rec.fMaskFormat || glyph.width() > 1024 || glyph.height() > 1024) {
        return {0};
    }
    Bytes output = {1};
    Append(output, static_cast<uint16_t>(glyph.left()), 2);
    Append(output, static_cast<uint16_t>(glyph.top()), 2);
    Append(output, glyph.width(), 2);
    Append(output, glyph.height(), 2);
    if (!glyph.isEmpty()) {
        if (!glyph.setImage(&arena, context.get())) {
            return {0};
        }
        const auto* image = static_cast<const uint8_t*>(glyph.image());
        output.insert(output.end(), image, image + glyph.rowBytes() * glyph.height());
    }
    return output;
}
}

int main() {
    std::ios::sync_with_stdio(false);
    std::cin.tie(nullptr);
    std::array<uint8_t, 4> header{};
    auto* bytes = reinterpret_cast<char*>(header.data());
    if (!std::cin.read(bytes, header.size()) ||
        header != std::array<uint8_t, 4>{'M', 'G', 'B', '1'}) {
        return 1;
    }
    std::cout.write(bytes, header.size()).flush();
    while (std::cin.read(bytes, 1)) {
        if (!std::cin.read(bytes + 1, header.size() - 1) || Read(header) > (1U << 20)) {
            return 1;
        }
        Bytes request(Read(header));
        if (!request.empty() && !std::cin.read(reinterpret_cast<char*>(request.data()), request.size())) {
            return 1;
        }
        const auto response = Record(request);
        Bytes length;
        Append(length, static_cast<uint32_t>(response.size()), 4);
        std::cout.write(reinterpret_cast<const char*>(length.data()), length.size());
        std::cout.write(reinterpret_cast<const char*>(response.data()), response.size()).flush();
        if (!std::cout) {
            return 1;
        }
    }
    return !std::cin.eof();
}
