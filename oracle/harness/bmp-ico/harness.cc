#include <array>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <memory>
#include <vector>

#include "base/command_line.h"
#include "base/task/single_thread_task_executor.h"
#include "third_party/blink/public/platform/platform.h"
#include "third_party/blink/renderer/platform/image-decoders/bmp/bmp_decoder_factory.h"
#include "third_party/blink/renderer/platform/image-decoders/ico/ico_decoder_factory.h"
#include "third_party/blink/renderer/platform/wtf/shared_buffer.h"
#include "ui/gfx/geometry/point.h"

using Bytes = std::vector<uint8_t>;

namespace {

constexpr uint32_t kMaxInput = 1 << 20;
constexpr uint32_t kMaxPixels = 1 << 20;
constexpr uint32_t kMaxFrames = 64;

uint32_t read32(const uint8_t* data) {
  return (uint32_t(data[0]) << 24) | (uint32_t(data[1]) << 16) |
         (uint32_t(data[2]) << 8) | data[3];
}

void put32(Bytes& output, uint32_t value) {
  output.push_back(value >> 24);
  output.push_back(value >> 16);
  output.push_back(value >> 8);
  output.push_back(value);
}

class CappedAllocator final : public SkBitmap::Allocator {
 public:
  bool allocPixelRef(SkBitmap* bitmap) override {
    return bitmap->computeByteSize() <= kMaxPixels * 4 &&
           heap_.allocPixelRef(bitmap);
  }

 private:
  SkBitmap::HeapAllocator heap_;
};

void step(blink::ImageDecoder& decoder, Bytes& output) {
  const bool size_available = decoder.IsSizeAvailable();
  const gfx::Size size = size_available ? decoder.Size() : gfx::Size();
  const size_t count = size_available ? decoder.FrameCount() : 0;
  gfx::Point hotspot;
  const bool has_hotspot = size_available && decoder.HotSpot(hotspot);

  Bytes frames;
  CappedAllocator allocator;
  decoder.SetMemoryAllocator(&allocator);
  uint32_t decoded_count = 0;
  if (count <= kMaxFrames) {
    for (size_t index = 0; index < count && !decoder.Failed(); ++index) {
      const auto* frame = decoder.DecodeFrameBufferAtIndex(index);
      if (!frame || frame->GetStatus() != blink::ImageFrame::kFrameComplete) break;
      const auto& bitmap = frame->Bitmap();
      put32(frames, bitmap.width());
      put32(frames, bitmap.height());
      for (int y = 0; y < bitmap.height(); ++y) {
        const auto* row = static_cast<const uint8_t*>(bitmap.getAddr(0, y));
        frames.insert(frames.end(), row, row + size_t(bitmap.width()) * 4);
      }
      ++decoded_count;
    }
  }
  decoder.SetMemoryAllocator(nullptr);

  put32(output, decoder.Failed());
  put32(output, size.width());
  put32(output, size.height());
  put32(output, count);
  put32(output, has_hotspot ? hotspot.x() : UINT32_MAX);
  put32(output, has_hotspot ? hotspot.y() : UINT32_MAX);
  put32(output, decoded_count);
  output.insert(output.end(), frames.begin(), frames.end());
}

Bytes decode(const Bytes& input) {
  if (input.size() < 2 || input[0] > 1 || input[1] == 0 || input[1] > 16 ||
      input.size() - 2 < size_t(input[1]) * 4) return {};
  const unsigned count = input[1];
  const auto* data = input.data() + 2 + count * 4;
  const size_t size = input.data() + input.size() - data;
  uint32_t previous = 0;
  for (unsigned index = 0; index < count; ++index) {
    const auto cut = read32(input.data() + 2 + index * 4);
    if (cut < previous || cut > size) return {};
    previous = cut;
  }
  if (previous != size) return {};

  using Decoder = blink::ImageDecoder;
  auto decoder = input[0] == 0
      ? blink::CreateBmpImageDecoder(Decoder::kAlphaPremultiplied, Decoder::kDefaultBitDepth,
                                    blink::ColorBehavior::kIgnore, kMaxPixels * 4, 0)
      : blink::CreateIcoImageDecoder(Decoder::kAlphaPremultiplied, Decoder::kDefaultBitDepth,
                                    blink::ColorBehavior::kIgnore, kMaxPixels * 4);
  Bytes output;
  previous = 0;
  auto buffer = blink::SharedBuffer::Create();
  for (unsigned index = 0; index < count; ++index) {
    const auto cut = read32(input.data() + 2 + index * 4);
    if (cut > previous) buffer->Append(base::span(data + previous, cut - previous));
    previous = cut;
    decoder->SetData(buffer, index + 1 == count);
    step(*decoder, output);
  }
  return output;
}

}

int main(int argc, char** argv) {
  base::SingleThreadTaskExecutor executor;
  base::CommandLine::Init(argc, argv);
  auto platform = std::make_unique<blink::Platform>();
  blink::Platform::CreateMainThreadAndInitialize(platform.get());

  std::array<uint8_t, 4> header;
  if (fread(header.data(), 1, 4, stdin) != 4 || memcmp(header.data(), "MGB1", 4)) return 1;
  if (fwrite("MGB1", 1, 4, stdout) != 4 || fflush(stdout)) return 1;
  while (fread(header.data(), 1, 4, stdin) == 4) {
    const uint32_t size = read32(header.data());
    if (size > kMaxInput) return 1;
    Bytes input(size);
    if (fread(input.data(), 1, size, stdin) != size) return 1;
    const auto result = decode(input);
    Bytes length;
    put32(length, result.size());
    if (fwrite(length.data(), 1, 4, stdout) != 4 ||
        fwrite(result.data(), 1, result.size(), stdout) != result.size() ||
        fflush(stdout)) return 1;
  }
  return ferror(stdin) ? 1 : 0;
}
