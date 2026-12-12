from contextlib import ExitStack
import struct
import sys

import corpus

sys.path.insert(0, str(corpus.ROOT / 'oracle/harness'))
from fuzzdriver import Peer


def pcm(reply: bytes) -> tuple[list[tuple[int, ...]], list[float]]:
    cursor = 1
    samples = []
    shape = []
    while cursor < len(reply):
        rate, = struct.unpack_from('>I', reply, cursor)
        cursor += 4
        if not rate:
            shape.append(())
            continue
        channels, frames = struct.unpack_from('>II', reply, cursor)
        cursor += 8
        count = channels * frames
        samples.extend(struct.unpack_from(f'>{count}f', reply, cursor))
        cursor += 4 * count
        shape.append((rate, channels, frames))
    return shape, samples


def difference(request: bytes, expected: bytes, actual: bytes) -> str:
    if expected[:1] != actual[:1]:
        return 'accept/reject mismatch'
    if request[0] == 11:
        packets = [struct.unpack_from('>IB', reply, 1) for reply in (expected, actual)]
        return f'first packet (length, TOC) oracle/candidate {packets}'
    shape, left = pcm(expected)
    other, right = pcm(actual)
    if shape != other:
        return f'packet shapes {shape} vs {other}'
    first = next(i for i, (a, b) in enumerate(zip(left, right)) if struct.pack('>f', a) != struct.pack('>f', b))
    error = max(abs(a - b) for a, b in zip(left, right))
    return f'first sample difference at {first}: {left[first]} vs {right[first]}, max abs {error}'


def main() -> None:
    failures = 0

    def compare(name: str, request: bytes, expected: bytes) -> None:
        nonlocal failures
        actual = candidate.ask(request)
        if actual != expected:
            print(f'{name} codec {request[0]}: {difference(request, expected, actual)}')
            failures += 1

    with ExitStack() as peers:
        oracle = Peer('oracle', corpus.ORACLE, 30, 1 << 26)
        peers.callback(oracle.stop)
        candidate = Peer('candidate', corpus.CANDIDATE, 30, 1 << 26)
        peers.callback(candidate.stop)
        oracle.handshake()
        candidate.handshake()
        for row in corpus.FULL_LOCK.read_text().splitlines():
            _, _, name, digest, size, result, length = row.split()
            request = corpus.load_blob(digest, int(size))
            expected = corpus.load_blob(result, int(length))
            if oracle.ask(request) != expected:
                raise ValueError(f'oracle drift on {name}')
            compare(name, request, expected)
        for channels in (1, 2):
            encoded = oracle.ask(corpus.opus_encode_request(channels, 32000 * channels, 3, 101))
            if encoded[:1] != b'\x01':
                raise ValueError('oracle rejected Opus encoding')
            request = corpus.request(9, 48000, channels, [], corpus.opus_head(channels)) + encoded[1:]
            expected = oracle.ask(request)
            if expected[:1] != b'\x01':
                raise ValueError('oracle rejected its own Opus packets')
            compare(f'opus-ramp-{channels}', request, expected)
        oracle.finish()
        candidate.finish()
    if failures:
        raise SystemExit(f'{failures} audio mismatches')


if __name__ == '__main__':
    main()
