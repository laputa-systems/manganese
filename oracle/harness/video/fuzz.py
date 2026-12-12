#!/usr/bin/env python3
import os
from pathlib import Path
import random

from corpus import pack, seen, unpack
import fuzzdriver


def main() -> None:
    box = Path(os.environ['FUZZ_CANDIDATE']).name
    inputs = [(record[0], unpack(record)) for _, record in seen(box)]
    seed, cases = fuzzdriver.budget()
    rng = random.Random(seed)

    def generate(_: fuzzdriver.Peer) -> bytes:
        variant, source = rng.choice(inputs)
        packets = source[:rng.randint(1, len(source))]
        index = rng.randrange(len(packets))
        data = bytearray(packets[index])
        mode = rng.randrange(10)
        if mode < 6:
            for _ in range(rng.randint(1, 5)):
                data[rng.randrange(len(data))] ^= 1 << rng.randrange(8)
        elif mode == 6:
            del data[rng.randrange(len(data)):]
        elif mode == 7:
            data.extend(rng.randbytes(rng.randint(1, 24)))
        elif mode == 8:
            data = rng.choice(rng.choice(inputs)[1])
        else:
            record = pack(variant, packets)
            return record[:rng.randrange(len(record))]
        packets[index] = bytes(data)
        return pack(variant, packets)

    fuzzdriver.run(box, seed, cases, generate)


if __name__ == '__main__':
    main()
