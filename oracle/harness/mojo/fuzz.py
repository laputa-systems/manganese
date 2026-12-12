#!/usr/bin/env python3
from collections.abc import Iterator
from random import Random
import struct
import sys

from corpus import (
    BEGIN_FRAME_PAUSED_CHANGED, DID_NOT_PRODUCE_FRAME, EXPECT_NEW_LOCAL_SURFACE_ID,
    ROOT, RUN, SET_NEEDS_BEGIN_FRAME, SET_PARAMS, envelope, handle_claims, recorded,
    serialize_request, structure, typed_message,
)

sys.path.insert(0, str(ROOT / 'oracle/harness'))
from fuzzdriver import Peer, budget, run
from witness_signals import run_interruptible

TYPED_METHODS = (RUN, SET_PARAMS, SET_NEEDS_BEGIN_FRAME, DID_NOT_PRODUCE_FRAME,
                 EXPECT_NEW_LOCAL_SURFACE_ID, BEGIN_FRAME_PAUSED_CHANGED)
FROZEN_SEEDS = [request for _, _, request in recorded('seen')]


def mutate(data: bytes, random: Random) -> bytes:
    mode = random.randrange(6)
    if mode == 0:
        return data
    at = random.randrange(1, len(data))
    if mode == 1:
        return data[:at] + bytes([data[at] ^ (1 << random.randrange(8))]) + data[at + 1:]
    if mode == 2:
        return data[:at]
    if mode == 3:
        return data[:at] + random.randbytes(random.randint(1, 12)) + data[at:]
    if mode == 4:
        return data[:at] + data[at + random.randint(1, 12):]
    return data[:at] + bytes(random.randint(1, 12)) + data[at + 4:]


def generate(seed: int) -> Iterator[bytes]:
    random = Random(seed)
    while True:
        action = random.randrange(6)
        if action == 0:
            yield mutate(random.choice(FROZEN_SEEDS), random)
        elif action == 1:
            version = random.choice((0, 1, 2, 3, 4, 255))
            ids = tuple(random.randrange(1, 0xFFFFFFFF) for _ in range(random.randrange(8)))
            payload = structure(8) + random.randbytes(random.randrange(12) * 8)
            wire = envelope(payload, version=version, method=random.getrandbits(32),
                            flags=random.randrange(3) if version else 0,
                            interface=random.getrandbits(32), nonce=random.getrandbits(32),
                            request_id=random.getrandbits(64), ticks=random.randrange(-(1 << 63), 1 << 63),
                            ids=ids if version >= 2 else ())
            yield mutate(b'\0' + wire, random)
        elif action == 2:
            ids = tuple(random.randrange(1, 0xFFFFFFFF) for _ in range(random.randrange(12)))
            wire = envelope(structure(8) + random.randbytes(random.randrange(20) * 8),
                            method=random.getrandbits(32), flags=random.randrange(3), ids=ids)
            request = serialize_request(wire)
            yield mutate(request, random)
        elif action == 3:
            method = random.choice(TYPED_METHODS)
            version = random.randint(1, 5)
            typed = typed_message(method, random.randrange(4), value=random.getrandbits(32), version=version)
            yield mutate(b'\2' + typed, random)
        elif action == 4:
            counts = (random.randrange(10), random.randrange(10))
            claims = [(tag, random.choice((random.randrange(counts[tag % 2] + 2), 0xFFFFFFFF)))
                      for tag in (random.randrange(4) for _ in range(random.randrange(10)))]
            yield mutate(handle_claims(*counts, claims), random)
        else:
            length = random.randrange(0, 256)
            yield struct.pack('<B', random.randrange(4)) + random.randbytes(length)


def main() -> None:
    seed, cases = budget()
    records = generate(seed)

    def next_record(_oracle: Peer) -> bytes:
        return next(records)

    run('mojo', seed, cases, next_record)


if __name__ == '__main__':
    run_interruptible(main)
