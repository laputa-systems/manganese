#include <algorithm>
#include <array>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <span>
#include <vector>

#include "libyuv/convert_argb.h"
#include "libyuv/cpu_id.h"
#include "libyuv/rotate_argb.h"
#include "libyuv/scale.h"

namespace {
using namespace libyuv;

constexpr size_t kMaxRecord = 1 << 20;

int Word(std::span<const uint8_t> bytes, size_t index) {
  return (bytes[index * 2] << 8) | bytes[index * 2 + 1];
}

bool WordsFit(std::span<const uint8_t> bytes) {
  for (size_t index = 0; index < bytes.size() / 2; ++index) {
    if (Word(bytes, index) > 4096) {
      return false;
    }
  }
  return true;
}

std::vector<uint8_t> Convert(std::span<const uint8_t> request) {
  if (request.size() < 26 || !WordsFit(request.subspan(4, 22))) {
    return {0};
  }
  const auto [format, matrix, flags, rotation] = std::array{
      request[0], request[1], request[2], request[3]};
  const YuvConstants* matrices[] = {&kYuvI601Constants, &kYuvJPEGConstants,
      &kYuvH709Constants, &kYuvF709Constants, &kYuv2020Constants, &kYuvV2020Constants};
  if (format > 17 || matrix >= std::size(matrices) || flags > 7 || rotation > 3) {
    return {0};
  }
  auto fields = request.subspan(4, 22);
  const int width = Word(fields, 0);
  const int height = Word(fields, 1);
  const int x = Word(fields, 2);
  const int y = Word(fields, 3);
  const int crop_width = Word(fields, 4);
  const int crop_height = Word(fields, 5);
  const int dst_stride = Word(fields, 10);
  const int dst_width = rotation % 2 == 0 ? crop_width : crop_height;
  const int dst_height = rotation % 2 == 0 ? crop_height : crop_width;
  const size_t dst_bytes = dst_stride * dst_height;
  constexpr int kSubX[] = {2, 2, 1, 2, 2, 1, 2, 2, 2, 2, 1, 2, 2, 2, 1, 2, 2, 1};
  constexpr int kSubY[] = {2, 1, 1, 2, 1, 1, 2, 2, 2, 1, 1, 2, 2, 1, 1, 2, 1, 1};
  const int sub_x = kSubX[format];
  const int sub_y = kSubY[format];
  const bool filtered = (flags & 4) != 0 && sub_x == 2;
  if (crop_width == 0 || crop_height == 0 || x % sub_x != 0 || y % sub_y != 0 ||
      x + crop_width > width || y + crop_height > height ||
      dst_stride < dst_width * 4 || dst_bytes >= kMaxRecord ||
      (filtered && (format == 6 || format == 7 || (format >= 11 && format <= 14)))) {
    return {0};
  }
  const bool alpha = (format >= 3 && format <= 5) || format >= 15;
  const bool interleaved = format == 6 || format == 7 || (format >= 12 && format <= 14);
  const int count = alpha ? 4 : interleaved ? 2 : 3;
  const int sample_bytes = format >= 8 ? 2 : 1;
  const int chroma_bytes = sample_bytes * (interleaved ? 2 : 1);
  const int chroma_width = (width + sub_x - 1) / sub_x * chroma_bytes;
  const int chroma_height = (height + sub_y - 1) / sub_y;
  const int row_bytes[] = {width * sample_bytes, chroma_width, chroma_width, width * sample_bytes};
  const int rows[] = {height, chroma_height, chroma_height, height};
  const int origins[] = {
      y * Word(fields, 6) + x * sample_bytes,
      y / sub_y * Word(fields, 7) + x / sub_x * chroma_bytes,
      y / sub_y * Word(fields, 8) + x / sub_x * chroma_bytes,
      y * Word(fields, 9) + x,
  };
  std::array<const uint8_t*, 4> planes{};
  std::array<int, 4> strides{};
  std::array<std::vector<uint16_t>, 4> words;
  std::array<const uint16_t*, 4> planes16{};
  auto tail = request.subspan(26);
  for (int p = 0; p < 4; ++p) {
    const int stride = Word(fields, 6 + p);
    if (p >= count) {
      if (stride != 0) {
        return {0};
      }
      continue;
    }
    const size_t length = stride * rows[p];
    if (stride < row_bytes[p] || length > tail.size()) {
      return {0};
    }
    if (sample_bytes == 1) {
      planes[p] = tail.data() + origins[p];
      strides[p] = stride;
    } else {
      const int pitch = (stride + 1) / 2;
      auto& storage = words[p];
      storage.resize(pitch * rows[p]);
      const uint16_t mask = format == 11 ? 0xfff : interleaved ? 0xffff : 0x3ff;
      for (int row = 0; row < rows[p]; ++row) {
        for (int sample = 0; sample < row_bytes[p] / 2; ++sample) {
          const int offset = row * stride + sample * 2;
          storage[row * pitch + sample] = (tail[offset] | tail[offset + 1] << 8) & mask;
        }
      }
      const bool full_resolution = p == 0 || p == 3;
      const int origin_y = full_resolution ? y : y / sub_y;
      const int origin_x = full_resolution ? x : x / sub_x * chroma_bytes / 2;
      planes16[p] = storage.data() + origin_y * pitch + origin_x;
      strides[p] = pitch;
    }
    tail = tail.subspan(length);
  }
  if (!tail.empty()) {
    return {0};
  }

  const auto* constants = matrices[matrix];
  const int bw = crop_width * 4;
  std::vector<uint8_t> bgra(bw * crop_height);
  auto* pixels = bgra.data();
  int status;
  if (filtered && format >= 15) {
    const auto function = format == 15 ? I010AlphaToARGBMatrixFilter : I210AlphaToARGBMatrixFilter;
    status = function(planes16[0], strides[0], planes16[1], strides[1], planes16[2], strides[2],
        planes16[3], strides[3], pixels, bw, constants, crop_width, crop_height,
        (flags & 2) != 0, kFilterBilinear);
  } else if (format >= 15) {
    constexpr auto functions = std::array{
        I010AlphaToARGBMatrix, I210AlphaToARGBMatrix, I410AlphaToARGBMatrix};
    status = functions[format - 15](planes16[0], strides[0], planes16[1], strides[1],
        planes16[2], strides[2], planes16[3], strides[3], pixels, bw, constants,
        crop_width, crop_height, (flags & 2) != 0);
  } else if (filtered && alpha) {
    const auto function = format == 3 ? I420AlphaToARGBMatrixFilter : I422AlphaToARGBMatrixFilter;
    status = function(planes[0], strides[0], planes[1], strides[1], planes[2], strides[2],
        planes[3], strides[3], pixels, bw, constants, crop_width, crop_height,
        (flags & 2) != 0, kFilterBilinear);
  } else if (filtered && format < 2) {
    const auto function = format == 0 ? I420ToARGBMatrixFilter : I422ToARGBMatrixFilter;
    status = function(planes[0], strides[0], planes[1], strides[1], planes[2], strides[2],
        pixels, bw, constants, crop_width, crop_height, kFilterBilinear);
  } else if (filtered) {
    const auto function = format == 8 ? I010ToARGBMatrixFilter : I210ToARGBMatrixFilter;
    status = function(planes16[0], strides[0], planes16[1], strides[1], planes16[2], strides[2],
        pixels, bw, constants, crop_width, crop_height, kFilterBilinear);
  } else if (alpha) {
    constexpr auto functions = std::array{
        I420AlphaToARGBMatrix, I422AlphaToARGBMatrix, I444AlphaToARGBMatrix};
    status = functions[format - 3](planes[0], strides[0], planes[1], strides[1],
        planes[2], strides[2], planes[3], strides[3], pixels, bw, constants,
        crop_width, crop_height, (flags & 2) != 0);
  } else if (format < 3) {
    constexpr auto functions = std::array{I420ToARGBMatrix, I422ToARGBMatrix, I444ToARGBMatrix};
    status = functions[format](planes[0], strides[0], planes[1], strides[1],
        planes[2], strides[2], pixels, bw, constants, crop_width, crop_height);
  } else if (format < 8) {
    const auto function = format == 6 ? NV12ToARGBMatrix : NV21ToARGBMatrix;
    status = function(planes[0], strides[0], planes[1], strides[1], pixels, bw,
        constants, crop_width, crop_height);
  } else if (format < 12) {
    constexpr auto functions = std::array{
        I010ToARGBMatrix, I210ToARGBMatrix, I410ToARGBMatrix, I012ToARGBMatrix};
    status = functions[format - 8](planes16[0], strides[0], planes16[1], strides[1],
        planes16[2], strides[2], pixels, bw, constants, crop_width, crop_height);
  } else {
    constexpr auto functions = std::array{P010ToARGBMatrix, P210ToARGBMatrix, P410ToARGBMatrix};
    status = functions[format - 12](planes16[0], strides[0], planes16[1], strides[1],
        pixels, bw, constants, crop_width, crop_height);
  }
  if (status != 0) {
    return {0};
  }
  if ((flags & 1) == 0) {
    for (size_t offset = 0; offset < bgra.size(); offset += 4) {
      std::swap(bgra[offset], bgra[offset + 2]);
    }
  }
  std::vector<uint8_t> output(dst_bytes + 1, 0xa5);
  if (ARGBRotate(pixels, bw, output.data() + 1, dst_stride, crop_width, crop_height,
                 static_cast<RotationMode>(rotation * 90)) != 0) {
    return {0};
  }
  output[0] = 1;
  return output;
}

std::vector<uint8_t> Scale(std::span<const uint8_t> request) {
  if (request.size() < 12 || !WordsFit(request.first(12))) {
    return {0};
  }
  const int width = Word(request, 0);
  const int height = Word(request, 1);
  const int stride = Word(request, 2);
  const int dst_width = Word(request, 3);
  const int dst_height = Word(request, 4);
  const int dst_stride = Word(request, 5);
  const size_t dst_bytes = dst_stride * dst_height;
  if (width == 0 || height == 0 || stride < width || dst_width == 0 ||
      dst_height == 0 || dst_stride < dst_width ||
      static_cast<size_t>(stride * height) != request.size() - 12 || dst_bytes >= kMaxRecord) {
    return {0};
  }
  std::vector<uint8_t> output(dst_bytes + 1, 0xa5);
  if (ScalePlane(request.data() + 12, stride, width, height, output.data() + 1,
                 dst_stride, dst_width, dst_height, kFilterNone) != 0) {
    return {0};
  }
  output[0] = 1;
  return output;
}
}

