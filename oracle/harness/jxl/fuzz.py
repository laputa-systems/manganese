#!/usr/bin/env -S python3 -B
import os
from pathlib import Path
import random
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import fuzzdriver

store = Path(os.environ.get('MANGANESE_STORE', Path.home() / '.local/share/manganese/store')) / 'sha256'
seeds = []
for row in Path('goldens.lock').read_text().splitlines():
    fields = row.split()
    if fields[:2] == ['jxl', 'seen'] and int(fields[4]) <= 1024 and 0 < int(fields[6]) <= 16384:
        seeds.append((store / fields[3]).read_bytes())
seed, cases = fuzzdriver.budget()
rng = random.Random(seed)


def generate(_oracle: fuzzdriver.Peer) -> bytes:
    data = bytearray(rng.choice(seeds))
    for _ in range(rng.randint(1, 4)):
        index = rng.randrange(len(data))
        data[index] ^= 1 << rng.randrange(8)
    change = rng.randrange(5)
    if change == 0:
        del data[rng.randrange(len(data)):]
    elif change == 1:
        data[index:index] = rng.randbytes(rng.randint(1, 16))
    return bytes(data)


fuzzdriver.run('jxl', seed, cases, generate)
