#!/usr/bin/env -S python3 -B
"""Structured fuzz driver for the http-cache box.

Each case is a fresh MGB1 record built from the declared seam: freshness and
age, validators and conditionals, unsafe methods, Vary, ranges, load flags,
storage limits, backend faults, network errors and restart. The generator only
emits inputs the seam defines, so a difference is a candidate defect rather
than an out-of-domain combination.
"""

import pathlib
import random
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
import fuzzdriver
import wire

SEED, CASES = fuzzdriver.budget()
RNG = random.Random(SEED)

SECOND = 1_000_000
URLS = ['http://c.test/a', 'http://c.test/b', 'http://c.test/c', 'http://c.test/d?x=1', 'https://c.test/e']
STATUSES = ['HTTP/1.1 200 OK', 'HTTP/1.1 203 Non-Authoritative Information', 'HTTP/1.1 301 Moved Permanently',
            'HTTP/1.1 302 Found', 'HTTP/1.1 404 Not Found', 'HTTP/1.1 410 Gone']
DIRECTIVES = ['max-age=60', 'max-age=0', 'max-age=1', 'no-cache', 'no-store', 'must-revalidate',
              'max-age=60, must-revalidate', 'max-age=10, stale-while-revalidate=30',
              'max-age=10, stale-while-revalidate=30, must-revalidate', 'private, max-age=60',
              'no-cache="X-Keep"', 'max-age=60, immutable']
DATES = ['Wed, 26 Nov 2026 00:00:00 GMT', 'Wed, 26 Nov 2026 00:01:00 GMT', 'Wed, 26 Nov 2026 00:10:00 GMT',
         'Thu, 27 Nov 2026 00:00:00 GMT']
BODIES = ['', 'x', 'hello', 'abcdefghij', '0123456789' * 6]
CONDITIONALS = [[], [('If-None-Match', '"e"')], [('If-None-Match', '"x"')],
                [('If-Modified-Since', DATES[0])], [('If-Modified-Since', DATES[3])],
                [('If-None-Match', '"e"'), ('If-Modified-Since', DATES[0])], [('If-None-Match', '')],
                [('If-Match', '"e"')], [('If-Unmodified-Since', DATES[0])],
                [('Cache-Control', 'no-cache')], [('Cache-Control', 'max-age=0')], [('Pragma', 'no-cache')]]
RANGES = ['bytes=0-0', 'bytes=1-3', 'bytes=2-', 'bytes=-2', 'bytes=3-9', 'bytes=9-10', 'bytes=1-3,4-5',
          'items=1-2', 'bytes=x-y']
LOADS = [0, 0, 0, wire.BYPASS, wire.VALIDATE, wire.DISABLE, wire.ONLY_FROM_CACHE,
         wire.ASYNC_REVALIDATION, wire.BYPASS_ASYNC]


def ok(headers=(), body='hello'):
    return wire.response('HTTP/1.1 200 OK', [('Content-Length', str(len(body)))] + list(headers), body)


def not_modified(headers=()):
    return wire.response('HTTP/1.1 304 Not Modified', list(headers), '')


def partial(headers=(), body='ell'):
    return wire.response('HTTP/1.1 206 Partial Content', list(headers), body)


def any_status(body=None):
    status = RNG.choice(STATUSES)
    if body is None:
        body = RNG.choice(['', 'x', 'hello']) if status.endswith('200 OK') or '203' in status else ''
    return wire.response(status, [('Content-Length', str(len(body)))], body)


def cache_headers(directive=None, etag=True):
    headers = [('Cache-Control', directive or RNG.choice(DIRECTIVES))]
    if etag:
        headers.append(('ETag', RNG.choice(['"e"', '"f"'])))
        headers.append(('Last-Modified', RNG.choice(DATES[:2])))
        headers.append(('Date', DATES[0]))
    return headers


def freshness():
    headers = cache_headers()
    if RNG.randrange(4) == 0:
        headers.append(('Expires', RNG.choice(DATES)))
    if RNG.randrange(5) == 0:
        headers.append(('Age', RNG.choice(['0', '5', '90', 'abc'])))
    if RNG.randrange(5) == 0:
        headers.append(('Vary', RNG.choice(['Accept-Encoding', 'Accept-Encoding, Accept-Language'])))
    status = RNG.choice(STATUSES)
    body = RNG.choice(BODIES) if status.endswith('200 OK') or '203' in status else RNG.choice(['', 'err'])
    first = wire.response(status, [('Content-Length', str(len(body)))] + headers, body)
    if RNG.randrange(2):
        second = not_modified([('X-New', '1')])
    else:
        second = ok([('Cache-Control', RNG.choice(DIRECTIVES))], RNG.choice(BODIES))
    return [wire.setup(RNG.choice([20_000, 64_000, 1 << 20])),
            wire.request(RNG.choice(URLS), 'GET', responses=[first]),
            wire.advance(RNG.choice([0, SECOND, 5 * SECOND, 30 * SECOND, 61 * SECOND])),
            wire.request(RNG.choice(URLS), 'GET', responses=[second]),
            wire.entries()]


