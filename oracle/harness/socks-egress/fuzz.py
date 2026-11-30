#!/usr/bin/env -S python3 -B
import os
import pathlib
import random
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
import fuzzdriver
from cases import METHOD_OK, REPLY_IPV4, random_case, segment
from wire import MAX_SEGMENT, encode

os.chdir(pathlib.Path(__file__).resolve().parents[3])
seed, cases = fuzzdriver.budget()
rng = random.Random(seed)
SPECIAL = [b'\x00', b'\x01', b'\x03', b'\x04', b'\x05', b'\xff', METHOD_OK, REPLY_IPV4, b'\x05\x00\x00\x03']


def mutate(data):
    data = bytearray(data)
    for _ in range(rng.randrange(1, 4)):
        choice = rng.randrange(5)
        if not data or choice == 0:
            point = rng.randrange(len(data) + 1)
            data[point:point] = rng.choice(SPECIAL)
        elif choice == 1:
            data[rng.randrange(len(data))] ^= 1 << rng.randrange(8)
        elif choice == 2:
            start = rng.randrange(len(data))
            del data[start:start + rng.randrange(1, 8)]
        elif choice == 3:
            data = data[:rng.randrange(len(data) + 1)]
        else:
            data[rng.randrange(len(data))] = rng.randrange(256)
    return bytes(data)


def generate(oracle):
    case = random_case(rng)
    if rng.randrange(2):
        relay = b''.join(case['segments']) if rng.randrange(2) else METHOD_OK + REPLY_IPV4
        case['segments'] = segment(mutate(relay)[:4 * MAX_SEGMENT], rng)
    return encode(case)


fuzzdriver.run('socks-egress', seed, cases, generate)
