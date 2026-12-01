"""The http-cache corpus: records that drive the oracle's `net::HttpCache`
through one seam (key generation, freshness, validation, Vary, ranges,
invalidation, storage limits, faults and restart).

Each entry is a wire record in the same MGB1 format the harness and the
candidate speak. Cases are written as named records; `generate` splits them
into seen and holdout lanes.
"""

import wire

SECOND = 1_000_000
MINUTE = 60 * SECOND

GET = 'GET'
HEAD = 'HEAD'
POST = 'POST'
PUT = 'PUT'
DELETE = 'DELETE'
PATCH = 'PATCH'

A = 'http://c.test/a'
B = 'http://c.test/b'
C = 'http://c.test/c'
D = 'http://c.test/d?x=1'
E = 'https://c.test/e'

DATES = {
    'epoch': 'Thu, 01 Jan 1970 00:00:00 GMT',
    'base': 'Wed, 26 Nov 2026 00:00:00 GMT',
    'plus10': 'Wed, 26 Nov 2026 00:10:00 GMT',
    'plus1m': 'Wed, 26 Nov 2026 00:01:00 GMT',
    'next': 'Thu, 27 Nov 2026 00:00:00 GMT',
}

CASES = []


def add(name, ops):
    CASES.append((name, ops))


def response(status, headers=(), body=''):
    return wire.response(status, list(headers), body)


def ok(headers=(), body='hello'):
    return response('HTTP/1.1 200 OK', [('Content-Length', str(len(body)))] + list(headers), body)


def not_modified(headers=()):
    return response('HTTP/1.1 304 Not Modified', list(headers), '')


def partial(headers=(), body='ell'):
    return response('HTTP/1.1 206 Partial Content', list(headers), body)


def fresh_cases():
    statuses = [
        ('HTTP/1.1 200 OK', 'hello'),
        ('HTTP/1.1 203 Non-Authoritative Information', 'hello'),
        ('HTTP/1.1 301 Moved Permanently', ''),
        ('HTTP/1.1 302 Found', ''),
        ('HTTP/1.1 404 Not Found', 'no!'),
        ('HTTP/1.1 410 Gone', ''),
    ]
    directives = [
        'max-age=60',
        'max-age=0',
        'max-age=1',
        'no-cache',
        'no-store',
        'must-revalidate',
        'max-age=60, must-revalidate',
        'max-age=10, stale-while-revalidate=30',
        'max-age=10, stale-while-revalidate=30, must-revalidate',
        'private, max-age=60',
        'no-cache="X-Keep"',
        'max-age=60, immutable',
    ]
    advances = [0, 5 * SECOND, 30 * SECOND, 61 * SECOND]
    for status, body in statuses:
        for directive in directives:
            for advance in advances:
                for second in ('replace', 'merge'):
                    headers = [('Content-Length', str(len(body))), ('Cache-Control', directive), ('ETag', '"e"'),
                               ('Last-Modified', DATES['base']), ('Date', DATES['base']), ('X-Keep', 'v')]
                    if status == 'HTTP/1.1 301 Moved Permanently':
                        headers.append(('Location', '/b'))
                    second_headers = [('Content-Length', '3')] if second == 'replace' else []
                    second_response = (ok([('Cache-Control', directive), ('ETag', '"e"')], 'new')
                                       if second == 'replace' else not_modified([('X-New', '1')]))
                    add('fresh', [
                        wire.setup(1 << 20),
                        wire.request(A, GET, responses=[response(status, headers, body)]),
                        wire.advance(advance),
                        wire.request(A, GET, responses=[second_response]),
                        wire.entries(),
                    ])
                    last = second_response


