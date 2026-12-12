import base64
from contextlib import ExitStack
import hashlib
import struct
import sys

from browser import browser
from corpus import Peer, ROOT, WORK, seen, unpack


def observations(reply: bytes) -> list[dict[str, str | int]]:
    if reply[:2] != bytes([1, 3]):
        raise ValueError('expected three frames')
    offset = 2
    result = []
    for _ in range(3):
        pts, x, y, width, height, depth = struct.unpack_from('>q5I', reply, offset)
        offset += 44
        if x or y or depth != 8:
            raise ValueError('unexpected anchor frame')
        digest = hashlib.sha256()
        for divisor in (1, 2, 2):
            offset += 4
            size = ((width + divisor - 1) // divisor) * ((height + divisor - 1) // divisor)
            digest.update(reply[offset:offset + size])
            offset += size
        result.append(dict(timestamp=pts, width=width, height=height, format='I420', sha256=digest.hexdigest()))
    if offset != len(reply):
        raise ValueError('invalid frame record')
    return result


def main(box: str) -> None:
    streams, expected = [], []
    with ExitStack() as stack:
        oracle = Peer('oracle', WORK / box.replace('video-', 'oracle-'), 15, 32 << 20)
        stack.callback(oracle.stop)
        candidate = Peer('candidate', ROOT / '.work/tmp/target/x86_64-unknown-linux-musl/debug' / box, 15, 32 << 20)
        stack.callback(candidate.stop)
        oracle.handshake()
        candidate.handshake()
        for profile, data in seen(box):
            reply = oracle.ask(data)
            if candidate.ask(data) != reply:
                raise ValueError(f'{profile}: source and Rust differ')
            expected.append(observations(reply))
            codec = profile.replace('_', '.').replace('04m', '04M')
            streams.append(dict(name=profile, codec=codec, packets=[
                base64.b64encode(packet).decode('ascii') for packet in unpack(data)]))
        candidate.finish()
        oracle.finish()
    if not streams:
        raise ValueError(box)
    for stream, wanted, actual in zip(streams, expected, browser(streams), strict=True):
        if actual != wanted:
            raise ValueError(f"{stream['name']}: browser {actual}, native {wanted}")
    print(f'{box} frozen VideoDecoder matched {len(streams) * 3} frames in {len(streams)} streams')


if __name__ == '__main__':
    main(sys.argv[1])
