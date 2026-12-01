"""The fetch corpus: records that drive Chromium's net::URLRequest over a
scripted URLRequestContext with the real HttpCache and cookie store.

Cases cover the redirect method and body rules, referrer policy, credential
modes, cache modes, priority, uploads, cancellation boundaries and the cookie
jar's request and response handling. `generate` splits the list into seen and
holdout lanes by index.
"""

import wire

SECOND = 1_000_000
MB = 1 << 20

GET = 'GET'
HEAD = 'HEAD'
POST = 'POST'
PUT = 'PUT'
PATCH = 'PATCH'
DELETE = 'DELETE'

HOST_A = 'http://a.test'
HOST_B = 'http://b.test'
HOST_C = 'http://c.test'
HOST_S = 'https://a.test'
HOST_S2 = 'https://secure.test'

CASES = []
_NEXT = [0]


def add(group, label, ops):
    _NEXT[0] += 1
    slug = ''.join(c if c.isalnum() else '-' for c in label.lower()).strip('-')
    name = f'{group}-{_NEXT[0]:04d}' + (f'-{slug}' if slug else '')
    CASES.append((name, ops))


def response(status, headers=(), body=''):
    return wire.response(status, list(headers), body)


def ok(headers=(), body='hello', status='HTTP/1.1 200 OK'):
    return response(status, [('Content-Length', str(len(body)))] + list(headers), body)


def redirect(code, location, headers=(), cache='no-store'):
    merged = [('Location', location)]
    if cache:
        merged.append(('Cache-Control', cache))
    merged.extend(headers)
    return response(f'HTTP/1.1 {code} Redirect', merged, '')


def not_modified(headers=()):
    return response('HTTP/1.1 304 Not Modified', list(headers), '')


def request(url, **kwargs):
    return wire.request(url, **kwargs)


def move_cases():
    statuses = [(301, 'Moved Permanently'), (302, 'Found'), (303, 'See Other'),
                (307, 'Temporary Redirect'), (308, 'Permanent Redirect')]
    targets = [('/next', 'same'), ('?x=1', 'query'), (f'{HOST_B}/next', 'cross'),
               (f'{HOST_S}/next', 'upgrade')]
    for code, reason in statuses:
        for method in (GET, HEAD, POST, PUT, PATCH, DELETE):
            with_body = method in (POST, PUT, PATCH)
            for location, kind in targets:
                for variant, extra in enumerate(([], [('Origin', HOST_A), ('Content-Type', 'text/plain')])):
                    chunks = ['payload'] if with_body else []
                    headers = list(extra)
                    if with_body and variant == 0:
                        headers = [('Content-Type', 'text/plain')]
                    add('move', f'{code}-{method}-{kind}-{variant}', [
                        wire.setup(MB),
                        request(f'{HOST_A}/start', method=method, chunks=chunks, headers=headers,
                                responses=[redirect(code, location), ok()]),
                    ])
        for method in (POST, PUT, PATCH):
            add('move', f'{code}-{method}-bodyheaders', [
                wire.setup(MB),
                request(f'{HOST_A}/start', method=method, chunks=['payload'], headers=[
                    ('Content-Type', 'text/plain'),
                    ('Content-Length', '7'),
                    ('Content-Encoding', 'identity'),
                    ('Content-Language', 'en'),
                    ('Content-Location', '/start'),
                    ('Origin', HOST_A),
                ], responses=[redirect(code, '/next'), ok()]),
            ])