def expires_cases():
    variants = [
        ([('Date', DATES['base']), ('Expires', DATES['plus1m'])], 30 * SECOND, True),
        ([('Date', DATES['base']), ('Expires', DATES['plus1m'])], 61 * SECOND, False),
        ([('Expires', DATES['plus1m'])], 30 * SECOND, True),
        ([('Expires', DATES['plus1m'])], 61 * SECOND, False),
        ([('Date', DATES['base']), ('Expires', DATES['epoch'])], 0, False),
        ([('Date', DATES['base']), ('Expires', DATES['base'])], 0, False),
        ([('Date', DATES['base']), ('Last-Modified', DATES['base'])], 1 * SECOND, False),
        ([('Date', DATES['plus10']), ('Last-Modified', DATES['base'])], 30 * SECOND, True),
        ([('Date', DATES['plus10']), ('Last-Modified', DATES['base'])], 61 * SECOND, False),
        ([('Date', DATES['base']), ('Last-Modified', DATES['next'])], 1 * SECOND, False),
        ([('Cache-Control', 'max-age=100'), ('Age', '90')], 5 * SECOND, True),
        ([('Cache-Control', 'max-age=100'), ('Age', '90')], 11 * SECOND, False),
        ([('Cache-Control', 'max-age=100'), ('Age', 'abc')], 5 * SECOND, True),
        ([('Cache-Control', 'max-age=100'), ('Age', '100')], 1 * SECOND, False),
    ]
    for headers, advance, _hit in variants:
        add('expires', [
            wire.setup(1 << 20),
            wire.request(A, GET, responses=[ok(headers)]),
            wire.advance(advance),
            wire.request(A, GET, responses=[not_modified([('X-New', '1')])]),
            wire.entries(),
        ])


def conditional_cases():
    stored = [('Cache-Control', 'max-age=60'), ('ETag', '"e"'), ('Last-Modified', DATES['base'])]
    requests = [
        [],
        [('If-None-Match', '"e"')],
        [('If-None-Match', '"x"')],
        [('If-Modified-Since', DATES['base'])],
        [('If-Modified-Since', DATES['next'])],
        [('If-None-Match', '"e"'), ('If-Modified-Since', DATES['base'])],
        [('If-None-Match', '')],
        [('If-Match', '"e"')],
        [('If-Unmodified-Since', DATES['base'])],
        [('If-Range', '"e"'), ('Range', 'bytes=1-3')],
        [('Cache-Control', 'no-cache')],
        [('Cache-Control', 'max-age=0')],
        [('Pragma', 'no-cache')],
    ]
    responses_for_second = [
        not_modified([('X-New', '1')]),
        not_modified([]),
        ok([('Cache-Control', 'max-age=60')], 'new'),
        response('HTTP/1.1 500 Internal Server Error', [('Content-Length', '3')], 'err'),
    ]
    for headers in requests:
        for second in responses_for_second:
            for load in (0, wire.VALIDATE, wire.ONLY_FROM_CACHE):
                add('conditional', [
                    wire.setup(1 << 20),
                    wire.request(A, GET, responses=[ok(stored)]),
                    wire.request(A, GET, load, headers=headers, responses=[second]),
                    wire.entries(),
                ])


def method_cases():
    for status, body in [('HTTP/1.1 200 OK', 'done'), ('HTTP/1.1 302 Found', ''),
                         ('HTTP/1.1 404 Not Found', 'no!'), ('HTTP/1.1 500 Internal Server Error', 'err')]:
        for method in (POST, PUT, DELETE, PATCH, HEAD, 'OPTIONS'):
            for load in (0, wire.BYPASS, wire.DISABLE):
                add('method', [
                    wire.setup(1 << 20),
                    wire.request(A, GET, responses=[ok([('Cache-Control', 'max-age=60')])]),
                    wire.request(A, method, load, body='x' if method in (POST, PUT, PATCH) else '',
                                 responses=[response(status, [('Content-Length', str(len(body)))], body)]),
                    wire.entries(),
                    wire.request(A, GET, responses=[ok([('Cache-Control', 'max-age=60')], 'after')]),
                ])


