#!/usr/bin/env -S python3 -B
"""Structured fuzz driver for the net-policy box.

Each case is a fresh MGB1 record built from the declared seam: scripted
content settings patterns, third-party blocking, the scheme allowlists,
storage access grants and overrides, session-only rules, delete-on-exit,
legacy access/scope and the request metadata. The generator only emits inputs
the seam defines, so a difference is a candidate defect rather than an
out-of-domain combination.
"""

import pathlib
import random
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
import fuzzdriver
import wire

SEED, CASES = fuzzdriver.budget()
RNG = random.Random(SEED)

SCHEMES = ['http', 'https']
HOSTS = ['foo.com', 'www.foo.com', 'other.com', 'example.com', 'www.corp.example.com', 'unrelated.com',
         '127.0.0.1', 'a.b.example.co.uk']
PATTERNS = ['*', 'foo.com', '[*.]foo.com', '[*.]example.com', 'example.com', 'https://foo.com',
            'http://foo.com', 'https://[*.]example.com', 'foo.com:8080', 'http://foo.com:8080',
            'other.com', '[*.]corp.example.com']
SECONDARIES = ['*', 'foo.com', 'other.com', 'https://other.com', '[*.]example.com', 'example.com',
               'http://foo.com']
SETTINGS = [wire.ALLOW, wire.BLOCK, wire.SESSION_ONLY]
SOURCES = [wire.NONE, wire.PREF, wire.POLICY, wire.DEFAULT, wire.WEBUI, wire.TESTS, wire.SUPERVISED]
TYPES = [wire.STORAGE_ACCESS, wire.TOP_LEVEL_STORAGE_ACCESS, wire.FEDERATED_IDENTITY_SHARING]
OVERRIDES = [0, wire.STORAGE_ACCESS_GRANT, wire.STORAGE_ACCESS_GRANT_HEADER, wire.TOP_LEVEL_STORAGE_ACCESS_GRANT,
             wire.FORCE_DISABLE_THIRD_PARTY, wire.FORCE_ENABLE_THIRD_PARTY, wire.SANDBOX_SAME_SITE_NONE,
             wire.STORAGE_ACCESS_GRANT | wire.TOP_LEVEL_STORAGE_ACCESS_GRANT,
             wire.FORCE_DISABLE_THIRD_PARTY | wire.FORCE_ENABLE_THIRD_PARTY]


def url(host=None):
    return f'{RNG.choice(SCHEMES)}://{host or RNG.choice(HOSTS)}/path'


def random_rule(kind=None):
    content_type = RNG.choice(TYPES) if kind is None else kind
    setting = RNG.choice(SETTINGS)
    if content_type in (wire.LEGACY_COOKIE_ACCESS, wire.LEGACY_COOKIE_SCOPE) and setting == wire.SESSION_ONLY:
        setting = RNG.choice([wire.ALLOW, wire.BLOCK])
    expiration = None
    lifetime = 0
    if RNG.randrange(4) == 0:
        expiration = RNG.choice([1_000_000, 50_000_000, 100_000_000, 200_000_000, 0, -1, -50_000_000])
        lifetime = max(1, expiration)
    return wire.rule(RNG.choice(PATTERNS), RNG.choice(SECONDARIES), setting, RNG.choice(SOURCES),
                     RNG.randrange(8) == 0, expiration, lifetime)


def setup_op():
    def schemes():
        return [RNG.choice(['chrome', 'chrome-extension', 'devtools', 'http', 'https'])
                for _ in range(RNG.randrange(3))]
    origins = []
    for _ in range(RNG.randrange(2)):
        sites = [url(host) for host in RNG.sample(HOSTS, RNG.randrange(3))]
        origins.append((f'chrome://{RNG.choice(["foo", "bar", "baz"])}', sites))
    return wire.setup(RNG.randrange(2) == 0, schemes(), schemes(), schemes(), origins)


