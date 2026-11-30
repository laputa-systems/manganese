import random
import struct

from wire import MAX_SEGMENT, encode

DOMAIN_URLS = [
    'http://socks.test/', 'http://socks.test:8080/path?q=1', 'http://a.b.c.socks.test/', 'http://xn--bcher-kva.test/',
    'http://user:pass@socks.test/secret', 'http://socks.test:443/', 'http://socks.test:1/', 'http://socks.test:65535/',
    'http://socks.test./', 'http://manganese.invalid:8123/witness', 'http://socks.test/page#fragment', 'http://x/',
]
LOOPBACK_URLS = [
    'http://localhost/', 'http://localhost:9871/local', 'http://sub.localhost/', 'http://localhost./', 'http://127.0.0.1/',
    'http://127.0.0.1:1080/', 'http://127.1.2.3:8000/', 'http://[::1]/', 'http://[::1]:8080/p', 'http://0.0.0.0/',
    'http://[::ffff:7f00:1]/',
]
ADDRESS_URLS = ['http://10.0.0.1/', 'http://192.168.1.1:3000/', 'http://[2001:db8::1]/', 'http://[fe80::1]:81/']
URLS = DOMAIN_URLS + LOOPBACK_URLS + ADDRESS_URLS

METHOD_OK = b'\x05\x00'
REPLY_IPV4 = b'\x05\x00\x00\x01\x7f\x00\x00\x01\x04\x38'
REPLY_IPV6 = b'\x05\x00\x00\x04' + bytes(range(16)) + b'\x1f\x90'
TUNNEL_BYTES = b'HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok'
REQUEST_BYTES = b'GET / HTTP/1.1\r\nHost: socks.test\r\n\r\n'


def domain_reply(name, code=0):
    return bytes([5, code, 0, 3, len(name)]) + name + b'\x00\x50'


def host_url(length):
    if length <= len('.test'):
        return 'http://' + 'h' * length + '/'
    body = ''.join('.' if index % 64 == 63 else 'h' for index in range(length - len('.test')))
    if body.endswith('.'):
        body = body[:-1] + 'h'
    return f'http://{body}.test/'


