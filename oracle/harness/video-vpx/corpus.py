import os
import pathlib
import random
import struct
import sys
from collections.abc import Iterator

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent))
from fuzzdriver import Peer

ORACLE = '.work/tmp/video-vpx/oracle'
CANDIDATE = '.work/tmp/target/x86_64-unknown-linux-musl/debug/video-vpx'
STORE = pathlib.Path(os.environ.get('MANGANESE_STORE', pathlib.Path.home() / '.local/share/manganese/store')) / 'sha256'


def packets(data: bytes) -> Iterator[bytes]:
    while data:
        size = struct.unpack_from('>I', data)[0]
        packet = data[4:4 + size]
        if not packet or len(packet) != size:
            raise ValueError('invalid packet record')
        yield packet
        data = data[4 + size:]


def packet_record(packet: bytes) -> bytes:
    return struct.pack('>I', len(packet)) + packet


def encode_peer() -> Peer:
    return Peer('encoder', 'oracle/harness/video-vpx/encode', 30, 1 << 20)


def encoding_input(codec: int, profile: int, width: int, height: int, count: int,
                   quantizer: int, speed: int, pattern: int, seed: int) -> bytes:
    rng = random.Random(seed)
    out = bytearray((codec, profile, quantizer, speed, width, height, count))
    high = profile >= 2
    full = profile & 1
    cw, ch = (width, height) if full else ((width + 1) // 2, (height + 1) // 2)
    for frame in range(count):
        for plane, (w, h) in enumerate(((width, height), (cw, ch), (cw, ch))):
            for y in range(h):
                for x in range(w):
                    if pattern == 0:
                        value = (48 + plane * 42 + seed % 80 + frame * 3) % 256
                    elif pattern == 1:
                        value = (x * 3 + y * 5 + plane * 64 + frame * 9 + seed) % 256
                    elif pattern == 2:
                        value = 222 if ((x + frame * 2) // 9 ^ (y + plane * 3) // 7) & 1 else 36
                    else:
                        value = (x * 11 + y * 7 + frame * 4 + rng.randrange(64)) % 256
                    if high:
                        out.extend((value * 4 + (x + frame) % 4).to_bytes(2, 'little'))
                    else:
                        out.append(value)
    return bytes(out)


def encode(peer: Peer, codec: int, profile: int, width: int, height: int, count: int,
           quantizer: int, speed: int, pattern: int, seed: int) -> bytes:
    request = encoding_input(codec, profile, width, height, count, quantizer, speed, pattern, seed)
    result = peer.ask(request)
    if result[:1] != b'\x01' or len(list(packets(result[1:]))) != count:
        raise ValueError(f'encoding failed for {codec=} {profile=} {width=} {height=} {count=}')
    return bytes([codec]) + result[1:]


def lane_items(peer: Peer, lane: str) -> Iterator[tuple[str, bytes]]:
    rng = random.Random(1976 if lane == 'seen' else 9013)
    sizes = ((16, 16), (24, 19), (32, 32), (63, 35), (68, 66), (96, 48))
    for codec, profile in ((0, 0), (1, 0), (1, 1), (1, 2), (1, 3)):
        for pattern in range(4):
            for index, (width, height) in enumerate(sizes):
                count = 1 + (index + pattern) % 4
                quantizer = (4, 21, 35, 51)[(index + pattern) % 4]
                speed = (0, 3, 5)[index % 3]
                name = f'{codec}-{profile}-p{pattern}-{width}x{height}-q{quantizer}-{count}f'
                data = encode(peer, codec, profile, width, height, count, quantizer, speed,
                              pattern, rng.randrange(1 << 27))
                yield name, data
                if pattern == 2 and index == 3:
                    yield name + '-short-packet', data[:-1]
                    first = next(packets(data[1:]))
                    yield name + '-short-header', data[:1] + packet_record(first[:3])
        yield f'{codec}-{profile}-bad-marker', bytes([codec]) + packet_record(
            bytes([2 if lane == 'seen' else 4, profile, codec, 0, 23, 0, 0, 0]))
