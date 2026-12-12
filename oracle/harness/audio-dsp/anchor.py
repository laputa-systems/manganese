import base64
from collections.abc import Iterator
from contextlib import ExitStack, closing
import ctypes
import json
import math
from pathlib import Path
import random
import struct
import sys
from typing import NotRequired, TypedDict

import corpus

root = Path(__file__).resolve().parents[3]
sys.path[:0] = [str(root / 'oracle/harness'), str(root / 'oracle/launch')]
import launch
from fuzzdriver import Peer


class Fixture(TypedDict):
    name: str
    operation: str
    input: list[list[float]]
    destinations: NotRequired[int]
    discrete: NotRequired[bool]
    ff: NotRequired[list[float]]
    fb: NotRequired[list[float]]
    value: NotRequired[float]
    values: NotRequired[list[float]]
    rate: NotRequired[int]


def single(value: float) -> float:
    return struct.unpack('>f', struct.pack('>f', value))[0]


def fft_input(samples: list[float]) -> bytes:
    size = len(samples)
    windowed = []
    for i, sample in enumerate(samples):
        angle = math.tau * (i / size)
        window = single(0.42 - 0.5 * math.cos(angle) + 0.08 * math.cos(angle * 2))
        windowed.append(single(sample * window))
    return corpus.fft(windowed, size)


def frequency_data(packed: bytes) -> bytes:
    bins = len(packed) // 8
    values = struct.unpack(f'>{2 * bins}f', packed)
    log10f = ctypes.CDLL(None).log10f
    log10f.argtypes = [ctypes.c_float]
    log10f.restype = ctypes.c_float
    output = []
    for i, real in enumerate(values[:bins]):
        imag = values[bins + i] if i else 0.0
        magnitude = single(math.hypot(real, imag) / (2 * bins))
        output.append(single(20 * log10f(magnitude)))
    return corpus.floats(output)


def fixtures() -> Iterator[tuple[Fixture, bytes]]:
    rng = random.Random(57)
    for frames in (128, 256, 512):
        audio = corpus.signal(rng, frames)
        for value in (1.0, 0.0, -0.125, 0.39999):
            yield {'name': f'gain-{frames}-{value}', 'operation': 'gain', 'input': [audio],
                   'value': value}, corpus.gain(audio, value)
        values = corpus.signal(rng, frames)
        yield {'name': f'envelope-{frames}', 'operation': 'envelope', 'input': [audio],
               'values': values}, corpus.gain(audio, values)
        for source, destinations, discrete in ((1, 2, False), (2, 1, False), (4, 2, False),
                                                (6, 1, False), (6, 2, False), (6, 4, False),
                                                (4, 6, False), (2, 4, True), (3, 2, True)):
            channels = [corpus.signal(rng, frames) for _ in range(source)]
            yield {'name': f'mix-{frames}-{source}-{destinations}-{discrete}', 'operation': 'mix',
                   'input': channels, 'destinations': destinations,
                   'discrete': discrete}, corpus.mix(channels, destinations, discrete)
        for taps in (1, 2, 5, 20):
            ff, fb = corpus.taps(rng, taps)
            yield {'name': f'iir-{frames}-{taps}', 'operation': 'iir', 'input': [audio],
                   'ff': ff, 'fb': fb}, corpus.iir(audio, 128, ff, fb)
        yield {'name': f'fft-{frames}', 'operation': 'fft', 'input': [audio]}, fft_input(audio)
        pcm = [-32768, 32767, -16384, 16384, *(int(sample * 32768) for sample in audio[4:])]
        decode = corpus.pcm16(pcm)
        waveform = [value / 32768 for value in pcm]
        for rate in (24000, 32000, 44100, 48000, 96000):
            operation = 'pcm16' if rate == 48000 else 'sinc'
            yield {'name': f'{operation}-{frames}-{rate}', 'operation': operation,
                   'input': [waveform], 'rate': rate}, decode


def prepare() -> tuple[list[Fixture], list[bytes]]:
    cases = []
    expected = []
    with ExitStack() as stack:
        peers = []
        for label, path in [('oracle', corpus.ORACLE), ('candidate', corpus.CANDIDATE)]:
            peer = Peer(label, path, 30, 1 << 20)
            stack.callback(peer.stop)
            peer.handshake()
            peers.append(peer)
        def compare(name: str, request: bytes) -> bytes:
            source, candidate = [peer.ask(request) for peer in peers]
            if source != candidate or source[:1] != b'\x01':
                raise RuntimeError(f'failed source comparison for {name}')
            return candidate[1:]

        for item, request in fixtures():
            payload = compare(item['name'], request)
            if item['operation'] == 'sinc':
                signal = struct.unpack(f'>{len(payload) // 4}f', payload)
                ratio = item['rate'] / 48000
                output = int(len(signal) / ratio)
                payload = compare(item['name'], corpus.resample(signal, output, 64, output, ratio))
            cases.append(item)
            expected.append(frequency_data(payload) if item['operation'] == 'fft' else payload)
        for peer in peers:
            peer.finish()
    return cases, expected


def main() -> None:
    cases, expected = prepare()
    run_dir = launch.new_run_dir('audio-dsp-anchor', 'headless')
    (run_dir / 'inputs.json').write_text(json.dumps({'cases': cases}))
    archive = launch.resolve_archive(run_dir, 'x86_64', None, None)
    with closing(launch.open_session(run_dir, archive)) as session:
        _, browser = session.start_browser('headless')
        try:
            actual = json.loads(session.sidecar(
                ['python3', '-B', '/audio-dsp/anchor-sidecar.py'],
                {root / 'oracle/harness/audio-dsp': '/audio-dsp:ro', run_dir: '/inputs:ro'},
                timeout=120))
            errors = []
            for case, response, wanted in zip(cases, actual, expected, strict=True):
                if response.get('name') != case['name']:
                    raise RuntimeError('frozen browser returned an out-of-order case')
                observed = base64.b64decode(response['samples'], validate=True)
                if observed != wanted:
                    first = next((i for i in range(0, min(len(observed), len(wanted)), 4)
                                  if observed[i:i + 4] != wanted[i:i + 4]), None)
                    detail = (f' at frame/bin {first // 4}: browser {observed[first:first + 4].hex()}, '
                              f'candidate {wanted[first:first + 4].hex()}') if first is not None else ''
                    errors.append(f'{case["name"]}: {len(observed) // 4} vs {len(wanted) // 4} words{detail}')
            if errors:
                raise RuntimeError('\n'.join(errors))
            shutdown = session.probe('--close').get('shutdown')
            if not isinstance(shutdown, dict) or not shutdown.get('ok') or browser.wait(timeout=15) != 0:
                raise RuntimeError('frozen browser shutdown failed')
            operations = ', '.join(sorted({case['operation'] for case in cases}))
            print(f'anchor {len(cases)} exact frozen-browser observations across {operations}')
        finally:
            if browser.poll() is None:
                browser.kill()
                browser.wait()


if __name__ == '__main__':
    main()