def conformance_cases():
    named = []

    def add(name, **case):
        case.setdefault('url', 'http://socks.test/')
        named.append((name, case))

    for index, url in enumerate(URLS):
        add(f'url-{index:02d}', url=url, segments=[METHOD_OK, REPLY_IPV4 + TUNNEL_BYTES], tunnel=REQUEST_BYTES)
    for length in (1, 62, 63, 64, 127, 253, 254, 255, 256, 300):
        add(f'host-length-{length}', url=host_url(length), segments=[METHOD_OK, REPLY_IPV4])

    for connect in ('refuse', 'hang'):
        add(f'relay-{connect}', connect=connect)
    for elapse in (1, 29999, 30000, 239999, 240000, 600000):
        add(f'relay-hang-elapse-{elapse}', connect='hang', elapse_ms=elapse)
    add('relay-hang-cancel', connect='hang', cancel=True)
    add('relay-refuse-loopback', connect='refuse', url='http://127.0.0.1:8080/')

    for version in (0, 4, 6, 0x45, 0xff):
        add(f'greeting-version-{version}', segments=[bytes([version, 0])])
    for method in (1, 2, 3, 0x80, 0xfe, 0xff):
        add(f'greeting-method-{method}', segments=[bytes([5, method])])
    for end in ('close', 'reset', 'hang'):
        add(f'greeting-empty-{end}', end=end)
        add(f'greeting-short-{end}', segments=[b'\x05'], end=end)
        add(f'reply-empty-{end}', segments=[METHOD_OK], end=end)

    for code in range(1, 256):
        add(f'reply-code-{code}', segments=[METHOD_OK, bytes([5, code, 0, 1, 0, 0, 0, 0, 0, 0])])
    for code in list(range(1, 10)) + [0x7f, 0x80, 0xff]:
        add(f'reply-code-{code}-domain', segments=[METHOD_OK, domain_reply(b'refused.test', code)])
        add(f'reply-code-{code}-short', segments=[METHOD_OK, bytes([5, code, 0])], end='close')
    for version in (0, 4, 6, 0xff):
        add(f'reply-version-{version}', segments=[METHOD_OK, bytes([version]) + REPLY_IPV4[1:]])
    for reserved in (1, 0x80, 0xff):
        add(f'reply-reserved-{reserved}', segments=[METHOD_OK, REPLY_IPV4[:2] + bytes([reserved]) + REPLY_IPV4[3:]])
    for kind in (0, 2, 5, 0x7f, 0xff):
        add(f'reply-address-type-{kind}', segments=[METHOD_OK, bytes([5, 0, 0, kind, 4]) + b'\x00' * 8])
    for size in (0, 1, 9, 64, 255):
        name = bytes(ord('a') + index % 26 for index in range(size))
        add(f'reply-domain-{size}', segments=[METHOD_OK, domain_reply(name) + TUNNEL_BYTES], tunnel=REQUEST_BYTES)
    add('reply-ipv6', segments=[METHOD_OK, REPLY_IPV6 + TUNNEL_BYTES])
    add('reply-code-and-version-bad', segments=[METHOD_OK, b'\x04\x01\x00\x01' + b'\x00' * 6])

    for name, reply in (('ipv4', REPLY_IPV4), ('ipv6', REPLY_IPV6), ('domain', domain_reply(b'bound.test'))):
        for cut in range(1, len(reply)):
            for end in ('close', 'reset', 'hang'):
                add(f'truncated-{name}-{cut:02d}-{end}', segments=[METHOD_OK, reply[:cut]], end=end)

    whole = METHOD_OK + REPLY_IPV4 + TUNNEL_BYTES
    add('fragment-bytes', segments=[bytes([byte]) for byte in whole])
    add('fragment-coalesced', segments=[whole])
    add('fragment-reply-and-data', segments=[METHOD_OK, REPLY_IPV4 + TUNNEL_BYTES], end='hang')
    for cut in range(1, len(REPLY_IPV4)):
        add(f'fragment-reply-split-{cut:02d}', segments=[METHOD_OK, REPLY_IPV4[:cut], REPLY_IPV4[cut:] + TUNNEL_BYTES])
    for cut in range(1, len(METHOD_OK + REPLY_IPV4)):
        joined = METHOD_OK + REPLY_IPV4
        add(f'fragment-handshake-split-{cut:02d}', segments=[joined[:cut], joined[cut:]], tunnel=REQUEST_BYTES)
    add('fragment-domain-reply-bytes', segments=[METHOD_OK] + [bytes([byte]) for byte in domain_reply(b'frag.test')] + [TUNNEL_BYTES])

    connect_len = 7 + len('socks.test')
    add('write-bytewise', writes=[1] * (3 + connect_len), segments=[METHOD_OK, REPLY_IPV4])
    add('write-split-greeting', writes=[2, 1], segments=[METHOD_OK, REPLY_IPV4])
    add('write-split-connect', writes=[3, 4, 5, 100], segments=[METHOD_OK, REPLY_IPV4])
    add('write-hang-greeting', writes=['hang'], segments=[METHOD_OK, REPLY_IPV4])
    add('write-hang-greeting-partial', writes=[1, 'hang'], segments=[METHOD_OK, REPLY_IPV4])
    add('write-hang-connect', writes=[3, 'hang'], segments=[METHOD_OK, REPLY_IPV4])
    add('write-hang-connect-partial', writes=[3, 6, 'hang'], segments=[METHOD_OK, REPLY_IPV4])
    add('write-reset-greeting', writes=['reset'], segments=[METHOD_OK, REPLY_IPV4])
    add('write-reset-greeting-partial', writes=[2, 'reset'], segments=[METHOD_OK, REPLY_IPV4])
    add('write-reset-connect', writes=[3, 'reset'], segments=[METHOD_OK, REPLY_IPV4])
    add('write-reset-connect-partial', writes=[3, 9, 'reset'], segments=[METHOD_OK, REPLY_IPV4])
    add('write-hang-before-reply', writes=[3, 'hang'], segments=[METHOD_OK])
    add('write-greeting-before-bad-method', writes=[1, 1, 1], segments=[b'\x05\xff'])

    for phase, case in (
        ('greeting-write', dict(writes=['hang'])),
        ('greeting-write-partial', dict(writes=[2, 'hang'])),
        ('greeting-read', dict(end='hang')),
        ('greeting-read-partial', dict(segments=[b'\x05'], end='hang')),
        ('connect-write', dict(writes=[3, 'hang'], segments=[METHOD_OK])),
        ('connect-write-partial', dict(writes=[3, 5, 'hang'], segments=[METHOD_OK])),
        ('reply-read', dict(segments=[METHOD_OK], end='hang')),
        ('reply-header-partial', dict(segments=[METHOD_OK, REPLY_IPV4[:3]], end='hang')),
        ('reply-address-partial', dict(segments=[METHOD_OK, REPLY_IPV4[:7]], end='hang')),
        ('reply-domain-partial', dict(segments=[METHOD_OK, domain_reply(b'bound.test')[:9]], end='hang')),
    ):
        add(f'cancel-{phase}', cancel=True, **case)
        add(f'stall-{phase}', **case)
        for elapse in (29999, 30000, 45000):
            add(f'stall-{phase}-elapse-{elapse}', elapse_ms=elapse, **case)
        add(f'cancel-{phase}-after-timeout', elapse_ms=30000, cancel=True, **case)
    add('cancel-tunnel-pending', segments=[METHOD_OK, REPLY_IPV4], end='hang', cancel=True)
    add('cancel-tunnel-eof', segments=[METHOD_OK, REPLY_IPV4 + TUNNEL_BYTES], cancel=True)
    add('cancel-tunnel-write-pending', writes=[3, 17, 'hang'], segments=[METHOD_OK, REPLY_IPV4], tunnel=REQUEST_BYTES, cancel=True)
    add('cancel-after-failure', segments=[METHOD_OK, bytes([5, 1, 0, 1, 0, 0, 0, 0, 0, 0])], cancel=True)
    add('tunnel-elapse-no-deadline', segments=[METHOD_OK, REPLY_IPV4], end='hang', elapse_ms=600000)

    for end in ('close', 'reset', 'hang'):
        add(f'tunnel-end-{end}', segments=[METHOD_OK, REPLY_IPV4, TUNNEL_BYTES], end=end, tunnel=REQUEST_BYTES)
    add('tunnel-write-partial', writes=[3, 17, 1, 2, 3], segments=[METHOD_OK, REPLY_IPV4 + TUNNEL_BYTES], tunnel=REQUEST_BYTES)
    add('tunnel-write-hang', writes=[3, 17, 4, 'hang'], segments=[METHOD_OK, REPLY_IPV4 + TUNNEL_BYTES], tunnel=REQUEST_BYTES)
    add('tunnel-write-reset', writes=[3, 17, 'reset'], segments=[METHOD_OK, REPLY_IPV4 + TUNNEL_BYTES], tunnel=REQUEST_BYTES)
    add('tunnel-large', segments=[METHOD_OK, REPLY_IPV4] + [bytes([index]) * MAX_SEGMENT for index in range(4)],
        tunnel=bytes(range(256)) * 200)
    return named


