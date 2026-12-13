from collections.abc import Iterator, Sequence
from pathlib import Path
import random

SCRATCH = Path('.work/tmp/webgl')
CANDIDATE = Path('.work/tmp/target/x86_64-unknown-linux-musl/debug/webgl')
QUAD = bytes([0, 0,0, 16,0, 0,16, 0, 16,16, 0,16, 16,0])


def generate(rng: random.Random, sizes: Sequence[int] = range(1, 9), count: int | None = None) -> bytes:
    w, h = rng.choices(sizes, k=2)
    x, y, rw, rh = 0, 0, 16, 16
    if rng.randrange(2):
        x, y = rng.randrange(16), rng.randrange(16)
        rw, rh = rng.randint(1, 16-x), rng.randint(1, 16-y)
    data = bytes([w,h,x,y,rw,rh]) + rng.randbytes(4 + 4*w*h)
    for _ in range(rng.randint(1, 8) if count is None else count):
        data += bytes([rng.randrange(4), *rng.choices(range(17), k=6)])
    return data


def stateful(data: bytes, rng: random.Random) -> bytes:
    frame = bytearray(data)
    start = 10 + 4*(data[0] & 15)*data[1]
    frame[0] |= 64
    for i in range(start, len(frame), 16 if data[0] & 16 else 7):
        frame[i] |= rng.randrange(32) << 2
    return bytes(frame)


def indexed(data: bytes, rng: random.Random) -> bytes:
    start = 10 + 4*(data[0] & 15)*data[1]
    frame = bytearray(data[:start])
    frame[0] |= 16
    for i in range(start, len(data), 7):
        frame.extend([data[i], rng.randrange(6), *data[i+1:i+7], *rng.choices(range(17), k=2)])
        frame.extend(rng.sample(range(4), 4) + rng.choices(range(4), k=2))
    return bytes(frame)


def cases(holdout: bool) -> Iterator[tuple[str, str, bytes]]:
    lane = 'holdout' if holdout else 'seen'
    rng = random.Random(31098 if holdout else 5181)
    sizes = (3, 5, 6, 7) if holdout else (1, 2, 4, 8)
    base = bytes([sizes[1],sizes[2],0,0,16,16]) + rng.randbytes(4 + 4*sizes[1]*sizes[2])
    for name, draws in [('clear', b''), ('quad', QUAD), ('reverse', QUAD[7:]+QUAD[:7]),
                        ('degenerate', bytes([1, 0,0, 8,8, 16,16])),
                        ('shared', QUAD[:7]+bytes([3])+QUAD[8:])]:
        yield lane, name, base + draws
    yield lane, 'short-upload', base[:-1]
    yield lane, 'bad-vertex', base + bytes([0, 17,0, 0,1, 1,0])
    for i in range(64):
        yield lane, f'triangles-{i}', generate(rng, sizes, i%8+1)
    for i in range(64):
        data = generate(rng, sizes, i%8+1)
        yield lane, f'transform-{i}', bytes([128 | data[0]]) + data[1:]
    for i in range(32):
        yield lane, f'state-{i}', stateful(generate(rng, sizes, 8), rng)
    for i in range(32):
        data = generate(rng, sizes, 6)
        yield lane, f'dual-{i}', bytes([32 | data[0]]) + data[1:]
    for i in range(32):
        yield lane, f'elements-{i}', indexed(generate(rng, sizes, 5), rng)
    yield lane, 'bad-index', indexed(base + QUAD, rng)[:-1] + bytes([4])
