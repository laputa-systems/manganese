#include <array>
#include <cstdarg>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <vector>

#include "third_party/ots/src/include/ots-memory-stream.h"

namespace {

constexpr size_t kFontLimit = 128 * 1024 * 1024;

class WebFontContext final : public ots::OTSContext {
 public:
  void Message(int level, const char* format, ...) override {
    if (level != 0 || std::getenv("FONT_SANITIZE_OTS_ERRORS") == nullptr) {
      return;
    }
    va_list args;
    va_start(args, format);
    std::vfprintf(stderr, format, args);
    va_end(args);
    std::fputc('\n', stderr);
  }

  ots::TableAction GetTableAction(uint32_t tag) override {
    // Blink's WebFontDecoder leaves these tables to its font consumers.
    switch (tag) {
      case OTS_TAG('C', 'B', 'D', 'T'):
      case OTS_TAG('C', 'B', 'L', 'C'):
      case OTS_TAG('C', 'O', 'L', 'R'):
      case OTS_TAG('C', 'P', 'A', 'L'):
      case OTS_TAG('C', 'F', 'F', '2'):
      case OTS_TAG('s', 'b', 'i', 'x'):
      case OTS_TAG('S', 'T', 'A', 'T'):
      case OTS_TAG('B', 'A', 'S', 'E'):
      case OTS_TAG('G', 'D', 'E', 'F'):
      case OTS_TAG('G', 'P', 'O', 'S'):
      case OTS_TAG('G', 'S', 'U', 'B'):
      case OTS_TAG('a', 'v', 'a', 'r'):
      case OTS_TAG('c', 'v', 'a', 'r'):
      case OTS_TAG('f', 'v', 'a', 'r'):
      case OTS_TAG('g', 'v', 'a', 'r'):
      case OTS_TAG('H', 'V', 'A', 'R'):
      case OTS_TAG('M', 'V', 'A', 'R'):
      case OTS_TAG('V', 'V', 'A', 'R'):
        return ots::TABLE_ACTION_PASSTHRU;
      default:
        return ots::TABLE_ACTION_DEFAULT;
    }
  }
};

bool Write(const void* data, size_t size) {
  return std::fwrite(data, 1, size, stdout) == size;
}

uint32_t ReadU32(const uint8_t* bytes) {
  return (static_cast<uint32_t>(bytes[0]) << 24) |
         (static_cast<uint32_t>(bytes[1]) << 16) |
         (static_cast<uint32_t>(bytes[2]) << 8) | bytes[3];
}

bool Reply(const std::vector<uint8_t>& request) {
  if (request.size() < 9 || request[0] > 1) {
    return Write("\0\0\0\1\0", 5);
  }
  const uint32_t index = ReadU32(request.data() + 1);
  const uint8_t* font = request.data() + 5;
  const size_t input_size = request.size() - 5;
  const bool collection = std::memcmp(font, "ttcf", 4) == 0 ||
      (input_size >= 8 && std::memcmp(font, "wOF2ttcf", 8) == 0);
  if (index == UINT32_MAX || (!collection && index != 0)) {
    return Write("\0\0\0\1\0", 5);
  }
  WebFontContext context;
  ots::ExpandingMemoryStream output(input_size, kFontLimit);
  const uint8_t accepted = context.Process(&output, font, input_size, index);
  const size_t font_size = accepted && request[0] == 1 ? output.Tell() : 0;
  const size_t size = 1 + font_size;
  const std::array<uint8_t, 4> header = {
      static_cast<uint8_t>(size >> 24), static_cast<uint8_t>(size >> 16),
      static_cast<uint8_t>(size >> 8), static_cast<uint8_t>(size)};
  return Write(header.data(), header.size()) && Write(&accepted, 1) &&
         (font_size == 0 || Write(output.get(), font_size));
}

}  // namespace

int main() {
  std::array<uint8_t, 4> header;
  if (std::fread(header.data(), 1, header.size(), stdin) != header.size() ||
      std::memcmp(header.data(), "MGB1", 4) != 0 ||
      !Write(header.data(), header.size()) || std::fflush(stdout) != 0) {
    return 1;
  }

  while (true) {
    const size_t read = std::fread(header.data(), 1, header.size(), stdin);
    if (read == 0 && std::feof(stdin)) {
      return 0;
    }
    if (read != header.size()) {
      return 1;
    }
    const size_t size = ReadU32(header.data());
    if (size > kFontLimit + 5) {
      return 1;
    }
    std::vector<uint8_t> request(size);
    if ((size != 0 && std::fread(request.data(), 1, size, stdin) != size) ||
        !Reply(request) || std::fflush(stdout) != 0) {
      return 1;
    }
  }
}
