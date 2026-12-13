#!/usr/bin/env -S python3 -B
import random
import struct
import sys
from pathlib import Path

from check import REQUEST

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import fuzzdriver

seed, cases = fuzzdriver.budget()
rng = random.Random(seed)
edges = (0, 1, 2, 3, 4, 7, 8, 16, 32, 64, 128, 256, 0x7fffffff, 0x80000000,
         0xffffffff, 0x100000000, 0xffffffff80000000, 0xffffffffffffffff)

def generate(_oracle: fuzzdriver.Peer) -> bytes:
    if rng.randrange(5) == 0:
        root = rng.choice((b"/etc/hosts", b"/profile", b"/profiles", b"/etc"))
        suffix = rng.choice((b"", b"/file", b"/dir/child", b"/cache"))
        mode = rng.choice((*edges[:12], rng.getrandbits(32)))
        return struct.pack("<BI48s", rng.randrange(4, 7), mode, root + suffix)
    number = rng.choice((rng.randrange(480), rng.randrange(1025), rng.getrandbits(32)))
    args = [rng.choice((*edges, rng.getrandbits(64))) for _ in range(6)]
    return REQUEST.pack(rng.randrange(4), number, *args)

fuzzdriver.run("sandbox", seed, cases, generate)
