#!/usr/bin/env -S python3 -B
import random
import sys

from corpus import ROOT, SEEN_FAMILIES, SEEN_LANGS, SEEN_SCALARS, fallback, family

sys.path.insert(0, str(ROOT / 'oracle/harness'))
import fuzzdriver


def main() -> None:
    seed, cases = fuzzdriver.budget()
    rng = random.Random(seed)

    def generate(_oracle: fuzzdriver.Peer) -> bytes:
        choice = rng.randrange(20)
        if choice == 0:
            return rng.randbytes(rng.randrange(40))
        if choice < 9:
            name = rng.choice(SEEN_FAMILIES)
            mutation = rng.randrange(5)
            if mutation == 0:
                name = name.swapcase()
            elif mutation == 1:
                name += rng.choice((' ', '\t', ' Italic', '-Bold'))
            elif mutation == 2:
                name = name.replace(' ', '')
            return family(name, rng.randrange(1, 1001), rng.randrange(3))
        code = rng.choice(SEEN_SCALARS)
        locale = rng.choice(SEEN_LANGS)
        if choice < 14:
            return fallback(max(0, ord(code) + rng.randint(-50, 50)), locale)
        if choice < 17:
            return fallback(rng.randrange(0x110000), locale)
        return fallback(code, locale)

    fuzzdriver.run('font-match', seed, cases, generate)


if __name__ == '__main__':
    main()
