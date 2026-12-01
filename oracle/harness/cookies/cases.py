import wire

SECOND = 1_000_000
DAY = 86_400 * SECOND
YEAR = 365 * DAY

EXCLUDE_HTTPONLY = 1
RETURN_EXCLUDED = 2
UPDATE_ACCESS = 4

CROSS = 0
LAX_UNSAFE = 1
LAX = 2
STRICT = 3

LINES = [
    'a=1',
    'a=',
    '=1',
    '=x=y',
    'AAA',
    'a==b',
    'a=1;',
    'a=1;;',
    'a=1; ;',
    'a=1; Path=/',
    'a=1; Path=/dir',
    'a=1; Path=/dir/',
    'a=1; Path=dir',
    'a=1; Path=/dir/../x',
    'a=1; Path=/a b',
    'a=1; Path=',
    'a=1; path=/LOWER',
    'a=1; Domain=example.com',
    'a=1; Domain=.example.com',
    'a=1; Domain=EXAMPLE.COM',
    'a=1; Domain=example.com.',
    'a=1; Domain=example.com..',
    'a=1; Domain=sub.example.com',
    'a=1; Domain=other.com',
    'a=1; Domain=example.co.uk',
    'a=1; Domain=co.uk',
    'a=1; Domain=top.test',
    'a=1; Domain=.top.test',
    'a=1; Domain=',
    'a=1; Domain=%65xample.com',
    'a=1; Max-Age=0',
    'a=1; Max-Age=1',
    'a=1; Max-Age=60',
    'a=1; Max-Age=-1',
    'a=1; Max-Age=abc',
    'a=1; Max-Age=1.5',
    'a=1; Max-Age= 1',
    'a=1; Max-Age=9223372036854775807',
    'a=1; Max-Age=9223372036854775808',
    'a=1; Max-Age=-9223372036854775808',
    'a=1; Max-Age=-9223372036854775809',
    'a=1; Max-Age=1; Expires=Wed, 09 Jun 2021 10:18:14 GMT',
    'a=1; Max-Age=0; Expires=Wed, 09 Jun 2021 10:18:14 GMT',
    'a=1; Expires=Wed, 09 Jun 2021 10:18:14 GMT',
    'a=1; Expires=Thu, 01 Jan 1970 00:00:00 GMT',
    'a=1; Expires=Thu, 01 Jan 1970 00:00:01 GMT',
    'a=1; Expires=Fri, 01 Jan 1971 00:00:00 GMT',
    'a=1; Expires=Sat, 01 Jan 1972 00:00:00 GMT',
    'a=1; Expires=Wed, 31 Dec 1969 23:59:59 GMT',
    'a=1; Expires=not a date',
    'a=1; Expires=',
    'a=1; Expires=Jan 1 1970 00:00:00',
    'a=1; Expires=1 Jan 70 00:00:00',
    'a=1; Expires=1 Jan 69 00:00:00',
    'a=1; Expires=29 Feb 1970 00:00:00',
    'a=1; Expires=32 Jan 1970 00:00:00',
    'a=1; Secure',
    'a=1; secure',
    'a=1; Secure=0',
    'a=1; Secure=',
    'a=1; HttpOnly',
    'a=1; httponly',
    'a=1; SameSite=Lax',
    'a=1; SameSite=lax',
    'a=1; SameSite=Strict',
    'a=1; SameSite=None',
    'a=1; SameSite=none',
    'a=1; SameSite=None; Secure',
    'a=1; SameSite=none; secure',
    'a=1; SameSite=weird',
    'a=1; SameSite=',
    'a=1; SameSite=extended',
    'a=1; Priority=High',
    'a=1; Priority=high',
    'a=1; Priority=Low',
    'a=1; Priority=Medium',
    'a=1; Priority=bogus',
    'a=1; Priority=',
    'a=1; Partitioned',
    'a=1; Partitioned; Secure',
    'a=1; Secure; Partitioned',
    'a=1; partitioned; secure; Domain=example.com',
    '__Secure-a=1',
    '__Secure-a=1; Secure',
    '__Secure-a=1; Secure; Path=/',
    '__Host-a=1; Secure; Path=/',
    '__Host-a=1; Secure; Path=/x',
    '__Host-a=1; Domain=example.com; Secure; Path=/',
    '__Host-a=1; Secure; Path=/; Domain=example.com',
    '__Http-a=1; Secure; HttpOnly',
    '__Http-a=1; Secure',
    '__Http-a=1; HttpOnly',
    '__Host-Http-a=1; Secure; HttpOnly; Path=/',
    '__Host-Http-a=1; Secure; Path=/',
    '__Host-Http-a=1; Secure; HttpOnly; Path=/x',
    'a=1; unknown=value',
    'a=1; =x',
    'a=1; Path=/; Path=/y',
    'a=1; Domain=example.com; Domain=sub.example.com',
    'a=1; Domain=example.com; Domain=other.com',
    'a=b; c=d',
    'a=1; secure=0',
    'a=1; secure=',
    'a=1; secure; httponly',
    'a=1; PATH=/; DOMAIN=example.com',
    'a=1; Path = /x ',
    'a= x ',
    ' foo=1',
    'foo bar=1',
    'a=1\tb',
    'a=1\x01',
    '\x01a=1',
    'a=1; Path=/\x01',
    'a=1; Path=/' + 'x' * 1100,
    'a=' + 'x' * 4096,
    'a=' + 'x' * 4097,
    'a' * 4096 + '=1',
    'a' * 4097 + '=1',
    '',
    ';',
    'café=1',
    'a=café',
    'a=1; Path=/café',
    'a=1; Path=/; Domain=example.com; Secure; HttpOnly; SameSite=None; Priority=High; Partitioned',
    'a=1; SameSite=Strict; SameSite=Lax',
    'a=1; Max-Age=1; Max-Age=2',
    'a=1; Expires=Wed, 09 Jun 2021 10:18:14 GMT; Expires=Thu, 10 Jun 2021 10:18:14 GMT',
    'a=1; Secure; SameSite=None',
    'a=1; Partitioned; Secure; SameSite=None',
]