def shapes():
    shape = RNG.randrange(8)
    ops = [setup_op()]
    if shape == 0:
        ops.append(wire.settings(wire.COOKIES, [random_rule(wire.COOKIES) for _ in range(RNG.randrange(5))]))
        for _ in range(RNG.randrange(4)):
            ops.append(wire.request(url(), RNG.choice(['', '', url()]), RNG.choice(['', url()]),
                                    RNG.choice([wire.UNSET, wire.NON_SECURE, wire.SECURE]),
                                    RNG.choice(OVERRIDES)))
    elif shape == 1:
        ops.extend([
            wire.settings(wire.COOKIES, [random_rule(wire.COOKIES) for _ in range(RNG.randrange(4))]),
            wire.domain(RNG.choice(['foo.com', '.foo.com', 'www.foo.com', 'other.com', '127.0.0.1']),
                        RNG.choice([wire.UNSET, wire.NON_SECURE, wire.SECURE])),
        ])
    elif shape == 2:
        content_type = RNG.choice(TYPES)
        ops.extend([
            wire.settings(wire.COOKIES, [wire.rule('*', '*', wire.ALLOW)]),
            wire.settings(content_type, [random_rule(content_type) for _ in range(RNG.randrange(3))]),
            wire.request(url(), RNG.choice(['', url()]), RNG.choice(['', url()]),
                         wire.NON_SECURE, RNG.choice([wire.STORAGE_ACCESS_GRANT, wire.TOP_LEVEL_STORAGE_ACCESS_GRANT,
                                                     wire.STORAGE_ACCESS_GRANT_HEADER, 0])),
        ])
    elif shape == 3:
        expiration = RNG.choice([1_000_000, 50_000_000, 0, -1])
        ops.extend([
            wire.settings(wire.COOKIES, [wire.rule('*', '*', RNG.choice(SETTINGS), wire.PREF, False, expiration,
                                                   max(1, expiration))]),
            wire.settings(wire.STORAGE_ACCESS, [wire.rule('foo.com', 'other.com', wire.ALLOW, wire.PREF, False,
                                                          expiration, max(1, expiration))]),
            wire.request(url('foo.com'), '', 'http://other.com', wire.NON_SECURE, wire.STORAGE_ACCESS_GRANT),
            wire.domain('foo.com', wire.SECURE),
        ])
    elif shape == 4:
        ops.extend([
            wire.settings(wire.COOKIES, [wire.rule('*', '*', wire.ALLOW)]),
            wire.request(RNG.choice(['ws://foo.com/c', 'wss://foo.com/c', url()]),
                         RNG.choice(['', 'https://foo.com']), RNG.choice(['', 'https://foo.com']),
                         wire.NON_SECURE),
        ])
    elif shape == 5:
        for content_type in (wire.LEGACY_COOKIE_ACCESS, wire.LEGACY_COOKIE_SCOPE):
            ops.append(wire.settings(content_type, [random_rule(content_type) for _ in range(RNG.randrange(3))]))
        for _ in range(RNG.randrange(3)):
            ops.append(wire.domain(RNG.choice(['foo.com', '.foo.com', 'www.foo.com', 'example.com', '']),
                                   RNG.choice([wire.UNSET, wire.NON_SECURE, wire.SECURE])))
    elif shape == 6:
        ops.extend([
            wire.settings(wire.COOKIES, [wire.rule('*', '*', wire.SESSION_ONLY, wire.PREF)]),
            wire.request(url(), '', RNG.choice(['', 'https://foo.com']), wire.NON_SECURE,
                         RNG.choice([0, wire.SANDBOX_SAME_SITE_NONE])),
            wire.domain(RNG.choice(['foo.com', 'other.com', 'example.com']), wire.SECURE),
        ])
    else:
        ops.append(wire.settings(wire.COOKIES, [random_rule(wire.COOKIES) for _ in range(RNG.randrange(6))]))
        ops.extend([wire.request(url()) for _ in range(RNG.randrange(3))])
    return ops


def generate(_oracle):
    return wire.record(shapes())


fuzzdriver.run('net-policy', SEED, CASES, generate)
