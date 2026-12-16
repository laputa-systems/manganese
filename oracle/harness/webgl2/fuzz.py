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
        if rng.randrange(16) == 0:
            return corpus.malformed(rng, False)
        return corpus.generate(rng, False)

    fuzzdriver.run('webgl2', seed, cases, generate)


if __name__ == '__main__':
    main()