def head_cases():
    for second in (None, not_modified([]), ok([('Cache-Control', 'max-age=60')], 'newbody')):
        for advance in (0, 61 * SECOND):
            add('head', [
                wire.setup(1 << 20),
                wire.request(A, GET, responses=[ok([('Cache-Control', 'max-age=60'), ('ETag', '"e"')])]),
                wire.advance(advance),
                wire.request(A, HEAD, wire.NORMAL, responses=[second] if second else []),
                wire.entries(),
            ])
    add('head', [wire.setup(1 << 20), wire.request(A, HEAD, responses=[ok([('Cache-Control', 'max-age=60')])]), wire.entries()])
    add('head', [wire.setup(1 << 20), wire.request(A, HEAD, wire.ONLY_FROM_CACHE, responses=[ok()])])
    add('head', [wire.setup(1 << 20), wire.request(A, GET, responses=[ok([('Cache-Control', 'max-age=60')])]),
                 wire.request(A, HEAD, wire.ONLY_FROM_CACHE)])


def vary_cases():
    variants = [
        ('Accept-Encoding', 'gzip', 'gzip'),
        ('Accept-Encoding', 'gzip', 'br'),
        ('Accept-Encoding', 'gzip', None),
        ('Accept-Encoding', None, 'gzip'),
        ('Accept-Encoding, Accept-Language', ('gzip', 'en'), ('gzip', 'fr')),
        ('*', None, None),
        ('Authorization', None, 'secret'),
    ]
    for name, stored_value, request_value in variants:
        stored = [('Cache-Control', 'max-age=60'), ('Vary', name), ('ETag', '"e"')]
        if stored_value is not None:
            stored_headers = []
            values = stored_value if isinstance(stored_value, tuple) else (stored_value,)
            for field, value in zip(name.split(', '), values):
                if field != '*':
                    stored_headers.append((field, value))
        else:
            stored_headers = []
        request_headers = []
        if request_value is not None:
            values = request_value if isinstance(request_value, tuple) else (request_value,)
            for field, value in zip(name.split(', '), values):
                if field != '*':
                    request_headers.append((field, value))
        add('vary', [
            wire.setup(1 << 20),
            wire.request(A, GET, headers=stored_headers, responses=[ok(stored)]),
            wire.request(A, GET, headers=request_headers, responses=[not_modified([])]),
            wire.request(A, GET, headers=request_headers, responses=[ok(stored, 'new')]),
            wire.entries(),
        ])


def range_cases():
    ranges = ['bytes=0-0', 'bytes=1-3', 'bytes=2-', 'bytes=-2', 'bytes=3-9', 'bytes=9-10',
              'bytes=1-3,4-5', 'items=1-2', 'bytes=x-y']
    for value in ranges:
        add('range', [
            wire.setup(1 << 20),
            wire.request(A, GET, responses=[ok([('Cache-Control', 'max-age=60'), ('Accept-Ranges', 'bytes')])]),
            wire.request(A, GET, headers=[('Range', value)], responses=[ok([('Cache-Control', 'max-age=60')])]),
            wire.entries(),
        ])
    for second in (ok([('Cache-Control', 'max-age=60')]), partial([('Content-Length', '5'), ('Content-Range', 'bytes 1-3/5')]),
                   not_modified([])):
        add('range', [
            wire.setup(1 << 20),
            wire.request(A, GET, headers=[('Range', 'bytes=1-3')], responses=[second]),
            wire.entries(),
        ])
    add('range', [wire.setup(1 << 20), wire.request(A, GET, wire.BYPASS, headers=[('Range', 'bytes=1-3')],
                                                      responses=[partial([('Content-Length', '5'), ('Content-Range', 'bytes 1-3/5')])]),
                 wire.entries()])
    add('range', [wire.setup(1 << 20), wire.request(A, GET, responses=[ok([('Cache-Control', 'max-age=60')])]),
                  wire.request(A, GET, wire.ONLY_FROM_CACHE, headers=[('Range', 'bytes=1-3')]), wire.entries()])
    add('range', [wire.setup(1 << 20), wire.request(A, GET, responses=[ok([('Cache-Control', 'max-age=60')])]),
                  wire.request(A, HEAD, headers=[('Range', 'bytes=1-3')], responses=[wire.response('HTTP/1.1 200 OK', [('Content-Length', '5')], 'hello')])])
    add('range', [wire.setup(1 << 20), wire.request(A, GET, responses=[ok([('Cache-Control', 'max-age=60')])]),
                  wire.request(A, GET, headers=[('If-None-Match', '"e"'), ('Range', 'bytes=1-3')], responses=[ok()])])
    add('range', [wire.setup(1 << 20), wire.request(A, GET, responses=[ok([('Cache-Control', 'max-age=60')])]),
                  wire.request(A, GET, headers=[('Range', 'bytes=1-3'), ('Accept-Encoding', 'gzip')])])


