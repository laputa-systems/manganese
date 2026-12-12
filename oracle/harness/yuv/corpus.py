import random
import struct
from collections.abc import Iterator, Sequence

SUBSAMPLING = ((2, 2), (2, 1), (1, 1), (2, 2), (2, 1), (1, 1), (2, 2), (2, 2),
               (2, 2), (2, 1), (1, 1), (2, 2), (2, 2), (2, 1), (1, 1), (2, 2), (2, 1), (1, 1))
ORACLE = '.work/tmp/yuv/oracle'
CANDIDATE = '.work/tmp/target/x86_64-unknown-linux-musl/debug/yuv'
BILINEAR_FORMATS = frozenset((0, 1, 2, 3, 4, 5, 8, 9, 10, 14, 15, 16, 17))


def conversion(fmt: int, matrix: int, flags: int, rotation: int, size: tuple[int, int],
               crop: tuple[int, int, int, int], strides: Sequence[int], dst_stride: int,
               planes: Sequence[bytes]) -> bytes:
    return struct.pack('>5B11H', 0, fmt, matrix, flags, rotation, *size, *crop,
                       *strides, dst_stride) + b''.join(planes)


def random_conversion(rng: random.Random, fmt: int, matrix: int, flags: int, rotation: int,
                      width: int, height: int) -> bytes:
    sx, sy = SUBSAMPLING[fmt]
    x = rng.randrange((width - 1) // sx + 1) * sx
    y = rng.randrange((height - 1) // sy + 1) * sy
    if rng.randrange(3) == 0:
        x = y = 0
    cw, ch = rng.randint(1, width - x), rng.randint(1, height - y)
    if rng.randrange(3) == 0:
        cw, ch = width - x, height - y
    cx, cy = (width + sx - 1) // sx, (height + sy - 1) // sy
    if fmt in (6, 7, 12, 13, 14):
        extents = [(width, height), (cx * 2, cy)]
    else:
        extents = [(width, height), (cx, cy), (cx, cy)]
        if fmt in (3, 4, 5, 15, 16, 17):
            extents.append((width, height))
    strides, planes = [], []
    for cols, rows in extents:
        if fmt < 8:
            stride = cols + rng.randrange(8)
            plane = rng.randbytes(stride * rows)
        else:
            stride = cols * 2 + rng.randrange(8)
            bits = 12 if fmt == 11 else 10
            shift = 6 if fmt in (12, 13, 14) else 0
            plane = b''.join(struct.pack(f'<{cols}H', *(rng.getrandbits(bits) << shift for _ in range(cols)))
                             + rng.randbytes(stride - cols * 2) for _ in range(rows))
        strides.append(stride)
        planes.append(plane)
    strides += [0] * (4 - len(strides))
    return conversion(fmt, matrix, flags, rotation, (width, height), (x, y, cw, ch), strides,
                      (ch if rotation % 2 else cw) * 4 + rng.randrange(8), planes)


def scale(rng: random.Random, width: int, height: int, dst_w: int, dst_h: int) -> bytes:
    stride = width + rng.randrange(8)
    dst_stride = dst_w + rng.randrange(8)
    return struct.pack('>B6H', 1, width, height, stride, dst_w, dst_h, dst_stride
                       ) + rng.randbytes(stride * height)


def partitions() -> Iterator[tuple[str, str, bytes]]:
    sizes = [(1, 1), (2, 3), (5, 7), (15, 6), (16, 5), (17, 7), (31, 9), (32, 8),
             (33, 13), (63, 4), (64, 11), (65, 9)]
    for lane, seed, offset in [('seen', 313366, 0), ('holdout', 887151, 1)]:
        rng = random.Random(seed)
        for fmt, _ in enumerate(SUBSAMPLING):
            for matrix in range(6):
                for variant in range(2):
                    width, height = sizes[(matrix * 2 + variant + offset) % len(sizes)]
                    record = random_conversion(rng, fmt, matrix, (matrix + variant + offset) % 4,
                                               (fmt + matrix + variant + offset) % 4, width, height)
                    yield lane, f'format-{fmt}-matrix-{matrix}-variant-{variant}', record
                    if fmt in BILINEAR_FORMATS:
                        filtered = record[:3] + bytes([record[3] | 4]) + record[4:]
                        yield lane, f'filter-{fmt}-matrix-{matrix}-variant-{variant}', filtered
        for width, height in [(1, 9), (8, 16), (16, 8), (32, 48), (96, 64), (37, 19)]:
            for dw, dh in [(width, height), (width, height + 3), (width, height // 2),
                           (width + 3, height), (width + 7, height // 2)]:
                yield lane, f'scale-{width}x{height}-{dw}x{dh}', scale(rng, width, height, dw, dh)
        for base in (8, 32, 64):
            for numerator, denominator in ((1, 2), (1, 4), (3, 4), (3, 8)):
                out = base * numerator // denominator
                yield lane, f'scale-{base}-{out}', scale(rng, base, base, out, out)
        valid = random_conversion(rng, offset, 0, 0, 0, 3, 3)
        invalid = [valid[:offset + 3], valid[:-1], valid + b'\0', valid[:1] + b'\xff' + valid[2:],
                   valid[:5] + bytes(2) + valid[7:], valid[:9] + b'\0\x01' + valid[11:],
                   b'\0\xff' + rng.randbytes(25), b'\1' + rng.randbytes(12)]
        for index, record in enumerate(invalid):
            yield lane, f'invalid-{index}', record
