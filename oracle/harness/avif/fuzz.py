#!/usr/bin/env python3

import os
import random
import sys
from pathlib import Path

from corpus import fuzz_input

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from fuzzdriver import budget, run


def main() -> None:
    seed, cases = budget()
    rng = random.Random(seed)
    store = Path(os.environ.get('MANGANESE_STORE', Path.home() / '.local/share/manganese/store')) / 'sha256'
    seeds = []
    for entry in Path('goldens.lock').read_text().splitlines():
        if not entry.startswith('avif seen '):
            continue
        _, _, _, digest, length, _, result_length = entry.split()
        if int(result_length) > 0 and int(length) <= 8192:
            seeds.append((store / digest).read_bytes())
    if not seeds:
        raise RuntimeError('missing seen AVIF fuzz seeds')
    run('avif', seed, cases, lambda _: fuzz_input(rng.choice(seeds), rng))


if __name__ == '__main__':
    main()