def random_host(rng):
    labels = [''.join(rng.choice('abcdefghijklmnopqrstuvwxyz0123456789') for _ in range(rng.randrange(1, 20)))
              for _ in range(rng.randrange(1, 4))]
    return '.'.join(labels) + '.test'


def random_url(rng):
    if rng.randrange(4) == 0:
        port = rng.choice(['', ':81', ':443', ':8080', ':1080', f':{rng.randrange(1, 65536)}'])
        if port == ':80':
            port = ''
        return f'http://{random_host(rng)}{port}/'
    return rng.choice(URLS)


def random_reply(rng):
    kind = rng.choice([1, 3, 4, 1, 3, rng.randrange(256)])
    code = 0 if rng.randrange(3) else rng.randrange(256)
    if kind == 3:
        size = rng.randrange(0, 40)
        address = bytes([size]) + bytes(rng.randrange(97, 123) for _ in range(size))
    elif kind == 1:
        address = bytes(rng.randrange(256) for _ in range(4))
    elif kind == 4:
        address = bytes(rng.randrange(256) for _ in range(16))
    else:
        address = bytes(rng.randrange(256) for _ in range(rng.randrange(0, 12)))
    version = 5 if rng.randrange(8) else rng.randrange(256)
    reserved = 0 if rng.randrange(8) else rng.randrange(256)
    return bytes([version, code, reserved, kind]) + address + struct.pack('>H', rng.randrange(65536))