def conditionals():
    url = RNG.choice(URLS)
    stored = cache_headers(RNG.choice(['max-age=60', 'max-age=1', 'no-cache']))
    return [wire.setup(1 << 20),
            wire.request(url, 'GET', responses=[ok(stored)]),
            wire.advance(RNG.choice([0, 2 * SECOND, 61 * SECOND])),
            wire.request(url, 'GET', RNG.choice([0, 0, wire.VALIDATE, wire.ONLY_FROM_CACHE]),
                         headers=RNG.choice(CONDITIONALS),
                         responses=[RNG.choice([not_modified([('X-New', '1')]),
                                                ok([('Cache-Control', 'max-age=60')], 'new'),
                                                wire.response('HTTP/1.1 500 Internal Server Error',
                                                              [('Content-Length', '3')], 'err')])]),
            wire.entries()]


def methods():
    url = RNG.choice(URLS)
    method = RNG.choice(['POST', 'PUT', 'DELETE', 'PATCH', 'HEAD', 'OPTIONS'])
    load = RNG.choice([0, 0, wire.BYPASS, wire.DISABLE])
    status = RNG.choice(['HTTP/1.1 200 OK', 'HTTP/1.1 302 Found', 'HTTP/1.1 404 Not Found',
                         'HTTP/1.1 500 Internal Server Error'])
    body = 'x' if method in ('POST', 'PUT', 'PATCH') else ''
    second = wire.response(status, [('Content-Length', str(len(body)))], body)
    ops = [wire.setup(1 << 20)]
    if RNG.randrange(2):
        ops.append(wire.request(url, 'GET', responses=[ok([('Cache-Control', 'max-age=60')])]))
    ops.append(wire.request(url, method, load, body=body, responses=[second]))
    ops.append(wire.request(url, 'GET', responses=[ok([('Cache-Control', 'max-age=60')], 'after')]))
    ops.append(wire.entries())
    return ops


def vary():
    url = RNG.choice(URLS)
    fields = RNG.choice(['Accept-Encoding', 'Accept-Encoding, Accept-Language', '*', 'Authorization'])
    stored = cache_headers('max-age=60')
    stored.append(('Vary', fields))
    def values():
        values = []
        for field in fields.split(', '):
            if field == '*':
                continue
            if RNG.randrange(3):
                values.append((field, RNG.choice(['gzip', 'br', 'en', 'fr'])))
        return values
    return [wire.setup(1 << 20),
            wire.request(url, 'GET', headers=values(), responses=[ok(stored)]),
            wire.request(url, 'GET', headers=values(), responses=[not_modified([])]),
            wire.request(url, 'GET', headers=values(), responses=[ok(stored, 'new')]),
            wire.entries()]


def ranges():
    url = RNG.choice(URLS)
    value = RNG.choice(RANGES)
    ops = [wire.setup(1 << 20)]
    shape = RNG.randrange(5)
    if shape == 0:
        ops.append(wire.request(url, 'GET', responses=[ok([('Cache-Control', 'max-age=60'), ('Accept-Ranges', 'bytes')])]))
        ops.append(wire.request(url, 'GET', headers=[('Range', value)],
                                responses=[ok([('Cache-Control', 'max-age=60')])]))
    elif shape == 1:
        ops.append(wire.request(url, 'GET', headers=[('Range', value)],
                                responses=[RNG.choice([ok([('Cache-Control', 'max-age=60')]),
                                                       partial([('Content-Length', '5'),
                                                                ('Content-Range', 'bytes 1-3/5')]),
                                                       not_modified([])])]))
    elif shape == 2:
        ops.append(wire.request(url, 'GET', wire.BYPASS, headers=[('Range', value)],
                                responses=[ok([('Cache-Control', 'max-age=60')])]))
    elif shape == 3:
        ops.append(wire.request(url, 'GET', responses=[ok([('Cache-Control', 'max-age=60')])]))
        ops.append(wire.request(url, 'GET', wire.ONLY_FROM_CACHE, headers=[('Range', value)]))
    else:
        ops.append(wire.request(url, 'HEAD', headers=[('Range', value)],
                                responses=[ok([('Cache-Control', 'max-age=60')])]))
    ops.append(wire.entries())
    return ops


def loads():
    url = RNG.choice(URLS)
    load = RNG.choice(LOADS)
    headers = cache_headers(RNG.choice(['max-age=60', 'max-age=10, stale-while-revalidate=30']))
    if RNG.randrange(2):
        return [wire.setup(1 << 20),
                wire.request(url, 'GET', responses=[ok(headers)]),
                wire.request(url, 'GET', load, responses=[not_modified([])]),
                wire.entries()]
    return [wire.setup(RNG.choice([20_000, 1 << 20]), RNG.choice([0, 0, 1])),
            wire.request(url, 'GET', load, responses=[ok(headers, 'first')]),
            wire.request(url, 'GET', responses=[ok([], 'second')]),
            wire.entries()]


