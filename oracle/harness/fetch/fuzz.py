#!/usr/bin/env -S python3 -B
"""Structured fuzz driver for the fetch box.

Each case is a fresh MGB1 record built from the declared seam: redirects and
their method/body rewrites, referrer policy, credential modes, cache modes,
priority, streaming uploads, cancellation at the connect, redirect and body
boundaries, and the cookie jar's request and response handling.

Every case keeps one scheme: scheme changes make requests third-party for the
cookie jar, and first-party enforcement belongs to the cookies box. A case is
either same-site, where hop hosts stay inside one site and cookies are seeded
and set freely, or cross-site, which carries no cookies at all. Redirect
responses carry `Cache-Control: no-store` and every hop has its own URL, so a
case never depends on the cache's reuse of a doomed redirect entry.
"""

import pathlib
import random
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
import fuzzdriver
import wire

SEED, CASES = fuzzdriver.budget()
RNG = random.Random(SEED)

MB = 1 << 20
METHODS = ['GET', 'GET', 'HEAD', 'POST', 'PUT', 'PATCH', 'DELETE']
CACHE_MODES = [wire.DEFAULT, wire.DEFAULT, wire.NO_STORE, wire.RELOAD,
               wire.NO_CACHE, wire.FORCE_CACHE, wire.ONLY_IF_CACHED]
CREDENTIALS = [wire.INCLUDE, wire.INCLUDE, wire.OMIT, wire.SAME_ORIGIN]
PRIORITIES = [0, 1, 2, 3, 3, 3, 4, 5]
REFERRER_POLICIES = list(range(8))
REDIRECT_CODES = [301, 302, 303, 307, 308]
ERRORS = [-101, -100, -2, -7, -12, -109, -102, -103, -106]
BODY_CHARS = 'abcdefghijklmnopqrstuvwxyz0123456789'
SAME_SITE_HOSTS = ['a.test', 'www.a.test', 'sub.a.test']
CROSS_SITE_HOSTS = ['a.test', 'b.test', 'c.test', 'secure.test', 'other.test']
COOKIE_LINES = [
    'a=1', 'b=2; Path=/', 'c=3; Max-Age=60', 'd=4; Domain=a.test',
    'e=5; Path=/dir', 'f=6', 'g=7; Max-Age=1', 'h=8; HttpOnly',
]


def ok(headers=(), body='hello'):
    return wire.response('HTTP/1.1 200 OK', [('Content-Length', str(len(body)))] + list(headers), body)


def redirect(code, location, headers=()):
    return wire.response(f'HTTP/1.1 {code} Redirect',
                         [('Location', location), ('Cache-Control', 'no-store')] + list(headers), '')


def cookie_line(url):
    return RNG.choice(COOKIE_LINES)


def build():
    scheme = RNG.choice(['http', 'https'])
    same_site = RNG.randrange(2) == 0
    pool = SAME_SITE_HOSTS if same_site else CROSS_SITE_HOSTS

    def host():
        return f'{scheme}://{RNG.choice(pool)}'

    base = f'{scheme}://{pool[0]}'
    ops = [wire.setup(RNG.choice([64_000, MB, MB]))]
    if same_site:
        for _ in range(RNG.randrange(0, 4)):
            ops.append(wire.cookie(f'{base}/', cookie_line(base)))

    method = RNG.choice(METHODS)
    cache_mode = RNG.choice(CACHE_MODES)
    credentials = RNG.choice(CREDENTIALS)
    priority = RNG.choice(PRIORITIES)
    chunks = []
    if method in ('POST', 'PUT', 'PATCH') or RNG.randrange(6) == 0:
        for _ in range(RNG.randrange(0, 4)):
            length = RNG.choice([0, 1, 3, 7, 20, 300, 5000])
            chunks.append(''.join(RNG.choice(BODY_CHARS) for _ in range(length)))
    chunked = RNG.randrange(4) == 0
    headers = []
    if RNG.randrange(2):
        headers.append(('Accept-Language', RNG.choice(['en', 'fr', 'de'])))
    if RNG.randrange(3) == 0:
        headers.append(('X-Test', RNG.choice(['one', 'two'])))
    if method in ('POST', 'PUT', 'PATCH'):
        headers.append(('Content-Type', 'text/plain'))
        if RNG.randrange(2):
            headers.append(('Origin', base))
    referrer = ''
    if RNG.randrange(2):
        referrer = RNG.choice([f'{base}/ref', f'{base}/ref?q=1', f'{base}/'])
    policy = RNG.choice(REFERRER_POLICIES)
    abort = 0
    abort_arg = 0
    kind = RNG.randrange(10)
    if kind == 0:
        abort = 1
    elif kind == 1:
        abort = 2
        abort_arg = RNG.choice([0, 1, 100, 4096, 4097, 9000])
    elif kind == 2:
        abort = 3
        cache_mode = wire.NO_STORE

    hops = RNG.randrange(0, 4)
    responses = []
    target = f'{base}/start'
    for index in range(hops):
        code = RNG.choice(REDIRECT_CODES)
        next_target = f'{host()}/hop{RNG.randrange(1000)}-{index}'
        extra = []
        if same_site and RNG.randrange(4) == 0:
            extra.append(('Set-Cookie', cookie_line(target)))
        if RNG.randrange(5) == 0:
            extra.append(('Referrer-Policy', RNG.choice(
                ['origin', 'same-origin', 'strict-origin-when-cross-origin',
                 'no-referrer', 'unsafe-url'])))
        location = next_target if RNG.randrange(3) else f'/rel{index}'
        responses.append(redirect(code, location, extra))
        target = next_target
        if RNG.randrange(12) == 0:
            responses.append(wire.error(RNG.choice(ERRORS)))
            break
    if abort == 3:
        responses = [wire.pending()]
    elif not responses or responses[-1][0:1] != bytes([wire.ERROR]):
        status = RNG.randrange(12)
        if status == 0:
            responses.append(wire.response('HTTP/1.1 304 Not Modified', [], ''))
        elif status == 1:
            responses.append(wire.response('HTTP/1.1 204 No Content', [], ''))
        elif status == 2:
            responses.append(ok([('X-Dup', 'one'), ('X-Dup', 'two')], 'okay'))
        elif status == 3:
            responses.append(wire.error(RNG.choice(ERRORS)))
        else:
            size = RNG.choice([0, 1, 5, 50, 5000, 10000])
            body = ''.join(RNG.choice(BODY_CHARS) for _ in range(size))
            extra = []
            if RNG.randrange(2):
                extra.append(('Cache-Control', RNG.choice(
                    ['max-age=60', 'max-age=1', 'no-store', 'no-cache', 'must-revalidate'])))
            if RNG.randrange(3) == 0:
                extra.append(('ETag', '"e"'))
            if same_site and RNG.randrange(4) == 0:
                extra.append(('Set-Cookie', cookie_line(target)))
            responses.append(wire.response('HTTP/1.1 200 OK',
                                           [('Content-Length', str(size))] + extra, body))
    ops.append(wire.request(f'{base}/start', method=method, cache=cache_mode,
                            credentials=credentials, headers=headers, chunks=chunks,
                            chunked=1 if chunked else 0, priority=priority, referrer=referrer,
                            referrer_policy=policy, abort=abort, abort_arg=abort_arg,
                            responses=responses))
    if RNG.randrange(5) == 0:
        ops.append(wire.entries())
    return wire.record(ops)


def generate(_oracle):
    return build()


fuzzdriver.run('fetch', SEED, CASES, generate)
