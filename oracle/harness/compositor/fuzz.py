#!/usr/bin/env -S python3 -B
from pathlib import Path
from random import Random
import sys

from cases import generated, overlap

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import fuzzdriver


def main() -> None:
    seed, count = fuzzdriver.budget()
    rng = Random(seed)
    records = iter(range(count))

    def generate(_oracle: fuzzdriver.Peer) -> bytes:
        index = next(records)
        payload = overlap(rng, index) if index % 5 == 0 else generated(rng, index)
        if index % 31 == 0:
            return payload[:rng.randrange(len(payload))]
        if index % 37 == 0:
            return payload + b' unexpected'
        return payload

    fuzzdriver.run('compositor', seed, count, generate)


if __name__ == '__main__':
    main()