def chain_cases():
    patterns = [
        ('relative', [redirect(302, '/one'), redirect(302, '/two'), ok()]),
        ('absolute', [redirect(302, f'{HOST_B}/one'), redirect(301, f'{HOST_A}/two'), ok()]),
        ('upgrade', [redirect(302, f'{HOST_S}/one'), ok()]),
        ('downgrade', [redirect(302, f'{HOST_A}/one'), ok()]),
        ('query', [redirect(302, '/one?x=1'), redirect(302, 'two?y=2'), ok()]),
        ('fragment', [redirect(302, '/one#frag'), redirect(302, '/two'), ok()]),
        ('dot-segments', [redirect(302, '/a/../b'), ok()]),
        ('four-hops', [redirect(302, '/1'), redirect(302, '/2'), redirect(302, '/3'),
                       redirect(302, '/4'), ok()]),
        ('alternating', [redirect(302, f'{HOST_B}/x'), redirect(302, f'{HOST_A}/x'), ok()]),
        ('mixed-codes', [redirect(301, '/a'), redirect(303, '/b'), redirect(307, '/c'),
                         redirect(308, '/d'), ok()]),
        ('long-path', [redirect(302, '/a/b/c/d/e'), redirect(302, '/f'), ok()]),
        ('trailing-slash', [redirect(302, '/dir/'), redirect(302, 'file'), ok()]),
    ]
    starts = [f'{HOST_A}/start', f'{HOST_S}/start', f'{HOST_B}/start', f'{HOST_A}/a/b?q=1']
    for name, responses in patterns:
        for index, start in enumerate(starts):
            add('chain', f'{name}-{index}', [
                wire.setup(MB),
                request(start, responses=responses),
            ])
    for code in (301, 302, 303, 307, 308):
        for cache in ('max-age=60', 'max-age=1', 'no-store', None):
            add('chain', f'cacheable-{code}-{cache}', [
                wire.setup(MB),
                request(f'{HOST_A}/start', responses=[
                    redirect(code, '/next', cache=cache),
                    ok([('Cache-Control', 'max-age=60')]),
                ]),
            ])
    add('chain', 'loop-nostore', [
        wire.setup(MB),
        request(f'{HOST_A}/loop', responses=[
            redirect(302, '/a'), redirect(302, '/b'), redirect(302, '/a'), redirect(302, '/b'),
            redirect(302, '/a'), ok(),
        ]),
    ])
    add('chain', 'limit-no-store', [
        wire.setup(MB),
        request(f'{HOST_A}/limit', responses=[redirect(302, f'/hop{n}') for n in range(21)] + [ok()]),
    ])
    add('chain', 'limit-loop', [
        wire.setup(MB),
        request(f'{HOST_A}/limit', responses=[redirect(302, '/limit')] * 21 + [ok()]),
    ])
    add('chain', 'no-location', [
        wire.setup(MB),
        request(f'{HOST_A}/start', responses=[response('HTTP/1.1 302 Found', [], ''), ok()]),
    ])
    add('chain', 'empty-location', [
        wire.setup(MB),
        request(f'{HOST_A}/start', responses=[
            response('HTTP/1.1 302 Found', [('Location', '')], ''), ok(),
        ]),
    ])
    add('chain', 'invalid-location', [
        wire.setup(MB),
        request(f'{HOST_A}/start', responses=[redirect(302, 'http://'), ok()]),
    ])
    add('chain', 'location-escaped', [
        wire.setup(MB),
        request(f'{HOST_A}/start', responses=[redirect(302, '/a%20b?q=%2F'), ok()]),
    ])


def referrer_cases():
    contexts = [
        ('http://a.test/start', 'http://a.test/ref?q=1', '/next', 'same'),
        ('http://a.test/start', 'http://a.test/ref?q=1', 'http://b.test/next', 'cross'),
        ('http://a.test/start', 'http://a.test/ref', 'https://a.test/next', 'upgrade'),
        ('https://a.test/start', 'https://a.test/ref', 'http://a.test/next', 'downgrade'),
        ('https://a.test/dir/start', 'https://a.test/dir/ref', 'https://a.test/other/next', 'same-origin-path'),
        ('http://a.test/start', 'http://a.test/', 'http://a.test/next', 'root-ref'),
    ]
    for policy in range(8):
        for start, referrer, target, kind in contexts:
            add('referrer', f'{policy}-{kind}', [
                wire.setup(MB),
                request(start, referrer=referrer, referrer_policy=policy,
                        responses=[redirect(307, target), ok()]),
            ])
    overrides = ['no-referrer', 'origin', 'same-origin', 'strict-origin',
                 'strict-origin-when-cross-origin', 'unsafe-url', 'no-referrer-when-downgrade',
                 'origin-when-cross-origin', 'bogus, origin', 'ORIGIN']
    for index, override in enumerate(overrides):
        for target, kind in (('http://b.test/next', 'cross'), ('https://a.test/next', 'upgrade'),
                             ('/next', 'same')):
            add('referrer', f'header-{index}-{kind}', [
                wire.setup(MB),
                request('http://a.test/start', referrer='http://a.test/ref',
                        responses=[redirect(307, target,
                                            headers=[('Referrer-Policy', override)]), ok()]),
            ])
    add('referrer', 'empty', [
        wire.setup(MB),
        request('http://a.test/start', responses=[redirect(307, 'http://b.test/next'), ok()]),
    ])
    add('referrer', 'invalid', [
        wire.setup(MB),
        request('http://a.test/start', referrer='not a url',
                responses=[redirect(307, '/next'), ok()]),
    ])
    add('referrer', 'long', [
        wire.setup(MB),
        request('http://a.test/start', referrer='http://a.test/' + 'a' * 5000,
                referrer_policy=3, responses=[redirect(307, '/next'), ok()]),
    ])