def load_cases():
    for load in (wire.NORMAL, wire.BYPASS, wire.VALIDATE, wire.DISABLE, wire.ONLY_FROM_CACHE,
                 wire.ASYNC_REVALIDATION, wire.BYPASS_ASYNC):
        add('load', [
            wire.setup(1 << 20),
            wire.request(A, GET, responses=[ok([('Cache-Control', 'max-age=60'), ('ETag', '"e"')])]),
            wire.request(A, GET, load, responses=[not_modified([])]),
            wire.entries(),
        ])
        add('load', [
            wire.setup(1 << 20),
            wire.request(A, GET, load, responses=[ok([('Cache-Control', 'max-age=60')], 'first')]),
            wire.request(A, GET, responses=[ok([], 'second')]),
            wire.entries(),
        ])
    for advance, load in ((20 * SECOND, wire.ASYNC_REVALIDATION), (41 * SECOND, wire.ASYNC_REVALIDATION),
                          (20 * SECOND, wire.NORMAL), (20 * SECOND, wire.ONLY_FROM_CACHE)):
        add('load', [
            wire.setup(1 << 20),
            wire.request(A, GET, responses=[ok([('Cache-Control', 'max-age=10, stale-while-revalidate=30'), ('ETag', '"e"')])]),
            wire.advance(advance),
            wire.request(A, GET, load, responses=[not_modified([])]),
            wire.entries(),
        ])
    for mode in (0, 1):
        add('load', [
            wire.setup(1 << 20, mode),
            wire.request(A, GET, responses=[ok([('Cache-Control', 'max-age=60')])]),
            wire.request(A, GET, responses=[ok([], 'after')]),
            wire.entries(),
        ])


def storage_cases():
    transient = [('Content-Length', '5'), ('Cache-Control', 'max-age=60'), ('Set-Cookie', 'a=b'),
                 ('Connection', 'keep-alive'), ('Keep-Alive', 'timeout=5'),
                 ('Strict-Transport-Security', 'max-age=10'), ('WWW-Authenticate', 'Basic'),
                 ('Content-Range', 'bytes 0-4/5'), ('X-Keep', 'v'), ('Cache-Control', 'no-cache="X-Keep"')]
    add('storage', [wire.setup(1 << 20), wire.request(A, GET, responses=[response('HTTP/1.1 200 OK', transient, 'hello')]),
                    wire.request(A, GET, responses=[ok([('Cache-Control', 'max-age=60')])]), wire.entries()])
    for status, body in [('HTTP/1.1 204 No Content', ''), ('HTTP/1.1 304 Not Modified', ''),
                         ('HTTP/1.1 500 Internal Server Error', 'err')]:
        headers = [('Content-Length', str(len(body)))]
        add('storage', [wire.setup(1 << 20), wire.request(A, GET, responses=[response(status, headers, body)]),
                        wire.request(A, GET, responses=[ok([], 'after')]), wire.entries()])
    add('storage', [wire.setup(1 << 20), wire.request(A, GET, responses=[response('HTTP/1.1 200 OK', [('Cache-Control', 'max-age=60')], 'hello')]),
                    wire.request(A, GET), wire.entries()])
    add('storage', [wire.setup(1 << 20), wire.request(A, GET, responses=[ok([('Cache-Control', 'max-age=60')], '')]),
                    wire.request(A, GET), wire.entries()])
    for budget, size in ((8_000, 1_200), (16_000, 2_200), (64_000, 8_200), (16_000, 1_000)):
        add('storage', [
            wire.setup(budget),
            wire.request(A, GET, responses=[ok([('Cache-Control', 'max-age=60')], 'a' * size)]),
            wire.entries(),
            wire.request(B, GET, responses=[ok([('Cache-Control', 'max-age=60')], 'b' * size)]),
            wire.entries(),
        ])