def faults():
    kind = RNG.choice([wire.OPEN_OR_CREATE, wire.OPEN, wire.CREATE, wire.DOOM, wire.ENTRY_DOOM,
                       wire.READ_META, wire.WRITE_META, wire.READ_BODY, wire.WRITE_BODY])
    stream = 1 if kind in (wire.READ_BODY, wire.WRITE_BODY) else 0
    error = -401 if kind in (wire.READ_BODY, wire.READ_META, wire.WRITE_BODY, wire.WRITE_META) else -412
    fault = wire.fault(kind, stream=stream, error_code=error)
    url = RNG.choice(URLS)
    if RNG.randrange(2):
        return [wire.setup(1 << 20), fault,
                wire.request(url, 'GET', responses=[ok([('Cache-Control', 'max-age=60')])]),
                wire.entries(),
                wire.request(url, 'GET', responses=[ok([('Cache-Control', 'max-age=60')], 'again')]),
                wire.entries()]
    return [wire.setup(1 << 20),
            wire.request(url, 'GET', responses=[ok([('Cache-Control', 'max-age=60')])]),
            fault,
            wire.request(url, 'GET'),
            wire.entries()]


def storage():
    url = RNG.choice(URLS)
    budget = RNG.choice([20_000, 64_000, 200_000, 1 << 20])
    size = RNG.choice([0, 1, 5, 100, budget // 16, budget // 8, budget // 4])
    body = 'x' * size
    headers = [('Content-Length', str(size)), ('Cache-Control', RNG.choice(['max-age=60', 'no-store']))]
    for _ in range(RNG.randrange(3)):
        headers.append((RNG.choice(['Set-Cookie', 'Connection', 'Keep-Alive', 'Strict-Transport-Security',
                                    'X-Keep', 'Trailer', 'Transfer-Encoding']), RNG.choice(['v', 'timeout=5'])))
    return [wire.setup(budget),
            wire.request(url, 'GET', responses=[wire.response(RNG.choice(STATUSES), headers, body)]),
            wire.entries(),
            wire.request(url, 'GET', responses=[ok([], 'after')]),
            wire.entries()]


def eviction():
    budget = RNG.choice([200_000, 500_000])
    body = RNG.choice([20_000, 40_000])
    count = RNG.choice([6, 8, 10])
    ops = [wire.setup(budget)]
    for index in range(count):
        ops.append(wire.request(f'http://c.test/{index}', 'GET',
                                responses=[ok([('Cache-Control', 'max-age=600')], 'x' * body)]))
    ops.extend([wire.request('http://c.test/0', 'GET'), wire.entries()])
    return ops


def restart():
    first = ok([('Cache-Control', 'max-age=60')])
    return [wire.setup(1 << 20),
            wire.request(RNG.choice(URLS), 'GET', responses=[first]),
            wire.restart(),
            wire.request(RNG.choice(URLS), 'GET', responses=[first]),
            wire.entries()]


def network():
    url = RNG.choice(URLS)
    if RNG.randrange(2):
        return [wire.setup(1 << 20), wire.request(url, 'GET', responses=[wire.error(RNG.choice([-100, -101, -2, -7]))]),
                wire.entries()]
    return [wire.setup(1 << 20),
            wire.request(url, 'GET', responses=[ok([('Cache-Control', 'max-age=1'), ('ETag', '"e"')])]),
            wire.advance(2 * SECOND),
            wire.request(url, 'GET', responses=[wire.error(RNG.choice([-100, -101, -2, -7]))]),
            wire.entries()]


def merges():
    url = RNG.choice(URLS)
    return [wire.setup(1 << 20),
            wire.request(url, 'GET', responses=[wire.response('HTTP/1.1 200 OK', [
                ('Content-Length', '5'), ('Cache-Control', 'max-age=1'), ('ETag', '"e"'),
                ('Content-Type', 'text/plain'), ('X-Kept', 'old'), ('X-Gone', 'old'),
                ('Content-Location', '/old'), ('X-Content-Foo', 'old')], 'hello')]),
            wire.advance(2 * SECOND),
            wire.request(url, 'GET', responses=[wire.response('HTTP/1.1 304 Not Modified', [
                ('X-Gone', 'new'), ('Content-Type', 'text/html'), ('X-Content-Foo', 'new'),
                ('Content-Length', '9'), ('ETag', '"f"'), ('Cache-Control', 'max-age=60')], '')]),
            wire.entries(), wire.request(url, 'GET')]


BUILDERS = [freshness, freshness, conditionals, conditionals, methods, vary, ranges, ranges, loads, faults,
            storage, eviction, restart, network, merges]


def generate(_oracle):
    ops = RNG.choice(BUILDERS)()
    if ops[-1][0] == wire.RESTART:
        ops.append(wire.request(RNG.choice(URLS), 'GET', responses=[ok([('Cache-Control', 'max-age=60')])]))
    return wire.record(ops)


fuzzdriver.run('http-cache', SEED, CASES, generate)
