#include "decoder.h"
#include <stdio.h>
#include <string.h>
#include <arpa/inet.h>

static uint8_t input[1 << 20], output[32 << 20];
static size_t used;
static unsigned frames;

static void word(uint32_t value) {
    value = htonl(value);
    memcpy(output + used, &value, 4);
    used += 4;
}

static int emit(void *user, const Picture *p) {
    if (++frames > 8 || !p->width || !p->height || (uint64_t)p->width * p->height > (1 << 20)
        || (p->depth != 8 && p->depth != 10 && p->depth != 12)) return 0;
    word((uint64_t)p->pts >> 32);
    word(p->pts);
    word(0);
    word(0);
    word(p->width);
    word(p->height);
    word(p->depth);
    word(p->primaries);
    word(p->transfer);
    word(p->matrix);
    word(p->range);
    for (unsigned i = 0; i < 3; ++i) {
        unsigned rows = i ? (p->height + 1) / 2 : p->height;
        unsigned bytes = (i ? (p->width + 1) / 2 : p->width) * (1 + (p->depth > 8));
        if (!p->planes[i] || p->strides[i] < (int)bytes) return 0;
        word(p->strides[i]);
        for (unsigned y = 0; y < rows; ++y) {
            memcpy(output + used, p->planes[i] + (size_t)y * p->strides[i], bytes);
            used += bytes;
        }
    }
    return 1;
}

static int decode(unsigned size) {
    Packet packets[8];
    unsigned count = 0;
    for (unsigned offset = 1; offset < size;) {
        if (count == 8 || size - offset < 4) return 0;
        uint32_t n;
        memcpy(&n, input + offset, 4);
        n = ntohl(n);
        offset += 4;
        if (!n || n > size - offset) return 0;
        packets[count++] = (Packet){input + offset, n};
        offset += n;
    }
    return count && ENTRY(input[0], packets, count, emit, NULL);
}

int main(void) {
    uint32_t n;
    if (fread(&n, 1, 4, stdin) != 4 || memcmp(&n, "MGB1", 4)) return 1;
    if (fwrite(&n, 1, 4, stdout) != 4 || fflush(stdout)) return 1;
    size_t received;
    while ((received = fread(&n, 1, 4, stdin))) {
        n = ntohl(n);
        if (received != 4 || n > sizeof(input) || fread(input, 1, n, stdin) != n) return 1;
        used = 2;
        frames = 0;
        output[0] = decode(n);
        output[1] = frames;
        if (!output[0]) used = 1;
        n = htonl(used);
        if (fwrite(&n, 1, 4, stdout) != 4 || fwrite(output, 1, used, stdout) != used || fflush(stdout)) return 1;
    }
    return ferror(stdin);
}
