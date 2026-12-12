import random
import struct
from collections.abc import Iterator
from pathlib import Path

WORK = Path('.work/tmp/avif')
FIXTURES = WORK / 'fixtures'
ORACLE = WORK / 'oracle'
CANDIDATE = Path('.work/tmp/target/x86_64-unknown-linux-musl/debug/avif')
MAX_INPUT = 1 << 20
MAX_OUTPUT = 9 << 20


def box(kind: bytes, data: bytes) -> bytes:
    return struct.pack('>I4s', len(data) + 8, kind) + data


def fixtures() -> Iterator[tuple[str, bytes]]:
    for path in sorted(FIXTURES.glob('*.avif')):
        if path.stat().st_size <= MAX_INPUT:
            yield path.stem.lower(), path.read_bytes()


def fuzz_input(source: bytes, rng: random.Random) -> bytes:
    variant = rng.randrange(6)
    if variant == 0:
        return source[:rng.randrange(len(source))]
    if variant == 1:
        return source + box(b'free', rng.randbytes(rng.randrange(65)))
    if variant == 2:
        return struct.pack('>I', rng.randrange(2, 8)) + source[4:]
    if variant == 3:
        return rng.randbytes(rng.randrange(257))
    if variant == 4:
        offset = rng.randrange(len(source))
        return source[:offset] + bytes([source[offset] ^ (1 << rng.randrange(8))]) + source[offset + 1:]
    return source


def corpus() -> Iterator[tuple[str, str, bytes]]:
    for index, (name, data) in enumerate(fixtures()):
        lane = 'holdout' if index % 3 == 1 else 'seen'
        yield lane, name, data
        yield lane, f'{name}-short-header', data[:min(19 + index, len(data) - 1)]