def random_greeting(rng):
    if rng.randrange(8):
        return METHOD_OK
    return bytes([5 if rng.randrange(2) else rng.randrange(256), rng.randrange(256)])


def segment(data, rng):
    if not data:
        return []
    style = rng.choice(['whole', 'whole', 'random', 'bytes'])
    if style == 'whole':
        cuts = list(range(MAX_SEGMENT, len(data), MAX_SEGMENT))
    elif style == 'bytes':
        cuts = list(range(1, min(len(data), 48))) + list(range(48, len(data), MAX_SEGMENT))
    else:
        cuts = sorted(set(rng.randrange(1, len(data)) for _ in range(rng.randrange(1, 6)))) if len(data) > 1 else []
        cuts += [cut for cut in range(MAX_SEGMENT, len(data), MAX_SEGMENT) if cut > (cuts[-1] if cuts else 0)]
    points = [0] + cuts + [len(data)]
    return [data[start:end] for start, end in zip(points, points[1:]) if end > start]


def random_writes(rng):
    if rng.randrange(3):
        return []
    steps = [rng.choice([1, 1, 2, 3, 5, 8, 17, 64]) for _ in range(rng.randrange(1, 8))]
    if rng.randrange(2):
        steps.append(rng.choice(['hang', 'reset']))
    return steps


def random_case(rng):
    data = random_greeting(rng) + random_reply(rng)
    if rng.randrange(3):
        data += bytes(rng.randrange(256) for _ in range(rng.randrange(0, 200)))
    if rng.randrange(4) == 0:
        data = data[:rng.randrange(len(data) + 1)]
    case = {
        'url': random_url(rng),
        'connect': rng.choice(['accept'] * 10 + ['refuse', 'hang']),
        'writes': random_writes(rng),
        'segments': segment(data, rng),
        'end': rng.choice(['close', 'reset', 'hang']),
        'tunnel': bytes(rng.randrange(256) for _ in range(rng.randrange(0, 64))) if rng.randrange(2) else b'',
        'elapse_ms': rng.choice([0, 0, 0, 1, 29999, 30000, 239999, 240000, rng.randrange(1, 300000)]),
        'cancel': rng.randrange(3) == 0,
    }
    return case


def generate(lane):
    rng = random.Random({'seen': 1201, 'holdout': 1202}[lane])
    if lane == 'seen':
        items = [(f'seen-{name}', case) for name, case in conformance_cases()]
        items += [(f'seen-random-{index:03d}', random_case(rng)) for index in range(250)]
    else:
        items = [(f'holdout-random-{index:03d}', random_case(rng)) for index in range(420)]
    return [(name, encode(case)) for name, case in items]
