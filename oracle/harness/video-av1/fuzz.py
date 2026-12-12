#!/usr/bin/env python3
import os
import random
import sys

from corpus import ROOT, generated, record

sys.path.insert(0, str(ROOT / 'oracle/harness'))
from fuzzdriver import Peer, run


def main() -> None:
    seed = int(os.environ['SEED'])
    randomizer = random.Random(seed)
    packets = generated('a')

    def generate(_oracle: Peer) -> bytes:
        count = randomizer.randint(1, len(packets))
        sequence = packets[:count]
        grain = bool(randomizer.getrandbits(1))
        point = randomizer.randrange(32)
        kind = randomizer.randrange(8)
        index = randomizer.randrange(count)
        packet = sequence[index]
        if kind == 0:
            return record(sequence, grain, point)
        if kind == 1:
            suffix = bytes(randomizer.randrange(24))
            sequence[index] = packet + bytes((0x7a, len(suffix))) + suffix
        elif kind == 2:
            sequence[index] = packet[:randomizer.randrange(len(packet))]
        elif kind == 3:
            position = randomizer.randrange(len(packet))
            sequence[index] = packet[:position] + bytes((packet[position] ^ (1 << randomizer.randrange(8)),)) + packet[position + 1:]
        elif kind == 4:
            sequence[index] = b'\x12\x00'
        elif kind == 5:
            return record(sequence, grain, point) + randomizer.randbytes(randomizer.randint(1, 3))
        elif kind == 6:
            return record(sequence, grain, randomizer.randrange(32, 256))
        else:
            return record([randomizer.randbytes(randomizer.randint(1, 32))], grain, point)
        return record(sequence, grain, point)

    run('video-av1', seed, int(os.environ['CASES']), generate)


if __name__ == '__main__':
    main()