def parse_case(url, line, source='http', key=None):
    return [wire.create(url, line, source, key)]


def parse_cases():
    cases = []
    urls = [
        'https://a.example.com/path/x',
        'http://a.example.com/path/x',
        'https://sub.example.com/dir/page',
        'https://example.com/',
        'http://localhost:8080/a/b',
        'https://a.example.co.uk/x',
        'http://127.0.0.1/x',
        'https://top.test/x',
        'https://a.top.test/x',
    ]
    for index, line in enumerate(LINES):
        for url_index, url in enumerate(urls):
            cases.append((f'parse-{index}-{url_index}', parse_case(url, line)))
    for index, line in enumerate(LINES):
        if index % 4 == 0:
            url = urls[(index + 3) % len(urls)]
            cases.append((f'parse-script-{index}', parse_case(url, line, 'script')))
    for index, line in enumerate(LINES):
        if 'Partitioned' in line or 'partitioned' in line:
            cases.append((f'parse-partition-{index}', parse_case('https://a.example.com/x', line, 'http', ('https://top.test', index % 2 == 0))))
    return cases


def insert_case(name, url, line, source='http', key=None, flags=0, context=CROSS, follow=None):
    ops = [wire.insert(url, line, source, key, flags, context)]
    ops += follow or [wire.get_all()]
    return name, ops


def insert_cases():
    cases = []
    urls = ['https://a.example.com/x', 'http://a.example.com/x', 'https://sub.example.com/', 'http://localhost/a', 'https://a.example.co.uk/x']
    for index, line in enumerate(LINES[:80]):
        url = urls[index % len(urls)]
        for context in (CROSS, LAX, STRICT):
            cases.append(insert_case(f'insert-{index}-{context}', url, line, 'http', None, 0, context,
                                     [wire.get(url, 0, context, 0), wire.get_all()]))
    for index, line in enumerate(LINES[:40]):
        cases.append(insert_case(f'insert-script-{index}', urls[index % len(urls)], line, 'script', None, EXCLUDE_HTTPONLY, LAX,
                                 [wire.get(urls[index % len(urls)], EXCLUDE_HTTPONLY, LAX, 0), wire.get_all()]))
    return cases