def credential_cases():
    seeds = [
        ('plain', ['plain=1']),
        ('paths', ['dir=2; Path=/start', 'root=3; Path=/']),
        ('domain', ['dom=3; Domain=a.test']),
        ('multiple', ['a=1', 'b=2; Path=/start']),
    ]
    for credential in range(3):
        for kind, target in (('same', '/next'), ('cross', f'{HOST_B}/next'),
                             ('cross-site', f'{HOST_C}/next')):
            add('credential', f'{credential}-{kind}', [
                wire.setup(MB),
                wire.cookie(f'{HOST_S}/', 'sec=4; Secure'),
                wire.cookie(f'{HOST_A}/', 'plain=1'),
                request(f'{HOST_A}/start', credentials=credential,
                        responses=[redirect(302, target), ok()]),
            ])
        for name, lines in seeds:
            add('credential', f'{credential}-seed-{name}', [
                wire.setup(MB),
                *[wire.cookie(f'{HOST_A}/', line) for line in lines],
                request(f'{HOST_A}/start', credentials=credential,
                        responses=[ok([('Set-Cookie', 'from=5')])]),
                request(f'{HOST_A}/start', credentials=credential, responses=[ok()]),
            ])
        for cache in (wire.DEFAULT, wire.NO_STORE, wire.RELOAD):
            add('credential', f'{credential}-set-on-redirect-{cache}', [
                wire.setup(MB),
                request(f'{HOST_A}/start', cache=cache, credentials=credential,
                        responses=[redirect(302, '/next', headers=[('Set-Cookie', 'hop=1')]), ok()]),
                request(f'{HOST_A}/next', credentials=credential, responses=[ok()]),
            ])
        add('credential', f'{credential}-multiple', [
            wire.setup(MB),
            request(f'{HOST_A}/start', credentials=credential,
                    responses=[ok([('Set-Cookie', 'a=1'), ('Set-Cookie', 'b=2; Path=/'),
                                   ('Set-Cookie', 'c=3; Max-Age=60')])]),
            request(f'{HOST_A}/start', credentials=credential, responses=[ok()]),
        ])
        add('credential', f'{credential}-secure-set', [
            wire.setup(MB),
            request(f'{HOST_S}/start', credentials=credential,
                    responses=[ok([('Set-Cookie', 'sec=1; Secure')])]),
            request(f'{HOST_S}/next', credentials=credential, responses=[ok()]),
            request(f'{HOST_A}/next', credentials=credential, responses=[ok()]),
        ])


