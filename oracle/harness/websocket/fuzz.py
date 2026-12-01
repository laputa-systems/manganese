#!/usr/bin/env -S python3 -B
import os
import pathlib
import random
import struct
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
import fuzzdriver
from cases import accept, binary, close_frame, compressor, continuation, deflate, frame, ping, pong, text
from wire import encode

os.chdir(pathlib.Path(__file__).resolve().parents[3])
seed, cases = fuzzdriver.budget()
rng = random.Random(seed)


def payload(size, alphabet):
    return bytes(rng.choice(alphabet) for _ in range(size))


def random_frame():
    kind = rng.randrange(10)
    size = rng.choice([0, 1, 2, 5, 40, 125, 126, 127, 999, 1000, 1001, 4096]) if rng.randrange(3) == 0 else rng.randrange(0, 80)
    if kind == 0:
        return text(payload(size, range(0x20, 0x7f)))
    if kind == 1:
        return binary(payload(size, range(0, 256)))
    if kind == 2:
        return text(payload(size, [0xc3, 0xa9, 0xff, 0x80, 0x61]))
    if kind == 3:
        return ping(payload(min(size, 125), range(0x20, 0x7f)))
    if kind == 4:
        return pong(payload(min(size, 125), range(0x20, 0x7f)))
    if kind == 5:
        code = rng.choice([None, 0, 999, 1000, 1001, 1002, 1003, 1005, 1006, 1007, 1009, 1011, 1013, 1014, 1015, 3000, 4999, 5000, 65535])
        reason = payload(rng.randrange(0, 20), [0x61, 0x62, 0xc3, 0xa9, 0xff])
        return close_frame(code, reason)
    if kind == 6:
        body = payload(rng.randrange(0, 3000), range(0, 256))
        cut = rng.randrange(0, len(body) + 1)
        return text(body[:cut], False) + continuation(body[cut:], True)
    if kind == 8:
        body = payload(size, range(0x20, 0x7f))
        return frame(True, 1, deflate(body, compressor()), rsv1=True)
    if kind == 9:
        body = payload(size, range(0, 256))
        cut = rng.randrange(0, len(body) + 1)
        stream = compressor()
        whole = deflate(body, stream)
        split = rng.randrange(0, len(whole) + 1)
        return frame(False, 2, whole[:split], rsv1=True) + continuation(whole[split:], True)
    return frame(True, 1, b'')


def generate(oracle):
    pieces = [random_frame() for _ in range(rng.randrange(1, 5))]
    response = accept() if rng.randrange(3) else accept([('Sec-WebSocket-Protocol', 'chat')])
    if rng.randrange(3) == 0:
        response = accept([('Sec-WebSocket-Extensions', 'permessage-deflate')])
    elif rng.randrange(4) == 0:
        response = accept([('Sec-WebSocket-Extensions', 'permessage-deflate; server_no_context_takeover; client_no_context_takeover')])
    case = {'url': 'ws://ws1.test/fuzz', 'origin': 'http://origin.test', 'user_agent': 'Fuzz/1.0', 'accept_language': 'en-US,en;q=0.9',
            'end': rng.choice(['close', 'close', 'reset', 'hang'])}
    flattened = b''.join(pieces)
    cuts, start = [], 0
    while start < len(flattened):
        step = rng.choice([1, 2, 7, 100, 999, 1000, 1001, 4000, 16384])
        cuts.append(flattened[start:start + step])
        start += step
    case['segments'] = [response] + cuts
    if rng.randrange(4) == 0:
        code = rng.choice([999, 1000, 1005, 1006, 1014, 3000, 5000])
        case['actions'] = [('send', True, rng.choice([1, 2]), payload(rng.randrange(0, 40), [0x61, 0xc3, 0xff]))]
        if rng.randrange(2):
            case['actions'].append(('close', code, payload(rng.randrange(0, 10), [0x61, 0xff])))
    if rng.randrange(5) == 0:
        case['subprotocols'] = ['chat']
    return encode(case)


fuzzdriver.run('websocket', seed, cases, generate)