def jar_cases():
    cases = []
    def add(name, ops):
        cases.append((name, ops))

    url = 'https://a.example.com/x'
    add('overwrite-same-key', [wire.insert(url, 'a=1; Path=/', 'http', None, 0, STRICT),
                               wire.insert(url, 'a=2; Path=/', 'http', None, 0, STRICT),
                               wire.get(url, 0, STRICT, 0), wire.get_all()])
    add('overwrite-same-value', [wire.insert(url, 'a=1; Path=/', 'http', None, 0, STRICT),
                                 wire.insert(url, 'a=1; Path=/', 'http', None, 0, STRICT),
                                 wire.get_all()])
    add('overwrite-secure-alone', [wire.insert('https://a.example.com/', 'a=1; Secure; Path=/', 'http', None, 0, STRICT),
                                   wire.insert('http://a.example.com/', 'a=2; Path=/', 'http', None, 0, CROSS),
                                   wire.get_all()])
    add('overwrite-httponly-protected', [wire.insert(url, 'a=1; HttpOnly; Path=/', 'http', None, 0, STRICT),
                                         wire.insert(url, 'a=2; Path=/', 'script', None, EXCLUDE_HTTPONLY, STRICT),
                                         wire.get_all()])
    add('overwrite-httponly-allowed', [wire.insert(url, 'a=1; HttpOnly; Path=/', 'http', None, 0, STRICT),
                                       wire.insert(url, 'a=2; Path=/', 'http', None, 0, STRICT),
                                       wire.get_all()])
    add('expiry-max-age', [wire.insert(url, 'a=1; Max-Age=1; Path=/', 'http', None, 0, STRICT),
                           wire.advance(2 * SECOND),
                           wire.get(url, 0, STRICT, 0), wire.get_all()])
    add('expiry-zero-max-age', [wire.insert(url, 'a=1; Max-Age=0; Path=/', 'http', None, 0, STRICT),
                                wire.get_all()])
    add('expiry-expires', [wire.advance(10 * YEAR), wire.insert(url, 'a=1; Expires=Wed, 09 Jun 2021 10:18:14 GMT; Path=/', 'http', None, 0, STRICT),
                           wire.get_all(), wire.advance(400 * DAY), wire.get(url, 0, STRICT, 0), wire.get_all()])
    add('expiry-session-survives-time', [wire.insert(url, 'a=1; Path=/', 'http', None, 0, STRICT),
                                         wire.advance(10 * YEAR), wire.get_all()])
    add('delete-one', [wire.insert(url, 'a=1; Path=/', 'http', None, 0, STRICT),
                       wire.insert(url, 'b=2; Path=/', 'http', None, 0, STRICT),
                       wire.delete('a', 'a.example.com', '/', 443, 2, '1'), wire.get_all()])
    add('delete-missing', [wire.insert(url, 'a=1; Path=/', 'http', None, 0, STRICT),
                           wire.delete('a', 'a.example.com', '/', 443, 2, '2'), wire.get_all()])
    add('delete-all', [wire.insert(url, 'a=1; Path=/', 'http', None, 0, STRICT),
                       wire.insert(url, 'b=2; Path=/other', 'http', None, 0, STRICT),
                       wire.delete_all(), wire.get_all()])
    add('reopen-persistent', [wire.insert(url, 'a=1; Max-Age=3600; Path=/', 'http', None, 0, STRICT),
                              wire.insert(url, 'b=2; Path=/', 'http', None, 0, STRICT),
                              wire.reopen(), wire.get_all()])
    add('reopen-partitioned', [wire.insert(url, 'a=1; Max-Age=3600; Secure; Partitioned; Path=/', 'http', ('https://top.test', True), 0, STRICT),
                               wire.reopen(), wire.get(url, 0, STRICT, 1), wire.get_all()])
    add('reopen-after-delete', [wire.insert(url, 'a=1; Max-Age=3600; Path=/', 'http', None, 0, STRICT),
                                 wire.delete('a', 'a.example.com', '/', 443, 2, '1'), wire.reopen(), wire.get_all()])
    add('partitioned-empty', [wire.insert(url, 'a=1; Secure; Partitioned; Path=/', 'http', ('https://top.test', True), 0, STRICT),
                              wire.get(url, 0, STRICT, 1), wire.get(url, 0, STRICT, 0)])
    add('partitioned-one', [wire.insert(url, 'a=1; Secure; Partitioned; Path=/', 'http', ('https://top.test', True), 0, STRICT),
                            wire.get(url, 0, STRICT, 2, ('https://top.test', True)),
                            wire.get(url, 0, STRICT, 2, ('https://other.test', True))])
    add('partitioned-same-site-ancestor', [wire.insert(url, 'a=1; Secure; Partitioned; Path=/', 'http', ('https://top.test', False), 0, STRICT),
                                           wire.get(url, 0, STRICT, 1)])
    add('partitioned-unsecure', [wire.insert('http://a.example.com/', 'a=1; Partitioned; Path=/', 'http', ('https://top.test', True), 0, CROSS),
                                 wire.get_all()])
    add('shadowing-domain', [wire.insert(url, 'a=host; Path=/', 'http', None, 0, STRICT),
                             wire.insert(url, 'a=domain; Domain=example.com; Path=/', 'http', None, 0, STRICT),
                             wire.get(url, 0, STRICT, 0), wire.get(url, RETURN_EXCLUDED, STRICT, 0)])
    add('path-order', [wire.insert(url, 'a=1; Path=/', 'http', None, 0, STRICT),
                       wire.advance(SECOND),
                       wire.insert(url, 'b=2; Path=/x', 'http', None, 0, STRICT),
                       wire.advance(SECOND),
                       wire.insert(url, 'c=3; Path=/x/y', 'http', None, 0, STRICT),
                       wire.advance(SECOND),
                       wire.insert(url, 'd=4; Path=/x', 'http', None, 0, STRICT),
                       wire.get('https://a.example.com/x/y/z', 0, STRICT, 0), wire.get_all()])
    add('same-site-contexts', [wire.insert(url, 'a=1; SameSite=Lax; Path=/', 'http', None, 0, LAX),
                               wire.insert(url, 'b=2; SameSite=Strict; Path=/', 'http', None, 0, STRICT),
                               wire.insert(url, 'c=3; SameSite=None; Secure; Path=/', 'http', None, 0, STRICT),
                               wire.insert(url, 'd=4; Path=/', 'http', None, 0, LAX),
                               wire.get(url, 0, CROSS, 0), wire.get(url, 0, LAX, 0), wire.get(url, 0, STRICT, 0)])
    add('cross-site-set-lax', [wire.insert(url, 'a=1; SameSite=Lax; Path=/', 'http', None, 0, CROSS),
                               wire.get_all()])
    add('cross-site-set-strict-from-lax', [wire.insert(url, 'a=1; SameSite=Strict; Path=/', 'http', None, 0, LAX),
                                           wire.get_all()])
    add('cross-site-set-none-secure', [wire.insert(url, 'a=1; SameSite=None; Secure; Path=/', 'http', None, 0, CROSS),
                                       wire.get_all()])
    add('httponly-document', [wire.insert(url, 'a=1; HttpOnly; Path=/', 'http', None, 0, STRICT),
                              wire.insert(url, 'b=2; Path=/', 'script', None, EXCLUDE_HTTPONLY, STRICT),
                              wire.get(url, EXCLUDE_HTTPONLY, STRICT, 0), wire.get(url, 0, STRICT, 0)])
    add('secure-http', [wire.insert('https://a.example.com/', 'a=1; Secure; Path=/', 'http', None, 0, STRICT),
                        wire.get('http://a.example.com/', 0, STRICT, 0), wire.get('https://a.example.com/', 0, STRICT, 0)])
    add('secure-localhost', [wire.insert('http://localhost/a', 'a=1; Secure; Path=/', 'http', None, 0, STRICT),
                             wire.get('http://localhost/b', 0, STRICT, 0), wire.get('https://localhost/b', 0, STRICT, 0)])
    add('source-scheme-warning', [wire.insert('https://a.example.com/', 'a=1; Path=/', 'http', None, 0, STRICT),
                                  wire.get('http://a.example.com/', 0, STRICT, 0)])
    add('port-mismatch', [wire.insert('https://a.example.com:8443/', 'a=1; Path=/', 'http', None, 0, STRICT),
                          wire.get('https://a.example.com:8443/', 0, STRICT, 0),
                          wire.get('https://a.example.com/', 0, STRICT, 0)])
    add('domain-path-mismatch', [wire.insert(url, 'a=1; Domain=example.com; Path=/dir', 'http', None, 0, STRICT),
                                 wire.get('https://a.example.com/other', RETURN_EXCLUDED, STRICT, 0),
                                 wire.get('https://b.example.com/dir/x', RETURN_EXCLUDED, STRICT, 0),
                                 wire.get('https://other.com/dir/x', RETURN_EXCLUDED, STRICT, 0)])
    add('multi-site', [wire.insert('https://a.example.com/', 'a=1; Path=/', 'http', None, 0, STRICT),
                       wire.insert('https://b.example.com/', 'b=2; Path=/', 'http', None, 0, STRICT),
                       wire.insert('https://other.com/', 'c=3; Path=/', 'http', None, 0, STRICT),
                       wire.get('https://a.example.com/x', 0, STRICT, 0), wire.get_all()])
    add('multi-partition', [wire.insert('https://a.example.com/', 'a=1; Secure; Partitioned; Path=/', 'http', ('https://top.test', True), 0, STRICT),
                            wire.insert('https://a.example.com/', 'a=1; Secure; Partitioned; Path=/', 'http', ('https://other.test', True), 0, STRICT),
                            wire.insert('https://a.example.com/', 'a=1; Path=/', 'http', None, 0, STRICT),
                            wire.get('https://a.example.com/', 0, STRICT, 1), wire.get_all()])
    add('update-access-time', [wire.insert(url, 'a=1; Max-Age=3600; Path=/', 'http', None, 0, STRICT),
                               wire.advance(10 * SECOND),
                               wire.get(url, UPDATE_ACCESS, STRICT, 0),
                               wire.get_all()])
    add('no-update-access-time', [wire.insert(url, 'a=1; Max-Age=3600; Path=/', 'http', None, 0, STRICT),
                                  wire.advance(10 * SECOND),
                                  wire.get(url, 0, STRICT, 0),
                                  wire.get_all()])
    add('document-set-empty-name', [wire.insert(url, 'AAA', 'script', None, EXCLUDE_HTTPONLY, STRICT),
                                    wire.get(url, EXCLUDE_HTTPONLY, STRICT, 0), wire.get_all()])
    add('document-get-ambiguous', [wire.insert(url, '=x=y', 'script', None, EXCLUDE_HTTPONLY, STRICT),
                                   wire.get_all()])
    add('delete-partitioned', [wire.insert(url, 'a=1; Secure; Partitioned; Path=/', 'http', ('https://top.test', True), 0, STRICT),
                               wire.delete('a', 'a.example.com', '/', 443, 2, '1', ('https://top.test', True)),
                               wire.get_all()])
    add('many-cookies', [wire.insert(url, f'c{index}=v{index}; Path=/{index}', 'http', None, 0, STRICT) for index in range(12)]
                        + [wire.advance(SECOND), wire.get('https://a.example.com/0', 0, STRICT, 0), wire.get_all()])
    return cases


def all_cases():
    cases = parse_cases() + insert_cases() + jar_cases()
    unique = []
    seen = set()
    for name, ops in cases:
        record = wire.record(ops)
        if record in seen:
            continue
        seen.add(record)
        unique.append((name, record))
    return unique


def generate(lane):
    for index, (name, record) in enumerate(all_cases()):
        holdout = index % 3 == 0
        if (lane == 'holdout') == holdout:
            yield name, record