int main(int argc, char** argv) {
  if (argc == 2 && std::strcmp(argv[1], "--cpu-flags") == 0) {
    std::printf("libyuv cpu flags 0x%x\n", InitCpuFlags());
    return 0;
  }
  uint8_t marker[4];
  if (std::fread(marker, 1, 4, stdin) != 4 || std::memcmp(marker, "MGB1", 4) != 0 ||
      std::fwrite(marker, 1, 4, stdout) != 4 || std::fflush(stdout) != 0) {
    return 1;
  }
  while (const size_t read = std::fread(marker, 1, 4, stdin)) {
    const size_t length = (size_t{marker[0]} << 24) | (size_t{marker[1]} << 16) |
                          (size_t{marker[2]} << 8) | marker[3];
    if (read != 4 || length > kMaxRecord) {
      return 1;
    }
    std::vector<uint8_t> request(length);
    if (length != 0 && std::fread(request.data(), 1, length, stdin) != length) {
      return 1;
    }
    auto reply = std::vector<uint8_t>{0};
    if (!request.empty()) {
      const auto body = std::span(request).subspan(1);
      if (request[0] == 0) {
        reply = Convert(body);
      } else if (request[0] == 1) {
        reply = Scale(body);
      }
    }
    const size_t size = reply.size();
    const uint8_t header[] = {static_cast<uint8_t>(size >> 24), static_cast<uint8_t>(size >> 16),
                              static_cast<uint8_t>(size >> 8), static_cast<uint8_t>(size)};
    if (std::fwrite(header, 1, 4, stdout) != 4 ||
        std::fwrite(reply.data(), 1, size, stdout) != size || std::fflush(stdout) != 0) {
      return 1;
    }
  }
  return std::ferror(stdin) ? 1 : 0;
}
