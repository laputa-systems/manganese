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
    profiles = tuple(corpus.profiles().values())

    def generate(_oracle: fuzzdriver.Peer) -> bytes:
        src, dst = rng.choices(profiles, k=2)
        sf, df = rng.randrange(12), rng.randrange(12)
        count = rng.randrange(41)
        src_alpha, dst_alpha, intent = rng.randrange(3), rng.randrange(3), rng.randrange(4)
        if src and rng.randrange(16) == 0:
            src = src[:rng.randrange(1, len(src))]
        if dst and rng.randrange(16) == 0:
            dst = dst[:rng.randrange(1, len(dst))]
        if src and rng.randrange(8) == 0:
            i = rng.randrange(min(len(src), 132))
            src = src[:i] + bytes([src[i] ^ (1 << rng.randrange(8))]) + src[i + 1:]
        data = corpus.request(src, dst, corpus.pixels(rng, sf, count), sf, df, src_alpha, dst_alpha, intent)
        if rng.randrange(30) == 0:
            data = data[:rng.randrange(len(data))]
        return data

    fuzzdriver.run('color', seed, cases, generate)


if __name__ == '__main__':
    main()
