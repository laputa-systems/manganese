// Source oracle only: serialize and raster the clipped page's cc paint operations.
#include <array>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <vector>

#include "base/containers/span.h"
#include "cc/paint/paint_flags.h"
#include "cc/paint/paint_op.h"
#include "cc/paint/paint_op_buffer.h"
#include "cc/paint/paint_op_buffer_serializer.h"
#include "third_party/skia/include/core/SkBitmap.h"
#include "third_party/skia/include/core/SkCanvas.h"
#include "third_party/skia/include/core/SkColor.h"
#include "third_party/skia/include/core/SkImageInfo.h"
#include "third_party/skia/include/core/SkMatrix.h"
#include "third_party/skia/include/core/SkRect.h"

namespace {
size_t Serialize(void* data, const cc::PaintOp& op,
                 const cc::PaintOp::SerializeOptions& options,
                 const cc::PaintFlags* flags, const SkM44& current,
                 const SkM44& original) {
  alignas(16) std::array<uint8_t, 4096> memory{};
  size_t size = op.Serialize(base::span<uint8_t>(memory), options, flags, current, original);
  if (!size) return 0;
  auto* out = static_cast<std::vector<uint8_t>*>(data);
  out->insert(out->end(), memory.begin(), memory.begin() + size);
  return size;
}

bool Write(const char* path, const std::vector<uint8_t>& bytes) {
  FILE* file = std::fopen(path, "wb");
  if (!file) return false;
  const bool ok = std::fwrite(bytes.data(), 1, bytes.size(), file) == bytes.size();
  return std::fclose(file) == 0 && ok;
}
}  // namespace

int main(int argc, char** argv) {
  if (argc != 3 && (argc != 4 || std::strcmp(argv[3], "transparent") != 0)) return 2;
  const bool transparent = argc == 4;
  cc::PaintOpBuffer buffer;
  buffer.push<cc::DrawColorOp>(SkColors::kTransparent, SkBlendMode::kSrc);
  cc::PaintFlags flags;
  flags.setAntiAlias(true);
  flags.setColor(SkColors::kWhite);
  flags.setBlendMode(SkBlendMode::kSrc);
  if (!transparent) buffer.push<cc::DrawRectOp>(SkRect::MakeLTRB(0, 0, 16, 16), flags);
  flags.setBlendMode(SkBlendMode::kSrcOver);
  if (!transparent) buffer.push<cc::DrawRectOp>(SkRect::MakeLTRB(0, 0, 16, 16), flags);
  buffer.push<cc::SaveOp>();
  buffer.push<cc::ClipRectOp>(SkRect::MakeLTRB(2, 2, 11, 11), SkClipOp::kIntersect, true);
  flags.setColor(SkColor4f{1, 0, 0, 0.5f});
  buffer.push<cc::DrawRectOp>(SkRect::MakeLTRB(0, 3, 8, 10), flags);
  flags.setColor(SkColor4f{0, 0, 1, 0.5f});
  buffer.push<cc::DrawRectOp>(SkRect::MakeLTRB(5, 6, 13, 13), flags);
  buffer.push<cc::RestoreOp>();

  std::vector<uint8_t> wire;
  cc::PaintOp::SerializeOptions options;
  cc::PaintOpBufferSerializer serializer(Serialize, &wire, options);
  serializer.Serialize(buffer);
  if (!serializer.valid() || wire.empty() || !Write(argv[1], wire)) return 1;

  SkBitmap bitmap;
  bitmap.allocN32Pixels(16, 16);
  bitmap.eraseARGB(0, 0, 0, 0);
  SkCanvas canvas(bitmap);
  buffer.Playback(&canvas);
  const auto info = SkImageInfo::Make(16, 16, kRGBA_8888_SkColorType, kPremul_SkAlphaType);
  std::vector<uint8_t> pixels(info.computeMinByteSize());
  if (!bitmap.readPixels(info, pixels.data(), info.minRowBytes(), 0, 0)) return 1;
  return Write(argv[2], pixels) ? 0 : 1;
}
