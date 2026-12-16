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
        data = corpus.generate(rng, rng.randrange(1 << 32), malformed=rng.randrange(10) == 0)
        if rng.randrange(6) == 0:
            mutated = bytearray(data)
            mutated[rng.randrange(len(data))] ^= 1 << rng.randrange(8)
            return bytes(mutated)
        return data

    fuzzdriver.run('webgl2', seed, cases, generate)


if __name__ == '__main__':
    main()
