#!/usr/bin/env python3
import os
import pathlib
import random
import struct
import sys

import corpus

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent))
from fuzzdriver import run


def main() -> None:
    seed = int(os.environ['SEED'])
    cases = int(os.environ['CASES'])
    rng = random.Random(seed)
    compressed = []
    full = sys.argv[1:] == ['--full']
    with (corpus.FULL_LOCK if full else corpus.ROOT / 'goldens.lock').open() as lock:
        for row in lock:
            fields = row.split()
            if len(fields) == 7 and fields[:2] == ['audio-decode', 'seen']:
                request = corpus.load_blob(fields[3], int(fields[4]))
                if len(request) >= 13 and 6 <= request[0] <= 10:
                    extra = struct.unpack_from('>I', request, 9)[0]
                    cursor = 13 + extra
                    ends = []
                    while cursor < len(request):
                        size = struct.unpack_from('>I', request, cursor)[0]
                        cursor += 4 + size
                        ends.append(cursor)
                    compressed.append((request, ends))

    def generate(_oracle) -> bytes:
        branch = rng.randrange(8)
        if branch == 0 and full:
            return corpus.opus_encode_request(rng.randint(1, 2), rng.choice((16_000, 32_000, 64_000)),
                                              rng.randint(1, 3), rng.randint(37, 157))
        if branch == 0:
            channels = rng.randint(1, 2)
            packets = [bytes([rng.randrange(64) << 2]) + rng.randbytes(rng.randint(0, 1))
                       for _ in range(rng.randint(1, 8))]
            return corpus.request(9, 48000, channels, packets, corpus.opus_head(channels))
        if branch in (1, 2):
            request, ends = rng.choice(compressed)
            return request[:rng.choice(ends)]
        codec = rng.randint(1, 5)
        rate = rng.choice((8000, 16000, 44100, 48000, 96000, 192000))
        channels = rng.choice((1, 2, 6, 8))
        packets = [corpus.pcm_bytes(codec, channels * rng.randint(1, 32), rng) for _ in range(rng.randint(1, 3))]
        request = corpus.request(codec, rate, channels, packets)
        if rng.randrange(5) == 0:
            return request[:-1]
        return request

    run('audio-decode', seed, cases, generate)


if __name__ == '__main__':
    main()