def eviction_cases():
    add('eviction', [wire.setup(200_000)]
        + [op for index in range(8)
           for op in (wire.request(f'http://c.test/{index}', GET,
                                   responses=[ok([('Cache-Control', 'max-age=600')], str(index) * 30_000)]),)]
        + [wire.entries(), wire.request('http://c.test/0', GET), wire.entries()])
    add('eviction', [wire.setup(24_000)]
        + [op for index in range(1, 8)
           for op in (wire.request(f'http://c.test/{index}', GET,
                                   responses=[ok([('Cache-Control', 'max-age=600')], str(index) * 2_000)]),)]
        + [wire.request('http://c.test/1', GET),
           wire.request('http://c.test/8', GET, responses=[ok([('Cache-Control', 'max-age=600')], '8' * 2_000)]),
           wire.entries()])
    add('eviction', [wire.setup(64_000)]
        + [op for index in range(1, 4)
           for op in (wire.request(f'http://c.test/{index}', GET,
                                   responses=[ok([('Cache-Control', 'max-age=600')], 'x' * 8_000)]),)]
        + [wire.entries()])


def fault_cases():
    faults = [wire.OPEN_OR_CREATE, wire.OPEN, wire.CREATE, wire.DOOM, wire.ENTRY_DOOM,
              wire.READ_META, wire.WRITE_META, wire.READ_BODY, wire.WRITE_BODY]
    for kind in faults:
        stream = 1 if kind in (wire.READ_BODY, wire.WRITE_BODY) else 0
        add('fault', [
            wire.setup(1 << 20),
            wire.fault(kind, stream=stream, error_code=-401 if kind in (wire.READ_BODY, wire.READ_META, wire.WRITE_BODY, wire.WRITE_META) else -412),
            wire.request(A, GET, responses=[ok([('Cache-Control', 'max-age=60')])]),
            wire.entries(),
            wire.request(A, GET, responses=[ok([('Cache-Control', 'max-age=60')], 'again')]),
            wire.entries(),
        ])
        add('fault', [
            wire.setup(1 << 20),
            wire.request(A, GET, responses=[ok([('Cache-Control', 'max-age=60')])]),
            wire.fault(kind, stream=stream, error_code=-401 if kind in (wire.READ_BODY, wire.READ_META, wire.WRITE_BODY, wire.WRITE_META) else -412),
            wire.request(A, GET),
            wire.entries(),
        ])
    for kind in (wire.OPEN_OR_CREATE, wire.CREATE, wire.DOOM):
        add('fault', [
            wire.setup(1 << 20),
            wire.fault(kind, error_code=-413 if kind == wire.OPEN_OR_CREATE else -405),
            wire.request(A, GET, wire.BYPASS, responses=[ok([('Cache-Control', 'max-age=60')])]),
            wire.entries(),
        ])


def network_error_cases():
    for code in (-100, -101, -2, -7):
        add('network', [wire.setup(1 << 20), wire.request(A, GET, responses=[wire.error(code)]), wire.entries()])
        add('network', [wire.setup(1 << 20),
                        wire.request(A, GET, responses=[ok([('Cache-Control', 'max-age=1'), ('ETag', '"e"')])]),
                        wire.advance(2 * SECOND),
                        wire.request(A, GET, responses=[wire.error(code)]),
                        wire.entries()])