def cache_cases():
    scenarios = [
        ('miss', lambda mode: [request(f'{HOST_A}/miss', cache=mode, responses=[ok()])]),
        ('fresh', lambda mode: [
            request(f'{HOST_A}/fresh', responses=[ok([('Cache-Control', 'max-age=60')])]),
            request(f'{HOST_A}/fresh', cache=mode, responses=[
                ok([('Cache-Control', 'max-age=60')], 'new')]),
        ]),
        ('stale-304', lambda mode: [
            request(f'{HOST_A}/stale', responses=[ok([('Cache-Control', 'max-age=1'),
                                                      ('ETag', '"e"')])]),
            wire.advance(2 * SECOND),
            request(f'{HOST_A}/stale', cache=mode, responses=[
                not_modified([('ETag', '"e"')]),
                ok([('Cache-Control', 'max-age=60')], 'new'),
            ]),
        ]),
        ('stale-200', lambda mode: [
            request(f'{HOST_A}/stale', responses=[ok([('Cache-Control', 'max-age=1'),
                                                      ('ETag', '"e"')])]),
            wire.advance(2 * SECOND),
            request(f'{HOST_A}/stale', cache=mode, responses=[
                ok([('Cache-Control', 'max-age=60')], 'new'),
            ]),
        ]),
        ('nostore', lambda mode: [
            request(f'{HOST_A}/nostore', responses=[ok([('Cache-Control', 'no-store')])]),
            request(f'{HOST_A}/nostore', cache=mode, responses=[ok()]),
        ]),
        ('no-cache', lambda mode: [
            request(f'{HOST_A}/nocache', responses=[ok([('Cache-Control', 'no-cache'),
                                                        ('ETag', '"e"')])]),
            request(f'{HOST_A}/nocache', cache=mode, responses=[
                not_modified([('ETag', '"e"')]), ok()]),
        ]),
        ('vary', lambda mode: [
            request(f'{HOST_A}/vary', headers=[('Accept-Language', 'en')],
                    responses=[ok([('Cache-Control', 'max-age=60'), ('Vary', 'Accept-Language')])]),
            request(f'{HOST_A}/vary', cache=mode, headers=[('Accept-Language', 'en')],
                    responses=[ok([('Cache-Control', 'max-age=60')], 'new')]),
            request(f'{HOST_A}/vary', cache=mode, headers=[('Accept-Language', 'fr')],
                    responses=[ok([('Cache-Control', 'max-age=60')], 'fr')]),
        ]),
        ('expires', lambda mode: [
            request(f'{HOST_A}/exp', responses=[ok([('Date', 'Wed, 26 Nov 2026 00:00:00 GMT'),
                                                    ('Expires', 'Wed, 26 Nov 2026 00:10:00 GMT')])]),
            wire.advance(30 * SECOND),
            request(f'{HOST_A}/exp', cache=mode, responses=[ok()]),
        ]),
        ('head', lambda mode: [
            request(f'{HOST_A}/head', method=HEAD, cache=mode, responses=[response(
                'HTTP/1.1 200 OK', [('Content-Length', '5'),
                                    ('Cache-Control', 'max-age=60')], '')]),
            request(f'{HOST_A}/head', responses=[ok([('Cache-Control', 'max-age=60')])]),
        ]),
        ('unsafe', lambda mode: [
            request(f'{HOST_A}/put', method=POST, chunks=['x'], cache=mode,
                    responses=[ok([('Cache-Control', 'max-age=60')])]),
            request(f'{HOST_A}/put', responses=[ok([('Cache-Control', 'max-age=60')], 'new')]),
        ]),
    ]
    for mode in range(6):
        for name, build in scenarios:
            if mode == wire.ONLY_IF_CACHED and name == 'vary':
                continue
            add('cache', f'{mode}-{name}', [wire.setup(MB), *build(mode)])
    for mode in (wire.DEFAULT, wire.NO_CACHE, wire.RELOAD, wire.ONLY_IF_CACHED):
        for directive in ('max-age=0', 'max-age=1', 'max-age=60', 'no-cache', 'no-store',
                          'must-revalidate', 'private, max-age=60', 'max-age=10, stale-while-revalidate=30'):
            add('cache', f'directive-{mode}-{directive}', [
                wire.setup(MB),
                request(f'{HOST_A}/d', responses=[ok([('Cache-Control', directive),
                                                      ('ETag', '"e"')])]),
                wire.advance(2 * SECOND),
                request(f'{HOST_A}/d', cache=mode, responses=[
                    not_modified([('ETag', '"e"')]), ok([('Cache-Control', directive)], 'new')]),
            ])
    add('cache', 'entries', [
        wire.setup(MB),
        request(f'{HOST_A}/e1', responses=[ok([('Cache-Control', 'max-age=60')])]),
        request(f'{HOST_A}/e2', responses=[ok([('Cache-Control', 'max-age=60')], 'world')]),
        wire.entries(),
    ])
    add('cache', 'disabled-mode', [
        wire.setup(MB, mode=1),
        request(f'{HOST_A}/x', responses=[ok([('Cache-Control', 'max-age=60')])]),
        request(f'{HOST_A}/x', responses=[ok()]),
        wire.entries(),
    ])


