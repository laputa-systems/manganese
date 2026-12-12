#!/usr/bin/env -S python3 -B
import pathlib
import random
import sys

import corpus

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent))
import fuzzdriver


def main() -> None:
    seed, cases = fuzzdriver.budget()
    rng = random.Random(seed)

    def generate(_oracle: fuzzdriver.Peer) -> bytes:
        width = rng.randint(1, 100)
        height = rng.randint(1, 20)
        if rng.randrange(4) == 0:
            target_w = rng.choice((width, rng.randint(1, 100)))
            target_h = rng.choice((height, rng.randint(1, 60)))
            if rng.randrange(4) == 0:
                factor = rng.randint(1, 10)
                num, den = rng.choice(((3, 4), (3, 8), (1, 2), (1, 4)))
                width, height = factor * den, (factor + 1) * den
                target_w, target_h = factor * num, (factor + 1) * num
            record = corpus.scale(rng, width, height, target_w, target_h)
        else:
            fmt = rng.randrange(len(corpus.SUBSAMPLING))
            flags = rng.randrange(8 if fmt in corpus.BILINEAR_FORMATS else 4)
            record = corpus.random_conversion(rng, fmt, rng.randrange(6), flags,
                                              rng.randrange(4), width, height)
        mutation = rng.randrange(16)
        if mutation == 0:
            return record[:rng.randrange(len(record))]
        if mutation == 1:
            position = rng.randrange(13 if record[0] == 1 else 27)
            return record[:position] + bytes([record[position] ^ (1 << rng.randrange(8))]) + record[position + 1:]
        return record

    fuzzdriver.run('yuv', seed, cases, generate)


if __name__ == '__main__':
    main()