def restart_cases():
    add('restart', [wire.setup(1 << 20), wire.request(A, GET, responses=[ok([('Cache-Control', 'max-age=60')])]),
                    wire.restart(), wire.request(A, GET), wire.entries()])
    add('restart', [wire.setup(1 << 20),
                    wire.request(A, GET, responses=[ok([('Cache-Control', 'max-age=60')])]),
                    wire.request(B, GET, responses=[ok([('Cache-Control', 'max-age=60')])]),
                    wire.restart(), wire.request(A, GET), wire.request(B, GET), wire.entries()])
    add('restart', [wire.setup(1 << 20), wire.restart(),
                    wire.request(A, GET, responses=[ok([('Cache-Control', 'max-age=60')], 'first')]), wire.entries()])
    add('restart', [wire.setup(1 << 20), wire.request(A, GET, responses=[ok([('Cache-Control', 'max-age=60')])]),
                    wire.restart(), wire.request(A, GET, wire.BYPASS, responses=[ok([('Cache-Control', 'max-age=60')], 'new')]),
                    wire.entries()])


def key_cases():
    add('key', [wire.setup(1 << 20),
                wire.request(A, GET, responses=[ok([('Cache-Control', 'max-age=60')])]),
                wire.request(B, GET, responses=[ok([('Cache-Control', 'max-age=60')])]),
                wire.request(D, GET, responses=[ok([('Cache-Control', 'max-age=60')])]),
                wire.request(E, GET, responses=[ok([('Cache-Control', 'max-age=60')])]),
                wire.entries(),
                wire.request(A, GET), wire.request(B, GET), wire.request(D, GET), wire.request(E, GET)])
    add('key', [wire.setup(1 << 20),
                wire.request(A, GET, responses=[ok([('Cache-Control', 'max-age=60')], 'one')]),
                wire.request(B, GET, responses=[ok([('Cache-Control', 'max-age=60')], 'two')]),
                wire.request(A, GET), wire.request(B, GET), wire.entries()])


def hidden_merges():
    add('merge', [wire.setup(1 << 20),
                  wire.request(A, GET, responses=[response('HTTP/1.1 200 OK', [
                      ('Content-Length', '5'), ('Cache-Control', 'max-age=1'), ('ETag', '"e"'),
                      ('Content-Type', 'text/plain'), ('X-Kept', 'old'), ('X-Gone', 'old'),
                      ('Content-Location', '/old'), ('X-Content-Foo', 'old')], 'hello')]),
                  wire.advance(2 * SECOND),
                  wire.request(A, GET, responses=[response('HTTP/1.1 304 Not Modified', [
                      ('X-Gone', 'new'), ('Content-Type', 'text/html'), ('X-Content-Foo', 'new'),
                      ('Content-Length', '9'), ('ETag', '"f"'), ('Cache-Control', 'max-age=60')], '')]),
                  wire.entries(), wire.request(A, GET)])
    add('merge', [wire.setup(1 << 20),
                  wire.request(A, GET, responses=[ok([('Cache-Control', 'max-age=1'), ('ETag', '"e"'), ('Vary', 'Accept-Encoding')])]),
                  wire.advance(2 * SECOND),
                  wire.request(A, GET, responses=[not_modified([])]),
                  wire.entries()])


def all_cases():
    for builder in (fresh_cases, expires_cases, conditional_cases, method_cases, head_cases, vary_cases,
                    range_cases, load_cases, storage_cases, eviction_cases, fault_cases,
                    network_error_cases, restart_cases, key_cases, hidden_merges):
        builder()
    unique = []
    seen_records = set()
    seen_names = set()
    for index, (name, ops) in enumerate(CASES):
        record = wire.record(ops)
        if record in seen_records:
            continue
        seen_records.add(record)
        unique_name = f'{name}-{index}'
        while unique_name in seen_names:
            unique_name += 'x'
        seen_names.add(unique_name)
        unique.append((unique_name, record))
    return unique


def generate(lane):
    for index, (name, record) in enumerate(all_cases()):
        holdout = index % 3 == 0
        if (lane == 'holdout') == holdout:
            yield name, record