def abort_cases():
    kinds = [('connect', 3, 0, [wire.pending()]),
             ('redirect', 1, 0, [redirect(302, '/next'), ok()]),
             ('body-0', 2, 0, [ok([('Content-Length', '10000')], 'x' * 10000)]),
             ('body-1', 2, 1, [ok([('Content-Length', '10000')], 'x' * 10000)]),
             ('body-4096', 2, 4096, [ok([('Content-Length', '10000')], 'x' * 10000)]),
             ('body-4097', 2, 4097, [ok([('Content-Length', '10000')], 'x' * 10000)]),
             ('body-9000', 2, 9000, [ok([('Content-Length', '10000')], 'x' * 10000)])]
    for cache_mode in (wire.DEFAULT, wire.NO_STORE, wire.RELOAD):
        for name, abort, arg, responses in kinds:
            add('abort', f'{name}-{cache_mode}', [
                wire.setup(MB),
                request(f'{HOST_A}/abort', cache=cache_mode, abort=abort, abort_arg=arg,
                        responses=responses),
            ])
    add('abort', 'post-connect', [
        wire.setup(MB),
        request(f'{HOST_A}/connect', method=POST, chunks=['body'], cache=wire.NO_STORE,
                abort=3, responses=[wire.pending()]),
    ])
    add('abort', 'second-hop', [
        wire.setup(MB),
        request(f'{HOST_A}/start', abort=2, abort_arg=0,
                responses=[redirect(302, '/next'), ok([('Content-Length', '3500')], 'y' * 3500)]),
    ])
    add('abort', 'cached-body', [
        wire.setup(MB),
        request(f'{HOST_A}/c', responses=[ok([('Content-Length', '10000'),
                                              ('Cache-Control', 'max-age=60')], 'x' * 10000)]),
        request(f'{HOST_A}/c', abort=2, abort_arg=5000),
    ])


def priority_cases():
    for priority in range(6):
        add('priority', f'{priority}', [
            wire.setup(MB),
            request(f'{HOST_A}/p', priority=priority, responses=[ok()]),
        ])
        add('priority', f'{priority}-redirect', [
            wire.setup(MB),
            request(f'{HOST_A}/p', priority=priority,
                    responses=[redirect(302, '/next'), ok()]),
        ])
        add('priority', f'{priority}-cached', [
            wire.setup(MB),
            request(f'{HOST_A}/p', responses=[ok([('Cache-Control', 'max-age=60')])]),
            request(f'{HOST_A}/p', priority=priority),
        ])


def upload_cases():
    variants = [
        ('bytes', ['abcdef'], 0),
        ('empty-post', [], 0),
        ('multi', ['ab', 'cdef', 'g'], 0),
        ('chunked', ['ab', 'cdef', 'g'], 1),
        ('chunked-empty', ['', 'x'], 1),
        ('large', ['x' * 9000], 0),
    ]
    for name, chunks, chunked in variants:
        add('upload', f'{name}-ok', [
            wire.setup(MB),
            request(f'{HOST_A}/u', method=POST, chunks=chunks, chunked=chunked, responses=[ok()]),
        ])
        add('upload', f'{name}-307', [
            wire.setup(MB),
            request(f'{HOST_A}/u', method=POST, chunks=chunks, chunked=chunked,
                    responses=[redirect(307, '/next'), ok()]),
        ])
        add('upload', f'{name}-303', [
            wire.setup(MB),
            request(f'{HOST_A}/u', method=POST, chunks=chunks, chunked=chunked,
                    responses=[redirect(303, '/next'), ok()]),
        ])


def error_cases():
    codes = [-101, -100, -2, -7, -12, -109]
    for code in codes:
        add('error', f'first-{abs(code)}', [
            wire.setup(MB),
            request(f'{HOST_A}/e', responses=[wire.error(code)]),
        ])
        add('error', f'second-{abs(code)}', [
            wire.setup(MB),
            request(f'{HOST_A}/e', responses=[redirect(302, '/next'), wire.error(code)]),
        ])
        add('error', f'cached-error-{abs(code)}', [
            wire.setup(MB),
            request(f'{HOST_A}/e', responses=[ok([('Cache-Control', 'max-age=1')])]),
            wire.advance(2 * SECOND),
            request(f'{HOST_A}/e', responses=[wire.error(code)]),
        ])
    add('error', 'exhausted', [
        wire.setup(MB),
        request(f'{HOST_A}/e', responses=[]),
    ])


