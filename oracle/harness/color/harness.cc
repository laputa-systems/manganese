#include <cstdint>
#include <cstdio>
#include <cstring>
#include <vector>

#include "third_party/skia/modules/skcms/skcms.h"

namespace {
constexpr size_t kMaxRecord = 1 << 20;

uint32_t read32(const uint8_t* bytes) {
    return (uint32_t{bytes[0]} << 24) | (uint32_t{bytes[1]} << 16)
         | (uint32_t{bytes[2]} << 8) | uint32_t{bytes[3]};
}

bool parse(const uint8_t* bytes, size_t length, int intent, skcms_ICCProfile* profile) {
    if (intent == 0) {
        return skcms_Parse(bytes, length, profile);
    }
    int priority = intent - 1;
    return skcms_ParseWithA2BPriority(bytes, length, &priority, 1, profile);
}

std::vector<uint8_t> convert(const std::vector<uint8_t>& request) {
    constexpr skcms_PixelFormat formats[] = {
        skcms_PixelFormat_RGBA_8888, skcms_PixelFormat_BGRA_8888,
        skcms_PixelFormat_RGB_888, skcms_PixelFormat_BGR_888,
        skcms_PixelFormat_G_8, skcms_PixelFormat_GA_88,
        skcms_PixelFormat_RGB_161616LE, skcms_PixelFormat_RGBA_16161616LE,
        skcms_PixelFormat_RGB_161616BE, skcms_PixelFormat_RGBA_16161616BE,
        skcms_PixelFormat_RGB_fff, skcms_PixelFormat_RGBA_ffff,
    };
    constexpr size_t widths[] = {4, 4, 3, 3, 1, 2, 6, 8, 6, 8, 12, 16};
    constexpr size_t header = 13;
    if (request.size() < header || request[0] >= sizeof(widths) / sizeof(widths[0])
        || request[1] >= sizeof(widths) / sizeof(widths[0])
        || request[2] > 2 || request[3] > 2 || request[4] > 3) {
        return {0};
    }
    size_t input_width = widths[request[0]];
    size_t output_width = widths[request[1]];
    size_t src_length = read32(request.data() + 5);
    size_t dst_length = read32(request.data() + 9);
    if (src_length + dst_length > request.size() - header) {
        return {0};
    }
    size_t pixel_offset = header + src_length + dst_length;
    size_t bytes = request.size() - pixel_offset;
    size_t pixels = bytes / input_width;
    if (bytes % input_width || pixels * output_width >= kMaxRecord) {
        return {0};
    }
    skcms_ICCProfile source, destination;
    if (src_length && !parse(request.data() + header, src_length, request[4], &source)) {
        return {0};
    }
    if (dst_length && !parse(request.data() + header + src_length, dst_length, request[4], &destination)) {
        return {0};
    }

    // skcms requires aligned addresses for 16-bit and float pixel formats.
    std::vector<uint32_t> src_pixels(1 + (bytes + 3) / 4);
    std::vector<uint32_t> dst_pixels(1 + (pixels * output_width + 3) / 4);
    std::memcpy(src_pixels.data(), request.data() + pixel_offset, bytes);
    if (!skcms_Transform(src_pixels.data(), formats[request[0]], skcms_AlphaFormat(request[2]),
                         src_length ? &source : nullptr, dst_pixels.data(), formats[request[1]],
                         skcms_AlphaFormat(request[3]), dst_length ? &destination : nullptr, pixels)) {
        return {0};
    }
    std::vector<uint8_t> reply(pixels * output_width + 1, 1);
    std::memcpy(reply.data() + 1, dst_pixels.data(), reply.size() - 1);
    return reply;
}

bool write(const void* data, size_t length) {
    return std::fwrite(data, 1, length, stdout) == length;
}
}

int main() {
    uint8_t bytes[4];
    if (std::fread(bytes, 1, 4, stdin) != 4 || std::memcmp(bytes, "MGB1", 4)
        || !write(bytes, 4) || std::fflush(stdout)) {
        return 1;
    }
    while (size_t got = std::fread(bytes, 1, 4, stdin)) {
        if (got != 4 || read32(bytes) > kMaxRecord) {
            return 1;
        }
        std::vector<uint8_t> request(read32(bytes));
        if (!request.empty() && std::fread(request.data(), 1, request.size(), stdin) != request.size()) {
            return 1;
        }
        auto reply = convert(request);
        size_t length = reply.size();
        uint8_t header[4] = {uint8_t(length >> 24), uint8_t(length >> 16), uint8_t(length >> 8), uint8_t(length)};
        if (!write(header, 4) || !write(reply.data(), length) || std::fflush(stdout)) {
            return 1;
        }
    }
    return std::ferror(stdin) ? 1 : 0;
}
