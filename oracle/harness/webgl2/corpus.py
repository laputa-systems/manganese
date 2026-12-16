from collections.abc import Iterator
import random
import struct
from pathlib import Path

SCRATCH = Path('.work/tmp/webgl2')
CANDIDATE = Path('.work/tmp/target/x86_64-unknown-linux-musl/debug/webgl2')


def generate(rng: random.Random, ordinal: int, malformed: bool = False) -> bytes:
    instances = rng.randint(1, 5)
    topology = ordinal % 7
    width = ordinal // 7 % 3
    size = rng.randint(1, 4)
    shift_divisor, color_divisor = rng.choices([1, 1, 2, 3, 4, 255], k=2)
    vertices = rng.randint(3, 14)
    high = width == 2 and rng.randrange(4) == 0
    indices = []
    if width:
        restart = (1 << (8 * width)) - 1
        indices = [rng.randrange(vertices) for _ in range(rng.randint(4, 22))]
        for _ in range(rng.randrange(4)):
            indices.insert(rng.randrange(len(indices) + 1), restart)
        if high:
            indices[0] = 256
            vertices = 257

    data = [0.] * rng.randrange(3)
    layouts = []
    for components, divisor, rows in [(2, shift_divisor, instances), (size, color_divisor, instances),
                                      (2, 0, vertices)]:
        padding = 0 if high else rng.randrange(3)
        stride = 4 * (components + padding) if padding or rng.randrange(2) else 0
        layouts.extend([components, stride, len(data) * 4, divisor])
        for _ in range(rows):
            if not divisor:
                data.extend(rng.randint(-8, 8) / 8 for _ in range(2))
            elif len(layouts) == 4:
                data.extend(rng.randint(-4, 4) / 8 for _ in range(2))
            else:
                data.extend(rng.randint(0, 16) / 16 for _ in range(components))
            data.extend([0.] * padding)
    x, y = (0, 0) if ordinal % 2 else (rng.randrange(16), rng.randrange(16))
    read = [0, 0, 16, 16] if ordinal % 2 else [x, y, rng.randint(1, 16-x), rng.randint(1, 16-y)]
    header = [rng.randint(1, 2), instances, topology, 0 if width else vertices, len(indices), width,
              *read, *rng.choices(range(256), k=4), *layouts[8:], *layouts[:8]]
    record = bytearray(header) + struct.pack(f'<{len(data)}f', *data)
    if width:
        record.extend(struct.pack('<' + ('H' if width == 2 else 'B') * len(indices), *indices))
    if malformed:
        kind = ordinal % 14
        if kind == 0:
            return bytes(record[:rng.randrange(1, 26)])
        if kind == 1:
            return bytes(record[:-1])
        if kind == 2:
            record[26:30] = struct.pack('<f', rng.choice([float('nan'), 1.5, 0.03, 1e-40]))
        else:
            at, bad = [(0, 3), (1, 6), (2, 7), (5, 3), (8, 0), (9, 17), (14, 3),
                       (15, 5), (17, 1), (21, 0), (22, 5)][kind - 3]
            record[at] = bad
    return bytes(record)


def cases(holdout: bool) -> Iterator[tuple[str, str, bytes]]:
    lane = 'holdout' if holdout else 'seen'
    rng = random.Random(381027 if holdout else 718983)
    for i in range(420):
        yield lane, f'draw-{i}', generate(rng, i)
    for i in range(42):
        yield lane, f'reject-{i}', generate(rng, i, malformed=True)
