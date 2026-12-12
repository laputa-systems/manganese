from collections.abc import Iterator, Sequence
from pathlib import Path
import random
import struct

SCRATCH = Path('.work/tmp/audio-dsp')
ORACLE = SCRATCH / 'oracle'
CANDIDATE = Path('.work/tmp/target/x86_64-unknown-linux-musl/debug/audio-dsp')


def floats(samples: Sequence[float]) -> bytes:
    return struct.pack(f'>{len(samples)}f', *samples)


def gain(samples: Sequence[float], values: float | Sequence[float]) -> bytes:
    if isinstance(values, float):
        return struct.pack('>BH', 0, len(samples)) + floats(samples) + floats([values])
    return struct.pack('>BH', 1, len(samples)) + floats(samples) + floats(values)


def mix(channels: Sequence[Sequence[float]], destinations: int, discrete: bool = False) -> bytes:
    return struct.pack('>BHBBB', 2, len(channels[0]), len(channels), destinations, discrete) + b''.join(
        floats(samples) for samples in channels)


def iir(samples: Sequence[float], chunk: int, ff: Sequence[float], fb: Sequence[float]) -> bytes:
    return (struct.pack('>BHHBB', 3, len(samples), chunk, len(ff), len(fb))
            + struct.pack(f'>{len(ff) + len(fb)}d', *ff, *fb) + floats(samples))


def fft(samples: Sequence[float], size: int, inverse: bool = False) -> bytes:
    return struct.pack('>BH', 5 if inverse else 4, size) + floats(samples)


def resample(samples: Sequence[float], output: int, request: int, chunk: int, ratio: float) -> bytes:
    return struct.pack('>BHHHHd', 6, output, request, chunk, len(samples), ratio) + floats(samples)


def signal(rng: random.Random, frames: int) -> list[float]:
    return [rng.randint(-32768, 32767) / 32768 for _ in range(frames)]


def pcm16(samples: Sequence[int]) -> bytes:
    return struct.pack(f'>BH{len(samples)}h', 7, len(samples), *samples)


def taps(rng: random.Random, maximum: int) -> tuple[list[float], list[float]]:
    leading = rng.choice([-1.5, -0.5, 0.5, 0.75, 1.0, 2.0])
    ff = [0.5] + [rng.uniform(-0.3, 0.3) for _ in range(rng.randrange(maximum))]
    fb = [leading] + [leading * rng.uniform(-0.45, 0.45) / maximum
                      for _ in range(rng.randrange(maximum))]
    return ff, fb


def partitions() -> Iterator[tuple[str, str, bytes]]:
    for lane, seed in [('seen', 3173), ('holdout', 4909)]:
        rng = random.Random(seed)
        frames_set = (1, 7, 15, 31, 128, 257) if lane == 'seen' else (2, 6, 17, 33, 127, 269)
        for frames in frames_set:
            for index, value in enumerate((0.0, 1.0, -0.125, 0.39999, 3.5)):
                yield lane, f'gain-{frames}-{index}', gain(signal(rng, frames), value)
            yield lane, f'envelope-{frames}', gain(signal(rng, frames), signal(rng, frames))
        for frames in (frames_set[1], frames_set[-1]):
            for source in (1, 2, 3, 4, 6, 8, 32):
                for destination in (1, 2, 3, 4, 6, 8, 32):
                    for discrete in (False, True):
                        channels = [signal(rng, frames) for _ in range(source)]
                        yield lane, f'mix-{source}-{destination}-{frames}-{int(discrete)}', mix(
                            channels, destination, discrete)
        for chunk in (*frames_set, 8, 32, 64):
            for maximum in (1, 2, 8, 20):
                ff, fb = taps(rng, maximum)
                source = signal(rng, chunk * 2 + 1)
                yield lane, f'iir-{chunk}-{maximum}', iir(source, chunk, ff, fb)
        sizes = (3, 5, 16, 31, 32, 63, 128, 255, 256, 1024) if lane == 'seen' else (
            2, 7, 12, 17, 33, 48, 96, 127, 512, 4096)
        for size in sizes:
            yield lane, f'fft-{size}', fft(signal(rng, size), size)
            yield lane, f'ifft-{size}', fft(signal(rng, 2 * ((size + 1) // 2)), size, True)
            impulse = [0.0] * size
            impulse[size // 3] = 0.75
            yield lane, f'fft-impulse-{size}', fft(impulse, size)
        for request in (48, 64, 95, 96, 128, 512):
            for index, ratio in enumerate((0.23, 0.5, 44100 / 48000, 1.0, 48000 / 44100, 2.0, 7.3)):
                source = signal(rng, request + 17)
                frames = round(len(source) / ratio) + 21
                yield lane, f'sinc-{request}-{index}', resample(
                    source, frames, request, rng.randint(1, frames), ratio)
        for offset in range(0 if lane == 'seen' else 8192, 65536, 16384):
            samples = range(offset - 32768, offset - 24576)
            yield lane, f'pcm16-{offset}', pcm16(samples)
        for op in range(8):
            yield lane, f'invalid-{op}', struct.pack('>BHB', op, frames_set[1], 255)
        yield lane, 'sinc-denormals', resample(
            [2.0 ** -130, -(2.0 ** -126), 2.0 ** -126, 2.0 ** -140], frames_set[-1], 64, 9, 1.3)
        yield lane, 'gain-signed-zero', gain([-0.0, 0.0, -0.0], -1.0 if lane == 'seen' else 1.0)
