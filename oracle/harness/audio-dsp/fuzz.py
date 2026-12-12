#!/usr/bin/env -S python3 -B
from pathlib import Path
import random
import sys

import corpus

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import fuzzdriver


def main() -> None:
    seed, cases = fuzzdriver.budget()
    rng = random.Random(seed)

    def generate(_oracle: fuzzdriver.Peer) -> bytes:
        frames = rng.randint(2, 337)
        op = rng.randrange(8)
        if op == 0:
            record = corpus.gain(corpus.signal(rng, frames),
                                 rng.choice((1.0, 0.0, -0.0, rng.uniform(-8, 8))))
        elif op == 1:
            record = corpus.gain(corpus.signal(rng, frames), corpus.signal(rng, frames))
        elif op == 2:
            counts = (1, 2, 3, 4, 5, 6, 8, rng.randint(1, 32))
            planes = [corpus.signal(rng, frames) for _ in range(rng.choice(counts))]
            record = corpus.mix(planes, rng.choice(counts), bool(rng.randrange(3) == 0))
        elif op == 3:
            ff, fb = corpus.taps(rng, 20)
            record = corpus.iir(corpus.signal(rng, frames), rng.randint(1, frames), ff, fb)
        elif op in (4, 5):
            count = frames if op == 4 else 2 * ((frames + 1) // 2)
            record = corpus.fft(corpus.signal(rng, count), frames, op == 5)
        elif op == 6:
            request = rng.choice((48, 64, 95, 96, 128, 512, rng.randint(48, 201)))
            ratio = rng.choice((1 / 384, 0.5, 44100 / 48000, 48000 / 44100, 2.0, 384.0, rng.uniform(0.08, 8.0)))
            record = corpus.resample(corpus.signal(rng, rng.randrange(400)), frames, request,
                                     rng.randint(1, frames), ratio)
        else:
            record = corpus.pcm16([rng.randint(-32768, 32767) for _ in range(frames)])
        mutation = rng.randrange(24)
        if mutation == 0:
            return record[:rng.randrange(len(record))]
        if mutation == 1:
            return record + b'\x00'
        if mutation == 2:
            return b'\xff' + record[1:]
        return record

    fuzzdriver.run('audio-dsp', seed, cases, generate)


if __name__ == '__main__':
    main()
