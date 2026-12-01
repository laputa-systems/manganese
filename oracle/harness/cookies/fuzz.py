#!/usr/bin/env -S python3 -B
import pathlib
import random
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
import fuzzdriver
import wire

SEED, CASES = fuzzdriver.budget()
rng = random.Random(SEED)

URLS = [
    'https://a.example.com/x',
    'https://sub.example.com/dir/page',
    'https://example.com/',
    'http://a.example.com/x',
    'http://localhost:8080/a/b',
    'https://a.example.co.uk/x',
    'https://top.test/x',
    'https://a.top.test/x',
]
NAMES = ['a', 'b', 'c', 'session', '__Host-a', '__Secure-b', '__Http-c', '__Host-Http-d', 'foo bar', '']
VALUES = ['1', '2', '', 'x=y', 'hello world', 'café', 'A' * 40]
PATHS = ['/', '/a', '/a/b', '/other', '/a b', '']
DOMAINS = ['example.com', '.example.com', 'sub.example.com', 'other.com', 'example.co.uk', '']
MAX_AGES = ['0', '1', '60', '-1', 'abc', '9223372036854775808', '-9223372036854775809']
EXPIRES = ['Wed, 09 Jun 2021 10:18:14 GMT', 'Thu, 01 Jan 1970 00:00:00 GMT', 'not a date', '1 Jan 70 00:00:00']
SITES = ['https://top.test', 'https://other.test', 'https://a.example.com']


def line():
    parts = [rng.choice(NAMES) + '=' + rng.choice(VALUES)]
    chosen = set()
    for _ in range(rng.randrange(0, 5)):
        kind = rng.randrange(9)
        if kind in chosen and rng.randrange(2):
            continue
        chosen.add(kind)
        if kind == 0:
            parts.append('Path=' + rng.choice(PATHS))
        elif kind == 1:
            parts.append('Domain=' + rng.choice(DOMAINS))
        elif kind == 2:
            parts.append('Max-Age=' + rng.choice(MAX_AGES))
        elif kind == 3:
            parts.append('Expires=' + rng.choice(EXPIRES))
        elif kind == 4:
            parts.append('Secure')
        elif kind == 5:
            parts.append('HttpOnly')
        elif kind == 6:
            parts.append('SameSite=' + rng.choice(['Lax', 'Strict', 'None', 'weird', '']))
        elif kind == 7:
            parts.append('Priority=' + rng.choice(['High', 'Low', 'Medium', 'bogus']))
        elif kind == 8 and rng.randrange(2):
            parts.append('Partitioned')
            if 'Secure' not in parts:
                parts.append('Secure')
    return '; '.join(parts)


def key():
    return (rng.choice(SITES), bool(rng.randrange(2)))


def flags():
    return (1 if rng.randrange(2) else 0) | (2 if rng.randrange(2) else 0) | (4 if rng.randrange(2) else 0)


def generate(_oracle):
    ops = []
    inserted = 0
    for _ in range(rng.randrange(1, 11)):
        kind = rng.randrange(10)
        url = rng.choice(URLS)
        if kind == 0:
            ops.append(wire.create(url, line(), rng.choice(['http', 'script', 'other']), key() if rng.randrange(3) == 0 else None))
        elif kind == 1:
            if inserted and rng.randrange(2):
                ops.append(wire.advance(rng.randrange(1, 4) * 1_000_000))
            ops.append(wire.insert(url, line(), rng.choice(['http', 'script', 'other']), key() if rng.randrange(3) == 0 else None, flags(), rng.randrange(4)))
            inserted += 1
        elif kind == 2:
            mode = rng.randrange(3)
            ops.append(wire.get(url, flags(), rng.randrange(4), mode, key() if mode == 2 else None))
        elif kind == 3:
            ops.append(wire.get_all())
        elif kind == 4:
            ops.append(wire.advance(rng.choice([1, 2, 60, 3600, 86_400]) * 1_000_000))
        elif kind == 5:
            ops.append(wire.reopen())
        elif kind == 6:
            ops.append(wire.delete_all())
        elif kind == 7:
            ops.append(wire.delete(rng.choice(NAMES), rng.choice(['example.com', '.example.com', 'a.example.com']), rng.choice(PATHS), rng.choice([80, 443]), rng.choice([1, 2]), rng.choice(VALUES), key()))
        elif kind == 8:
            ops.append(wire.get(url, flags(), rng.randrange(4), 1))
        else:
            ops.append(wire.create(url, line(), 'http', key()))
    if not ops:
        ops.append(wire.get_all())
    return wire.record(ops)


fuzzdriver.run('cookies', SEED, CASES, generate)
