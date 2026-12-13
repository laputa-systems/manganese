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
        request = bytes([129,1,0,0,16,16, 128,192,64,128, 255,0,255,255]) + corpus.QUAD
        expected = bytearray([1])
        for y in range(16):
            for x in range(16):
                red = (1 + (15.5-x)/16)/4
                green = (y+0.5)/16 * 3/8
                expected.extend([int(red*15+0.5)*17, int(green*15+0.5)*17, 68, 255])
        for peer in peers:
            actual = peer.ask(request)
            if actual != expected:
                i = next(i for i, pair in enumerate(zip(actual, expected)) if pair[0] != pair[1])
                raise ValueError(f'{peer.role} transformed byte {i}: {actual[i]} != {expected[i]}')
        clear = bytes([2,3,8,9])
        request = bytes([66,1,0,0,16,16]) + clear + bytes([255,0,0,128, 0,0,255,128])
        for flags in (4+8+16+32, 1+8+64):
            request += bytes([flags]) + corpus.QUAD[1:7] + bytes([flags]) + corpus.QUAD[8:]
        expected = bytearray([1])
        for y in range(16):
            for x in range(16):
                if 2 <= x < 10 and 3 <= y < 12:
                    src = [255,0,0,128] if x < 8 else [0,0,255,128]
                    expected.extend(round((s*128+d*127)/255) for s,d in zip(src, clear))
                else:
                    expected.extend([0,0,255,128] if x < 8 else [255,0,0,128])
        for peer in peers:
            if peer.ask(request) != expected:
                raise ValueError(f'{peer.role} differs on scissored depth and blending')
        detail = bytes(c for j in range(4) for i in range(4) for c in (0,0,i*64,j*64))
        request = bytes([36,4,0,0,16,16,0,0,0,0]) + detail[::-1] + corpus.QUAD
        expected = bytearray([1])
        for y in range(16):
            for x in range(16):
                s = ((x+0.5)/2-2) % 4
                t = 4-abs(((y+0.5)/2-2) % 8-4)
                phase = (s-0.5) % 4
                blue = 64*phase if phase <= 3 else 192*(4-phase)
                alpha = 64*min(3,max(0,t-0.5))
                expected.extend([(3-y//4)*64, (3-x//4)*64, int(blue), int(alpha)])
        for peer in peers:
            if peer.ask(request) != expected:
                raise ValueError(f'{peer.role} differs on dual texture gradients')
        for kind in range(6):
            indices = ([0,1,2,0,2,3], [0,1,3,2,2,2], [0,1,2,3,3,3])[kind%3]
            request = bytes([19]) + header[1:] + bytes([0,kind, 0,0, 16,0, 16,16, 0,16, *indices])
            expected = bytes([1]) + b''.join(
                texels[(2*y+1)*5//32 * 3 + (2*x+1)*3//32] for y in range(16) for x in range(16))
            for peer in peers:
                if peer.ask(request) != expected:
                    raise ValueError(f'{peer.role} differs on indexed quad {kind=}')
        request = bytes([225,1,0,0,16,16, 1,2,3,4, 40,80,120,255])
        for flags in (8, 42):
            request += bytes([flags]) + corpus.QUAD[1:7] + bytes([flags]) + corpus.QUAD[8:]
        expected = bytes([1]) + b''.join(
            bytes([80,80,80,255] if x < 8 else [60,60,120,255])
            for _ in range(16) for x in range(16))
        for peer in peers:
            if peer.ask(request) != expected:
                raise ValueError(f'{peer.role} differs on discard and depth')
        request = bytes([254,3,1,0,0,16,16]) + clear + b''.join(texels[:3]) + corpus.QUAD
        expected = bytearray([1])
        for y in range(16):
            for x in range(16):
                u = (2*x+17)/(79-2*x)
                expected.extend(texels[int(3*u)] if 3*abs(x+y-15) <= 32 else clear)
        for peer in peers:
            if peer.ask(request) != expected:
                raise ValueError(f'{peer.role} differs on perspective clipping')
        corners = [(4,4),(12,4),(12,12),(4,12)]
        for mode in range(6,14):
            request = bytes([17,1,0,0,16,16]) + clear + texels[0]
            request += bytes([0,mode, 4,4,12,4,12,12,4,12, 0,1,2,3,3,3])
            expected = bytearray([1])
            kind = (mode-6)%4
            for y in range(16):
                for x in range(16):
                    if kind == 0:
                        hit = any(abs(x+0.5-u) < 0.5+u/8 and abs(y+0.5-v) < 0.5+u/8 for u,v in corners)
                    else:
                        hit = (4 <= x < 12 and y in (3,11)) or (
                            4 <= y < 12 and ((kind >= 2 and x == 11) or (kind == 3 and x == 3)))
                    expected.extend(texels[0] if hit else clear)
            for peer in peers:
                if peer.ask(request) != expected:
                    raise ValueError(f'{peer.role} differs on {mode=}')
        request = bytes([253,65,1,0,0,16,16, 40,100,20,240, 100,50,200,180])
        for flags, state in [(12,[1,1,1,2,1,1,233]), (76,[0,1,0,0,1,0,54]), (44,[0,1,0,0,1,0,159])]:
            for triangle in (corpus.QUAD[1:7], corpus.QUAD[8:]):
                request += bytes([flags]) + triangle + bytes(state)
        expected = bytes([1]) + bytes([60,50,200,60])*256
        for peer in peers:
            if peer.ask(request) != expected:
                raise ValueError(f'{peer.role} differs on separate equations and write masks')
            peer.finish()
    print('anchor 28 exact readbacks, 7168 RGBA pixels')


if __name__ == '__main__':
    main()
