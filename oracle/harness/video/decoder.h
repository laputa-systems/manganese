#include <stdint.h>
#include <stddef.h>

typedef struct {
    const uint8_t *data;
    size_t size;
} Packet;

typedef struct {
    const uint8_t *planes[3];
    int32_t strides[3];
    uint32_t width, height, depth;
    int32_t primaries, transfer, matrix, range;
    int64_t pts;
} Picture;

typedef int (*Emit)(void *, const Picture *);
int ENTRY(unsigned variant, const Packet *packets, size_t count, Emit emit, void *user);
