#include <cstdio>
#include <cstring>
#include <vector>
#include <arpa/inet.h>
#include "third_party/rust/jxl/v0_7/wrapper/lib.rs.h"
#include "third_party/skia/modules/skcms/skcms.h"

using namespace blink::jxl_rs;
using Bytes = std::vector<uint8_t>;
static void put(Bytes& out, uint32_t n) {
  for (int shift = 24; shift >= 0; shift -= 8)
    out.push_back(static_cast<uint8_t>(n >> shift));
}

static Bytes decode(const Bytes& data) {
  if (data.empty() || data.size() > 4194304) return {};
  auto decoder = jxl_rs_decoder_create(4194304, false);
  size_t pos = 0;
  auto remaining = [&]() {
    return rust::Slice<const uint8_t>(data.data() + pos, data.size() - pos);
  };
  auto header = decoder->process(remaining(), {}, 0, 0, 0);
  if (header.status != JxlRsStatus::Success) return {};
  pos += header.bytes_consumed;
  auto info = decoder->get_basic_info();
  auto w = info.width, h = info.height;
  if (uint64_t(w) * h > 1048576 || info.has_black_channel ||
      !decoder->set_pixel_format(JxlRsPixelFormat::Rgba8, info.num_extra_channels))
    return {};
  auto profile = decoder->get_icc_profile();
  Bytes out;
  put(out, w);
  put(out, h);
  put(out, info.orientation);
  put(out, info.animation_loop_count);
  put(out, info.has_alpha);
  put(out, profile.size());
  out.insert(out.end(), profile.begin(), profile.end());
  skcms_ICCProfile source;
  bool parsed = skcms_Parse(profile.data(), profile.size(), &source);
  for (size_t i = 0; i < 64 && 24 + profile.size() + (i+1)*(16+w*h*8) <= 33554432; ++i) {
    Bytes pixels(w*h*4);
    rust::Slice<uint8_t> buf(pixels.data(), pixels.size());
    bool partial = false;
    for (int step = 0; step < 2; ++step) {
      auto result = decoder->process(remaining(), buf, w, h, w*4);
      pos += result.bytes_consumed;
      if (result.status == JxlRsStatus::Error) return {};
      if (result.status == JxlRsStatus::NeedMoreInput) {
        if (info.have_animation ||
            decoder->flush_pixels(buf, w, h, w*4).status != JxlRsStatus::Success)
          return {};
        partial = true;
        break;
      }
    }
    put(out, partial);
    auto duration = static_cast<uint64_t>(decoder->get_frame_info(i).duration_ms * 1000);
    put(out, duration >> 32);
    put(out, duration);
    out.insert(out.end(), pixels.begin(), pixels.end());
    bool converted = parsed && skcms_Transform(
        pixels.data(), skcms_PixelFormat_RGBA_8888, skcms_AlphaFormat_Unpremul, &source,
        pixels.data(), skcms_PixelFormat_RGBA_8888, skcms_AlphaFormat_Unpremul, skcms_sRGB_profile(), w*h);
    put(out, converted);
    if (converted) out.insert(out.end(), pixels.begin(), pixels.end());
    if (partial || !decoder->has_more_frames()) return out;
  }
  return {};
}

int main() {
  char magic[4];
  if (fread(magic, 1, 4, stdin) != 4 || memcmp(magic, "MGB1", 4)) return 1;
  fwrite(magic, 1, 4, stdout);
  fflush(stdout);
  uint32_t n;
  while (fread(&n, 4, 1, stdin)) {
    if (ntohl(n) > 16777216) return 1;
    Bytes data(ntohl(n));
    if (fread(data.data(), 1, data.size(), stdin) != data.size()) return 1;
    auto out = decode(data);
    n = htonl(out.size());
    fwrite(&n, 4, 1, stdout);
    fwrite(out.data(), 1, out.size(), stdout);
    fflush(stdout);
  }
}
