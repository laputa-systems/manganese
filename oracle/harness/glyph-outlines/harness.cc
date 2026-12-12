#include "third_party/skia/src/ports/fontations/src/ffi.rs.h"

#include <array>
#include <bit>
#include <cmath>
#include <cstdint>
#include <cstdlib>
#include <iostream>
#include <span>
#include <vector>

namespace {
using Bytes = std::vector<uint8_t>;
using Input = std::span<const uint8_t>;
namespace fontations = fontations_ffi;

uint32_t Read(Input bytes) {
  uint32_t value = 0;
  for (uint8_t byte : bytes) {
    value = (value << 8) | byte;
  }
  return value;
}

void Append(Bytes& output, uint32_t value) {
  for (int shift : {24, 16, 8, 0}) {
    output.push_back(static_cast<uint8_t>(value >> shift));
  }
}

void AppendFloat(Bytes& output, float value) {
  Append(output, std::bit_cast<uint32_t>(value));
}

auto Hints(const fontations::BridgeOutlineCollection& outlines,
           const fontations::BridgeNormalizedCoords& coords,
           float pixels,
           int mode) {
  if (mode == 0) {
    return fontations::no_hinting_instance();
  }
  if (mode == 5) {
    return fontations::make_mono_hinting_instance(outlines, pixels, coords);
  }
  auto styles = fontations::get_bridge_glyph_styles();
  return fontations::make_hinting_instance(
      outlines, *styles, pixels, coords, mode == 1, mode == 3 || mode == 4,
      mode == 4, mode == 1 ? fontations::AutoHintingControl::ForceForGlyf
                           : fontations::AutoHintingControl::Fallback);
}

Bytes Record(Input input) {
  if (input.size() < 10 || input[0] > 5) {
    return {0};
  }
  const auto glyph = static_cast<uint16_t>(Read(input.subspan(1, 2)));
  const auto index = Read(input.subspan(3, 2));
  const float pixels = std::bit_cast<float>(Read(input.subspan(5, 4)));
  const size_t axes = input[9];
  if (!(pixels >= 1 && pixels <= 256) || input.size() < 10 + axes * 8) {
    return {0};
  }
  std::vector<fontations::SkiaDesignCoordinate> coordinates;
  for (size_t axis = 0; axis < axes; ++axis) {
    const size_t offset = 10 + axis * 8;
    const auto tag = Read(input.subspan(offset, 4));
    const float value = std::bit_cast<float>(Read(input.subspan(offset + 4, 4)));
    if (!std::isfinite(value)) {
      return {0};
    }
    coordinates.push_back({tag, value});
  }
  const auto font = input.subspan(10 + axes * 8);
  const auto face = fontations::make_font_ref({font.data(), font.size()}, index);
  if (!fontations::font_ref_is_valid(*face)) {
    return {0};
  }
  auto coords = fontations::resolve_into_normalized_coords(
      *face, {coordinates.data(), coordinates.size()});
  auto outlines = fontations::get_outline_collection(*face);
  auto hints = Hints(*outlines, *coords, pixels, input[0]);
  rust::Vec<uint8_t> verbs;
  rust::Vec<fontations::FfiPoint> points;
  fontations::BridgeScalerMetrics adjusted;
  if (!fontations::get_path_verbs_points(*outlines, glyph, pixels, *coords,
                                         *hints, verbs, points, adjusted)) {
    return {0};
  }
  const auto metrics = fontations::get_skia_metrics(*face, pixels, *coords);
  Bytes output = {1, static_cast<uint8_t>(adjusted.has_overlaps),
                  static_cast<uint8_t>(adjusted.has_adjusted_advance)};
  AppendFloat(output, fontations::unhinted_advance_width_or_zero(*face, pixels, *coords, glyph));
  AppendFloat(output, adjusted.adjusted_advance);
  AppendFloat(output, metrics.ascent);
  AppendFloat(output, metrics.descent);
  AppendFloat(output, metrics.leading);
  constexpr std::array<size_t, 6> kPointCounts{1, 1, 2, 0, 3, 0};
  auto point = points.begin();
  for (uint8_t verb : verbs) {
    if (verb >= kPointCounts.size() || verb == 3) {
      std::abort();
    }
    output.push_back(verb);
    for (size_t count = kPointCounts[verb]; count > 0; --count, ++point) {
      AppendFloat(output, point->x);
      AppendFloat(output, point->y);
    }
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
    Append(length, static_cast<uint32_t>(response.size()));
    std::cout.write(reinterpret_cast<const char*>(length.data()), length.size());
    std::cout.write(reinterpret_cast<const char*>(response.data()), response.size()).flush();
    if (!std::cout) {
      return 1;
    }
  }
  return !std::cin.eof();
}
