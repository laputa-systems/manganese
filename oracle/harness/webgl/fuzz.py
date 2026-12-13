#!/usr/bin/env -S python3 -B
import random
import sys
from pathlib import Path

import corpus

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import fuzzdriver


def main() -> None:
    seed, cases = fuzzdriver.budget()
    rng = random.Random(seed)

    def generate(_oracle: fuzzdriver.Peer) -> bytes:
        data = corpus.generate(rng)
        projected = rng.randrange(5) == 0
        if not projected:
            data = bytes([rng.choice((0, 32, 128, 160)) | data[0]]) + data[1:]
        if rng.randrange(2):
            data = corpus.indexed(data, rng, range(14))
        if rng.randrange(2):
            data = corpus.stateful(data, rng)
        if not projected and data[0] & 64 and rng.randrange(2):
            data = corpus.extended(data, rng)
        if projected:
            data = b'\xfe' + data
        if rng.randrange(32) == 0:
            return data[:rng.randrange(len(data))]
        return data

    fuzzdriver.run('webgl', seed, cases, generate)


if __name__ == '__main__':
    main()
