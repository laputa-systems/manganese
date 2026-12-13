import sys
from contextlib import ExitStack
from pathlib import Path

import corpus

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from fuzzdriver import Peer


def main() -> None:
    texels = [bytes([i*18, 255-i*13, 32+i, i*17]) for i in range(15)]
    clear = bytes([17, 0, 64, 232])
    header = bytes([3,5,0,0,16,16]) + clear + b''.join(texels)
    with ExitStack() as stack:
        peers = []
        for role, path in [('browser', corpus.SCRATCH / 'oracle'), ('rust', corpus.CANDIDATE)]:
            peer = Peer(role, path, 30, 1025)
            stack.callback(peer.stop)
            peer.handshake()
            peers.append(peer)
        for mask in range(4):
            for full in (False, True):
                draws = bytes([mask]) + corpus.QUAD[1:7]
                if full:
                    draws += bytes([mask]) + corpus.QUAD[8:]
                expected = bytearray([1])
                for y in range(16):
                    for x in range(16):
                        u = 15-x if mask & 1 else x
                        v = 15-y if mask & 2 else y
                        index = (2*v+1)*5//32 * 3 + (2*u+1)*3//32
                        expected.extend(texels[index] if full or x+y < 15 else clear)
                for peer in peers:
                    if peer.ask(header + draws) != expected:
                        raise ValueError(f'{peer.role} differs for {mask=} {full=}')
        for peer in peers:
            peer.finish()
    print('anchor 8 exact readbacks, 2048 RGBA pixels')


if __name__ == '__main__':
    main()
