"""Independent pixel expectations for axis-aligned instanced strips."""
from collections.abc import Iterator
import struct
import sys
from pathlib import Path

import corpus

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from fuzzdriver import Peer


def cases() -> Iterator[tuple[str, bytes, bytes]]:
    read = [0, 0, 16, 16]
    clear = [11, 22, 33, 44]
    quad = [-1, -1, 0, -1, -1, 1, 0, 1]
    layout = [2, 0, 0, 0, 2, 0, 32, 1, 2, 0, 48, 1]
    data = struct.pack('<16f', *quad, 0, 0, 1, 0, 1, 0, 0, 1)
    tiles = bytes([1, 2, 5, 4, 0, 0, *read, *clear, *layout]) + data
    red, green = bytes([255, 0, 0, 255]), bytes([0, 255, 0, 255])
    row = red * 8 + green * 8
    yield 'tiles', tiles, b'\x01' + row * 16
    yield 'partial', tiles[:6] + bytes([6, 8, 7, 3]) + tiles[10:], b'\x01' + (red * 2 + green * 5) * 3
    for width, fmt, restart in [(1, 'B', 255), (2, 'H', 65535)]:
        indexed = bytes([1, 2, 5, 0, 7, width]) + tiles[6:]
        yield f'restart-{width}', indexed + struct.pack('<7' + fmt, 2, 3, restart, 0, 1, 2, 3), b'\x01' + row * 16
        yield f'split-{width}', indexed + struct.pack('<7' + fmt, 0, 1, restart, 2, 3, restart, 0), b'\x01' + bytes(clear) * 256

    high = bytes([1, 2, 5, 0, 4, 2]) + tiles[6:] + bytes(248 * 8) + struct.pack('<8f', *quad)
    yield 'high-indices', high + struct.pack('<4H', 256, 257, 258, 259), b'\x01' + row * 16

    overlap = bytearray(tiles)
    overlap[0] = 2
    overlap[21] = 2
    yield 'overlap', bytes(overlap), b'\x01' + (bytes([32, 255, 0, 255]) * 8 + bytes(clear) * 8) * 16
    shared = bytearray(tiles)
    shared[25] = 255
    yield 'shared-color', bytes(shared), b'\x01' + red * 256
    for offset, bad in [(0, 0), (1, 0), (8, 17), (15, 1), (17, 2), (20, 252), (25, 0)]:
        invalid = bytearray(tiles)
        invalid[offset] = bad
        yield f'invalid-{offset}', bytes(invalid), b'\x00'
    yield 'short', tiles[:-4], b'\x00'
    yield 'nan', tiles[:-4] + struct.pack('<f', float('nan')), b'\x00'


def main() -> None:
    requests = list(cases())
    for name, path in [('oracle', corpus.SCRATCH / 'oracle'), ('candidate', corpus.CANDIDATE)]:
        peer = Peer(name, path, 30, 1025)
        try:
            peer.handshake()
            for label, request, expected in requests:
                actual = peer.ask(request)
                if actual != expected:
                    raise ValueError(f'{name} {label}: expected {expected.hex()} got {actual.hex()}')
            peer.finish()
        finally:
            peer.stop()
    pixels = sum(len(reply) // 4 for _, _, reply in requests)
    print(f'anchor {len(requests)} exact replies, {pixels} RGBA pixels')


if __name__ == '__main__':
    main()