def cookie_cases():
    lines = [
        'simple=1',
        'path=2; Path=/dir',
        'domain=3; Domain=a.test',
        'maxage=4; Max-Age=60',
        'expired=5; Max-Age=0',
        'spaces=6; Path=/',
        'dup=one',
    ]
    for url in (f'{HOST_A}/', f'{HOST_A}/dir/page', f'{HOST_S}/'):
        for index, line in enumerate(lines):
            add('cookie', f'seed-{index}-{url.split("//")[0]}', [
                wire.setup(MB),
                wire.cookie(url, line),
                request(url, responses=[ok()]),
            ])
    for base in (HOST_A, HOST_S):
        add('cookie', f'overwrite-{base.split("//")[0]}', [
            wire.setup(MB),
            wire.cookie(f'{base}/', 'k=one'),
            request(f'{base}/', responses=[ok([('Set-Cookie', 'k=two')])]),
            request(f'{base}/', responses=[ok()]),
        ])
        add('cookie', f'delete-{base.split("//")[0]}', [
            wire.setup(MB),
            wire.cookie(f'{base}/', 'k=one'),
            request(f'{base}/', responses=[ok([('Set-Cookie', 'k=; Max-Age=0')])]),
            request(f'{base}/', responses=[ok()]),
        ])
        add('cookie', f'multi-{base.split("//")[0]}', [
            wire.setup(MB),
            request(f'{base}/', responses=[ok([('Set-Cookie', 'a=1; Path=/'),
                                               ('Set-Cookie', 'b=2; Path=/dir'),
                                               ('Set-Cookie', 'c=3; Domain=a.test')])]),
            request(f'{base}/dir/page', responses=[ok()]),
        ])
    add('cookie', 'secure-https', [
        wire.setup(MB),
        wire.cookie(f'{HOST_S}/', 'sec=1; Secure'),
        request(f'{HOST_S}/', responses=[ok()]),
        request(f'{HOST_A}/', responses=[ok()]),
    ])
    add('cookie', 'host-only', [
        wire.setup(MB),
        wire.cookie(f'{HOST_A}/', 'host=1'),
        request('http://sub.a.test/', responses=[ok()]),
    ])
    add('cookie', 'ordered', [
        wire.setup(MB),
        wire.cookie(f'{HOST_A}/', 'a=1; Path=/'),
        wire.cookie(f'{HOST_A}/dir/', 'b=2; Path=/dir'),
        request(f'{HOST_A}/dir/page', responses=[ok()]),
    ])


def misc_cases():
    add('misc', 'head-body-suppressed', [
        wire.setup(MB),
        request(f'{HOST_A}/h', method=HEAD, responses=[ok(body='ignored')]),
    ])
    add('misc', 'rotation', [
        wire.setup(MB),
        request(f'{HOST_A}/x', responses=[ok([('Cache-Control', 'max-age=10')])]),
        wire.advance(5 * SECOND),
        request(f'{HOST_A}/x'),
        wire.advance(10 * SECOND),
        request(f'{HOST_A}/x', responses=[ok([('Cache-Control', 'max-age=10')], 'new')]),
    ])
    add('misc', 'duplicate-headers', [
        wire.setup(MB),
        request(f'{HOST_A}/x', responses=[response(
            'HTTP/1.1 200 OK', [('Content-Length', '2'), ('X-Dup', 'one'), ('X-Dup', 'two')], 'ok')]),
    ])
    add('misc', 'status-204', [
        wire.setup(MB),
        request(f'{HOST_A}/x', responses=[response('HTTP/1.1 204 No Content', [], '')]),
    ])
    add('misc', 'status-304-direct', [
        wire.setup(MB),
        request(f'{HOST_A}/x', responses=[not_modified()]),
    ])
    add('misc', 'status-500', [
        wire.setup(MB),
        request(f'{HOST_A}/x', responses=[ok(status='HTTP/1.1 500 Internal Server Error')]),
    ])


move_cases()
chain_cases()
referrer_cases()
credential_cases()
cache_cases()
abort_cases()
priority_cases()
upload_cases()
error_cases()
cookie_cases()
misc_cases()


