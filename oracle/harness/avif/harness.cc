#include <avif/avif.h>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <memory>
#include <vector>

namespace {
using namespace crabbyavif;
using Bytes = std::vector<uint8_t>;
constexpr uint32_t kLimit = 1 << 20;

void WriteU32(Bytes& out, uint32_t value) {
  for (int shift = 24; shift >= 0; shift -= 8) {
    out.push_back(static_cast<uint8_t>(value >> shift));
  }
}

Bytes Decode(const Bytes& input, bool rgba) {
  if (input.empty()) {
    return {};
  }
  const std::unique_ptr<avifDecoder, decltype(&crabby_avifDecoderDestroy)>
      decoder(crabby_avifDecoderCreate(), crabby_avifDecoderDestroy);
  decoder->maxThreads = 1;
  decoder->ignoreExif = CRABBY_AVIF_TRUE;
  decoder->ignoreXMP = CRABBY_AVIF_TRUE;
  decoder->strictFlags &= ~(AVIF_STRICT_CLAP_VALID | AVIF_STRICT_PIXI_REQUIRED);
  decoder->imageSizeLimit = kLimit;
  if (crabby_avifDecoderSetIOMemory(decoder.get(), input.data(), input.size()) != AVIF_RESULT_OK ||
      crabby_avifDecoderParse(decoder.get()) != AVIF_RESULT_OK ||
      decoder->imageCount != 1 ||
      crabby_avifDecoderNextImage(decoder.get()) != AVIF_RESULT_OK) {
    return {};
  }
  const avifImage& image = *decoder->image;
  if (image.yuvFormat == AVIF_PIXEL_FORMAT_NONE) {
    return {};
  }
  Bytes output;
  WriteU32(output, image.width);
  WriteU32(output, image.height);
  if (rgba) {
    avifRGBImage rgb{};
    crabby_avifRGBImageSetDefaults(&rgb, &image);
    rgb.format = AVIF_RGB_FORMAT_RGBA;
    rgb.depth = 8;
    rgb.rowBytes = image.width * 4;
    output.resize(8 + rgb.rowBytes * image.height);
    rgb.pixels = output.data() + 8;
    if (crabby_avifImageYUVToRGB(&image, &rgb) != AVIF_RESULT_OK) {
      return {};
    }
    return output;
  }
  for (uint32_t value : {image.depth, static_cast<uint32_t>(image.yuvFormat),
                         static_cast<uint32_t>(image.colorPrimaries),
                         static_cast<uint32_t>(image.transferCharacteristics),
                         static_cast<uint32_t>(image.matrixCoefficients),
                         static_cast<uint32_t>(image.yuvRange),
                         image.transformFlags & AVIF_TRANSFORM_IROT ? image.irot.angle * 90u : UINT32_MAX,
                         image.transformFlags & AVIF_TRANSFORM_IMIR ? uint32_t{image.imir.axis} : UINT32_MAX,
                         image.alphaPlane ? 1u + uint32_t{image.alphaPremultiplied != 0} : 0u,
                         uint32_t{(image.transformFlags & AVIF_TRANSFORM_CLAP) != 0}}) {
    WriteU32(output, value);
  }
  if (image.transformFlags & AVIF_TRANSFORM_CLAP) {
    for (uint32_t value : {image.clap.widthN, image.clap.widthD, image.clap.heightN, image.clap.heightD,
                           static_cast<uint32_t>(image.clap.horizOffN), image.clap.horizOffD,
                           static_cast<uint32_t>(image.clap.vertOffN), image.clap.vertOffD}) {
      WriteU32(output, value);
    }
  }
  WriteU32(output, image.icc.size);
  if (image.icc.size) {
    output.insert(output.end(), image.icc.data, image.icc.data + image.icc.size);
  }
  const bool subsampled = image.yuvFormat == AVIF_PIXEL_FORMAT_YUV420 ||
                          image.yuvFormat == AVIF_PIXEL_FORMAT_YUV422;
  const int planes = image.yuvFormat == AVIF_PIXEL_FORMAT_YUV400 ? 1 : 3;
  for (int plane = 0; plane < planes; ++plane) {
    const uint32_t width = !plane || !subsampled ? image.width : (image.width + 1) / 2;
    const uint32_t height = !plane || image.yuvFormat != AVIF_PIXEL_FORMAT_YUV420 ?
        image.height : (image.height + 1) / 2;
    const uint32_t row_size = width * (image.depth > 8 ? 2 : 1);
    for (uint32_t row = 0; row < height; ++row) {
      const auto* start = image.yuvPlanes[plane] + row * image.yuvRowBytes[plane];
      output.insert(output.end(), start, start + row_size);
    }
  }
  if (image.alphaPlane) {
    const uint32_t size = image.width * (image.depth > 8 ? 2 : 1);
    for (uint32_t row = 0; row < image.height; ++row) {
      const auto* start = image.alphaPlane + row * image.alphaRowBytes;
      output.insert(output.end(), start, start + size);
    }
  }
  return output;
}
}

int main(int argc, char** argv) {
  const bool rgba = argc == 2 && !std::strcmp(argv[1], "--rgba");
  if (argc != 1 && !rgba) {
    return 1;
  }
  char header[4];
  if (fread(header, 1, sizeof(header), stdin) != sizeof(header) ||
      std::memcmp(header, "MGB1", sizeof(header))) {
    return 1;
  }
  fwrite(header, 1, sizeof(header), stdout);
  fflush(stdout);
  while (true) {
    uint8_t length[4];
    const size_t got = fread(length, 1, sizeof(length), stdin);
    if (got == 0 && feof(stdin)) {
      return 0;
    }
    if (got != sizeof(length)) {
      return 1;
    }
    const uint32_t size = (uint32_t{length[0]} << 24) | (uint32_t{length[1]} << 16) |
                          (uint32_t{length[2]} << 8) | length[3];
    if (size > kLimit) {
      return 1;
    }
    Bytes input(size);
    if (size && fread(input.data(), 1, size, stdin) != size) {
      return 1;
    }
    const Bytes output = Decode(input, rgba);
    Bytes response_size;
    WriteU32(response_size, output.size());
    fwrite(response_size.data(), 1, response_size.size(), stdout);
    if (!output.empty()) {
      fwrite(output.data(), 1, output.size(), stdout);
    }
    fflush(stdout);
  }
}
