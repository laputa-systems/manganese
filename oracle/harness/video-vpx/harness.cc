#include <array>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <span>
#include <vector>

#include "vpx/vp8cx.h"
#include "vpx/vp8dx.h"
#include "vpx/vpx_decoder.h"
#include "vpx/vpx_encoder.h"

namespace {
constexpr uint32_t kMaxRequest = 1 << 20;
constexpr uint32_t kMaxPackets = 64;
constexpr uint32_t kMaxPixels = 4096 * 2160;
using Bytes = std::vector<uint8_t>;
using View = std::span<const uint8_t>;

uint32_t Word(View bytes) {
  return (uint32_t{bytes[0]} << 24) | (uint32_t{bytes[1]} << 16) |
         (uint32_t{bytes[2]} << 8) | bytes[3];
}

void AppendWord(Bytes& out, uint32_t value) {
  for (int shift = 24; shift >= 0; shift -= 8) {
    out.push_back(static_cast<uint8_t>(value >> shift));
  }
}

struct Context {
  vpx_codec_ctx_t value{};
  ~Context() {
    if (value.priv) {
      vpx_codec_destroy(&value);
    }
  }
};

bool AppendImage(Bytes& out, const vpx_image_t& image) {
  if (uint64_t{image.d_w} * image.d_h > kMaxPixels) {
    return false;
  }
  AppendWord(out, image.d_w);
  AppendWord(out, image.d_h);
  out.insert(out.end(), {static_cast<uint8_t>(image.bit_depth),
                         static_cast<uint8_t>(image.x_chroma_shift),
                         static_cast<uint8_t>(image.y_chroma_shift)});
  const bool high = (image.fmt & VPX_IMG_FMT_HIGHBITDEPTH) != 0;
  for (unsigned int plane : {VPX_PLANE_Y, VPX_PLANE_U, VPX_PLANE_V}) {
    unsigned int x = plane == VPX_PLANE_Y ? 0 : image.x_chroma_shift;
    unsigned int y = plane == VPX_PLANE_Y ? 0 : image.y_chroma_shift;
    unsigned int width = (image.d_w + (1u << x) - 1) >> x;
    unsigned int height = (image.d_h + (1u << y) - 1) >> y;
    for (unsigned int row = 0; row < height; ++row) {
      const uint8_t* source = image.planes[plane] + row * image.stride[plane];
      unsigned int bytes = width * (high ? 2 : 1);
      out.insert(out.end(), source, source + bytes);
    }
  }
  return true;
}

Bytes Decode(View request) {
  if (request.empty() || request[0] > 1) {
    return {0};
  }
  auto* iface = request[0] == 0 ? vpx_codec_vp8_dx() : vpx_codec_vp9_dx();
  Context codec;
  vpx_codec_dec_cfg_t config = {1, 0, 0};
  if (vpx_codec_dec_init(&codec.value, iface, &config, 0) != VPX_CODEC_OK) {
    return {0};
  }
  Bytes out{1};
  request = request.subspan(1);
  for (unsigned int packets = 0; !request.empty(); ++packets) {
    if (request.size() < 4 || packets == kMaxPackets) {
      return {0};
    }
    uint32_t length = Word(request);
    request = request.subspan(4);
    if (!length || length > request.size()) {
      return {0};
    }
    if (vpx_codec_decode(&codec.value, request.data(), length, nullptr, 0) != VPX_CODEC_OK) {
      return {0};
    }
    vpx_codec_iter_t iter = nullptr;
    while (const vpx_image_t* image = vpx_codec_get_frame(&codec.value, &iter)) {
      if (!AppendImage(out, *image)) {
        return {0};
      }
    }
    request = request.subspan(length);
  }
  return out;
}

Bytes Encode(View request) {
  if (request.size() < 7) {
    return {0};
  }
  auto [codec_id, profile, quantizer, speed, width, height, count] =
      std::array{request[0], request[1], request[2], request[3], request[4], request[5], request[6]};
  request = request.subspan(7);
  if (codec_id > 1 || profile > 3 || width == 0 || height == 0 || count == 0) {
    return {0};
  }
  const bool high = (profile & 2) != 0;
  const bool full_chroma = (profile & 1) != 0;
  unsigned int chroma_width = full_chroma ? width : (width + 1) / 2;
  unsigned int chroma_height = full_chroma ? height : (height + 1) / 2;
  unsigned int unit = high ? 2 : 1;
  unsigned int frame_bytes = (width * height + 2 * chroma_width * chroma_height) * unit;
  if (request.size() != frame_bytes * count) {
    return {0};
  }
  auto* iface = codec_id == 0 ? vpx_codec_vp8_cx() : vpx_codec_vp9_cx();
  Context codec;
  vpx_codec_enc_cfg_t config{};
  if (vpx_codec_enc_config_default(iface, &config, 0) != VPX_CODEC_OK) {
    return {0};
  }
  config.g_w = width;
  config.g_h = height;
  config.g_profile = profile;
  config.g_bit_depth = high ? VPX_BITS_10 : VPX_BITS_8;
  config.g_input_bit_depth = config.g_bit_depth;
  config.g_timebase = {1, 30};
  config.g_threads = 1;
  config.g_lag_in_frames = 0;
  config.kf_mode = VPX_KF_DISABLED;
  config.rc_end_usage = VPX_Q;
  config.rc_min_quantizer = quantizer;
  config.rc_max_quantizer = quantizer;
  if (vpx_codec_enc_init(&codec.value, iface, &config, high ? VPX_CODEC_USE_HIGHBITDEPTH : 0)
      != VPX_CODEC_OK) {
    std::fprintf(stderr, "encoder init: %s\n", vpx_codec_error(&codec.value));
    return {0};
  }
  if (vpx_codec_control(&codec.value, VP8E_SET_CPUUSED, static_cast<int>(speed)) != VPX_CODEC_OK) {
    std::fprintf(stderr, "encoder speed: %s\n", vpx_codec_error(&codec.value));
    return {0};
  }
  if (vpx_codec_control(&codec.value, VP8E_SET_CQ_LEVEL, static_cast<unsigned int>(quantizer))
      != VPX_CODEC_OK) {
    std::fprintf(stderr, "encoder quantizer: %s\n", vpx_codec_error(&codec.value));
    return {0};
  }
  auto format = full_chroma ? VPX_IMG_FMT_I444 : VPX_IMG_FMT_I420;
  if (high) {
    format = static_cast<vpx_img_fmt_t>(format | VPX_IMG_FMT_HIGHBITDEPTH);
  }
  Bytes out{1};
  std::vector<uint16_t> high_samples(high ? frame_bytes / 2 : 0);
  for (unsigned int frame = 0; frame <= count; ++frame) {
    vpx_image_t image{};
    vpx_image_t* input = nullptr;
    if (frame < count) {
      uint8_t* samples = const_cast<uint8_t*>(request.data() + frame_bytes * frame);
      if (high) {
        std::memcpy(high_samples.data(), samples, frame_bytes);
        samples = reinterpret_cast<uint8_t*>(high_samples.data());
      }
      input = vpx_img_wrap(&image, format, width, height, 1, samples);
      if (!input) {
        return {0};
      }
      image.planes[VPX_PLANE_Y] = samples;
      image.planes[VPX_PLANE_U] = image.planes[VPX_PLANE_Y] + width * height * unit;
      image.planes[VPX_PLANE_V] = image.planes[VPX_PLANE_U] + chroma_width * chroma_height * unit;
      image.stride[VPX_PLANE_Y] = width * unit;
      image.stride[VPX_PLANE_U] = image.stride[VPX_PLANE_V] = chroma_width * unit;
    }
    if (vpx_codec_encode(&codec.value, input, frame, 1, 0, VPX_DL_GOOD_QUALITY) != VPX_CODEC_OK) {
      const char* detail = vpx_codec_error_detail(&codec.value);
      std::fprintf(stderr, "encode: %s (%s)\n", vpx_codec_error(&codec.value), detail ? detail : "");
      return {0};
    }
    vpx_codec_iter_t iter = nullptr;
    while (const vpx_codec_cx_pkt_t* packet = vpx_codec_get_cx_data(&codec.value, &iter)) {
      if (packet->kind == VPX_CODEC_CX_FRAME_PKT) {
        const auto* data = static_cast<const uint8_t*>(packet->data.frame.buf);
        size_t length = packet->data.frame.sz;
        AppendWord(out, static_cast<uint32_t>(length));
        out.insert(out.end(), data, data + length);
      }
    }
  }
  return out;
}
}

int main(int argc, char** argv) {
  bool encode = argc == 2 && std::strcmp(argv[1], "--encode") == 0;
  std::array<uint8_t, 4> word{};
  if (std::fread(word.data(), 1, word.size(), stdin) != word.size() ||
      std::memcmp(word.data(), "MGB1", word.size()) != 0 ||
      std::fwrite("MGB1", 1, word.size(), stdout) != word.size() || std::fflush(stdout)) {
    return 1;
  }
  while (size_t got = std::fread(word.data(), 1, word.size(), stdin)) {
    uint32_t length = Word(word);
    if (got != word.size() || length > kMaxRequest) {
      return 1;
    }
    Bytes request(length);
    if (std::fread(request.data(), 1, length, stdin) != length) {
      return 1;
    }
    Bytes response = encode ? Encode(request) : Decode(request);
    Bytes size;
    AppendWord(size, static_cast<uint32_t>(response.size()));
    if (std::fwrite(size.data(), 1, size.size(), stdout) != size.size() ||
        std::fwrite(response.data(), 1, response.size(), stdout) != response.size() ||
        std::fflush(stdout)) {
      return 1;
    }
  }
  return std::ferror(stdin) != 0;
}