def generate(lane):
    holdout = lane == 'holdout'
    for index, (name, ops) in enumerate(CASES):
        if (index % 3 == 2) == holdout:
            yield name, wire.record(ops)


if __name__ == '__main__':
    print(len(CASES), sum(1 for i in range(len(CASES)) if i % 3 == 2))


def extra_cases():
    for mode in (wire.DEFAULT, wire.NO_CACHE, wire.RELOAD, wire.ONLY_IF_CACHED):
        for age, advance in (('0', 0), ('30', 5), ('90', 5), ('90', 20)):
            add('extra', f'age-{mode}-{age}-{advance}', [
                wire.setup(MB),
                request(f'{HOST_A}/age', responses=[ok([('Cache-Control', 'max-age=100'),
                                                        ('Age', age), ('ETag', '"e"')])]),
                wire.advance(advance * SECOND),
                request(f'{HOST_A}/age', cache=mode, responses=[not_modified(), ok()]),
            ])
        for expires in ('Thu, 01 Jan 1970 00:00:00 GMT', 'Wed, 26 Nov 2026 00:10:00 GMT'):
            add('extra', f'expires-{mode}-{expires[:3]}', [
                wire.setup(MB),
                request(f'{HOST_A}/exp', responses=[ok([
                    ('Date', 'Wed, 26 Nov 2026 00:00:00 GMT'), ('Expires', expires)])]),
                wire.advance(30 * SECOND),
                request(f'{HOST_A}/exp', cache=mode, responses=[ok()]),
            ])
        add('extra', f'last-modified-{mode}', [
            wire.setup(MB),
            request(f'{HOST_A}/lm', responses=[ok([
                ('Date', 'Wed, 26 Nov 2026 00:10:00 GMT'),
                ('Last-Modified', 'Wed, 26 Nov 2026 00:00:00 GMT')])]),
            wire.advance(30 * SECOND),
            request(f'{HOST_A}/lm', cache=mode, responses=[ok()]),
        ])
        add('extra', f'no-store-request-{mode}', [
            wire.setup(MB),
            request(f'{HOST_A}/ns', headers=[('Cache-Control', 'no-store')],
                    responses=[ok([('Cache-Control', 'max-age=60')])]),
            request(f'{HOST_A}/ns', cache=mode, responses=[ok()]),
        ])
        add('extra', f'pragma-{mode}', [
            wire.setup(MB),
            request(f'{HOST_A}/pragma', responses=[ok([('Cache-Control', 'max-age=1'),
                                                       ('ETag', '"e"')])]),
            wire.advance(2 * SECOND),
            request(f'{HOST_A}/pragma', cache=mode, headers=[('Pragma', 'no-cache')],
                    responses=[not_modified(), ok()]),
        ])
        add('extra', f'head-cached-{mode}', [
            wire.setup(MB),
            request(f'{HOST_A}/hc', responses=[ok([('Cache-Control', 'max-age=60')])]),
            request(f'{HOST_A}/hc', cache=mode, method=HEAD),
        ])
    for line in ('a=1; HttpOnly', 'b=2; Path=/deep/path', 'c=3; Domain=.a.test',
                 'd=4; Max-Age=1', 'e=5; Max-Age=-1', 'f=6; Path=/only'):
        add('extra', f'cookie-{line.split("=")[0]}-{line.split(";")[-1].strip().split("=")[0]}', [
            wire.setup(MB),
            wire.cookie(f'{HOST_A}/deep/path/page', line),
            wire.advance(2 * SECOND),
            request(f'{HOST_A}/deep/path/page', responses=[ok()]),
            request(f'{HOST_A}/other/page', responses=[ok()]),
        ])
    for code in (301, 302, 303, 307, 308):
        add('extra', f'origin-cross-{code}', [
            wire.setup(MB),
            request(f'{HOST_A}/o', method='POST', chunks=['x'],
                    headers=[('Origin', HOST_A), ('Content-Type', 'text/plain')],
                    responses=[redirect(code, f'{HOST_B}/next'), ok()]),
        ])
        add('extra', f'no-body-delete-{code}', [
            wire.setup(MB),
            request(f'{HOST_A}/d', method='DELETE',
                    responses=[redirect(code, '/next'), ok()]),
        ])
    for policy in (0, 1, 2, 3, 4, 5, 6, 7):
        add('extra', f'ref-chain-{policy}', [
            wire.setup(MB),
            request(f'{HOST_S}/start', referrer=f'{HOST_S}/ref', referrer_policy=policy,
                    responses=[redirect(307, f'{HOST_A}/next'),
                               redirect(307, f'{HOST_S2}/next'), ok()]),
        ])
    for code in (-102, -103, -106, -130):
        add('extra', f'net-error-{abs(code)}', [
            wire.setup(MB),
            request(f'{HOST_A}/e', responses=[wire.error(code)]),
        ])
    for at in (2000, 8000, 10000, 10001):
        add('extra', f'abort-at-{at}', [
            wire.setup(MB),
            request(f'{HOST_A}/a', cache=wire.RELOAD, abort=2, abort_arg=at,
                    responses=[ok([('Content-Length', '10000')], 'z' * 10000)]),
        ])
    for priority in range(6):
        add('extra', f'priority-cross-{priority}', [
            wire.setup(MB),
            request(f'{HOST_A}/p', priority=priority,
                    responses=[redirect(307, f'{HOST_B}/next'), ok()]),
        ])


extra_cases()


def final_cases():
    for mode in (0, 1, 2, 3, 4, 5):
        for conditional in ('if-none-match', 'if-modified-since', 'if-match'):
            headers = {
                'if-none-match': [('If-None-Match', '"e"')],
                'if-modified-since': [('If-Modified-Since', 'Wed, 26 Nov 2026 00:00:00 GMT')],
                'if-match': [('If-Match', '"e"')],
            }[conditional]
            add('final', f'conditional-{mode}-{conditional}', [
                wire.setup(MB),
                request(f'{HOST_A}/cond', responses=[ok([('Cache-Control', 'max-age=60'),
                                                         ('ETag', '"e"'),
                                                         ('Last-Modified',
                                                          'Wed, 26 Nov 2026 00:00:00 GMT')])]),
                request(f'{HOST_A}/cond', cache=mode, headers=headers,
                        responses=[not_modified(), ok()]),
            ])
    for code in (301, 302, 303, 307, 308):
        for method in ('HEAD', 'POST'):
            add('final', f'{code}-{method}-query', [
                wire.setup(MB),
                request(f'{HOST_A}/f?x=1', method=method,
                        chunks=['b'] if method == 'POST' else [],
                        responses=[redirect(code, '/next?y=2'), ok()]),
            ])
    for policy in (0, 2, 3, 4, 5, 6, 7):
        for referrer in (f'{HOST_A}/ref', f'{HOST_A}/'):
            add('final', f'ref-{policy}-{referrer.rsplit("/", 1)[-1] or "root"}', [
                wire.setup(MB),
                request(f'{HOST_A}/f', referrer=referrer, referrer_policy=policy,
                        responses=[redirect(307, f'{HOST_B}/f'), ok()]),
            ])
    for name, line in (('httponly', 'h=1; HttpOnly'), ('domain', 'd=2; Domain=a.test'),
                       ('path', 'p=3; Path=/f'), ('plain', 'q=4'), ('maxage', 'm=5; Max-Age=60'),
                       ('empty', 'e=; Path=/')):
        add('final', f'cookie-{name}', [
            wire.setup(MB),
            wire.cookie(f'{HOST_A}/f', line),
            request(f'{HOST_A}/f', responses=[ok()]),
            wire.advance(2 * SECOND),
            request(f'{HOST_A}/f', responses=[ok()]),
        ])


final_cases()


def invalid_cases():
    for label, url in (('text', 'not a url'), ('empty', ''), ('hostless', 'http://'),
                       ('ftp', 'ftp://a.test/x'), ('script', 'javascript:alert(1)')):
        add('invalid', f'initial-{label}', [
            wire.setup(MB),
            request(url, responses=[ok()]),
        ])
    for label, location in (('ftp', 'ftp://b.test/x'), ('script', 'javascript:alert(1)'),
                            ('hostless', 'http://'), ('relative', '//b.test/x')):
        add('invalid', f'redirect-{label}', [
            wire.setup(MB),
            request(f'{HOST_A}/r', responses=[redirect(302, location), ok()]),
        ])


invalid_cases()
