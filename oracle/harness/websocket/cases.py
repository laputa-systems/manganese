import random
import struct
import zlib

from wire import MAX_SEGMENT

UA = 'Manganese/1.0'


def frame(fin, opcode, payload, rsv1=False):
    first = (0x80 if fin else 0) | (0x40 if rsv1 else 0) | opcode
    length = len(payload)
    if length < 126:
        head = bytes([first, length])
    elif length < 65536:
        head = bytes([first, 126]) + struct.pack('>H', length)
    else:
        head = bytes([first, 127]) + struct.pack('>Q', length)
    return head + payload


def text(payload, fin=True):
    return frame(fin, 1, payload)


def binary(payload, fin=True):
    return frame(fin, 2, payload)


def continuation(payload, fin=True):
    return frame(fin, 0, payload)


def ping(payload=b''):
    return frame(True, 9, payload)


def pong(payload=b''):
    return frame(True, 10, payload)


def compressor(window_bits=15):
    return zlib.compressobj(level=-1, wbits=-window_bits, memLevel=8, strategy=zlib.Z_DEFAULT_STRATEGY)


def deflate(payload, stream):
    data = stream.compress(payload) + stream.flush(zlib.Z_SYNC_FLUSH)
    if not data.endswith(b'\x00\x00\xff\xff'):
        raise ValueError('raw deflate did not end with a sync-flush marker')
    return data[:-4]


def compressed(payload, stream, opcode=2, fin=True, rsv1=True):
    return frame(fin, opcode, deflate(payload, stream), rsv1)


def close_frame(code=None, reason=b''):
    payload = b'' if code is None else struct.pack('>H', code) + reason
    return frame(True, 8, payload)


def head(status='101 Switching Protocols', headers=()):
    lines = [('HTTP/1.1 ' + status).encode()]
    for name, value in headers:
        if isinstance(name, str):
            name = name.encode()
        if isinstance(value, str):
            value = value.encode()
        lines.append(name + b': ' + value)
    return b'\r\n'.join(lines) + b'\r\n\r\n'


ACCEPT = b'@ACCEPT@'


def accept(headers=(), status='101 Switching Protocols'):
    return head(status, [('Upgrade', 'websocket'), ('Connection', 'Upgrade'), ('Sec-WebSocket-Accept', ACCEPT)] + list(headers))


def segment(data, rng, style=None):
    if not data:
        return []
    style = style or rng.choice(['whole', 'whole', 'random', 'random', 'tiny', 'frame-bytes'])
    if style == 'whole':
        cuts = list(range(MAX_SEGMENT, len(data), MAX_SEGMENT))
    elif style == 'tiny':
        cuts = list(range(1, min(len(data), 40))) + list(range(40, len(data), MAX_SEGMENT))
    elif style == 'frame-bytes':
        cuts = sorted({1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14} | set(range(MAX_SEGMENT, len(data), MAX_SEGMENT)))
        cuts = [cut for cut in cuts if cut < len(data)]
    else:
        cuts = sorted(set(rng.randrange(1, len(data)) for _ in range(rng.randrange(1, 6)) if len(data) > 1))
        cuts = [cut for cut in cuts if cut < len(data)] + list(range(MAX_SEGMENT, len(data), MAX_SEGMENT))
    cuts = sorted(set(cut for cut in cuts if 0 < cut < len(data)))
    pieces, start = [], 0
    for cut in cuts + [len(data)]:
        while cut - start > MAX_SEGMENT:
            pieces.append(data[start:start + MAX_SEGMENT])
            start += MAX_SEGMENT
        if cut > start:
            pieces.append(data[start:cut])
            start = cut
    return pieces


URLS = [
    ('root', 'ws://ws1.test/'), ('plain', 'ws://ws1.test/chat'), ('path', 'ws://ws1.test/a/b/c'),
    ('query', 'ws://ws1.test/chat?room=1&user=a'), ('port', 'ws://ws1.test:8080/chat'), ('port81', 'ws://ws1.test:81/x'),
    ('ipv4', 'ws://127.0.0.1/socket'), ('ipv4port', 'ws://127.0.0.1:9001/socket'), ('percent', 'ws://ws1.test/%20a?q=%22x%22'),
    ('empty-query', 'ws://ws1.test/?x=1'), ('dot', 'ws://ws1.test./path'), ('subdomain', 'ws://a.b.ws1.test:3000/x'),
]
ORIGINS = ['http://origin.test', 'https://secure.test', 'https://secure.test:8443', 'http://localhost:8000', 'http://127.0.0.1', 'null']
SUBPROTOCOLS = [['chat'], ['chat', 'superchat'], ['a.b', 'c-d', 'e_f'], ['v1.chat']]
HEADER_SETS = [
    [],
    [('X-Test', 'yes')],
    [('Authorization', 'Bearer token'), ('X-Request-Id', '42')],
    [('Cookie', 'session=abc; theme=dark')],
    [('X-Long', 'v' * 300)],
    [('X-Dup', 'one'), ('X-Other', 'two'), ('Accept', 'application/json')],
]


def cases(lane):
    rng = random.Random(15601 if lane == 'seen' else 15602)
    out = []
    selected = URLS[:len(URLS)] if lane == 'seen' else URLS[3:] + URLS[:3]
    for index, (name, url) in enumerate(selected):
        out.append((f'{lane}-url-{index:02d}', {'url': url, 'origin': 'http://origin.test', 'user_agent': UA, 'segments': [accept()], 'end': 'close'}))
    for index, origin in enumerate(ORIGINS):
        out.append((f'{lane}-origin-{index:02d}', {'url': 'ws://ws1.test/chat', 'origin': origin, 'user_agent': UA, 'segments': [accept()], 'end': 'close'}))
    for index, protocols in enumerate(SUBPROTOCOLS):
        out.append((f'{lane}-subprotocol-{index:02d}', {'url': 'ws://ws1.test/chat', 'origin': 'http://origin.test', 'user_agent': UA,
                                                         'subprotocols': protocols, 'segments': [accept([('Sec-WebSocket-Protocol', protocols[0])])], 'end': 'close'}))
    for index, headers in enumerate(HEADER_SETS):
        out.append((f'{lane}-headers-{index:02d}', {'url': 'ws://ws1.test/chat', 'origin': 'http://origin.test', 'user_agent': UA,
                                                     'headers': headers, 'segments': [accept()], 'end': 'close'}))
    for index, agent in enumerate([UA, '', 'Mozilla/5.0 (X11; Linux x86_64) Chrome/156.0.0.0 Snoop']):
        out.append((f'{lane}-agent-{index:02d}', {'url': 'ws://ws1.test/chat', 'origin': 'http://origin.test', 'user_agent': agent,
                                                   'segments': [accept()], 'end': 'close'}))

    responses = [
        ('status200', head('200 OK', [('Content-Length', '0')])),
        ('status204', head('204 No Content', [('Content-Length', '0')])),
        ('status301', head('301 Moved Permanently', [('Location', '/x')])),
        ('status400', head('400 Bad Request', [('Content-Length', '0')])),
        ('status401', head('401 Unauthorized', [('Content-Length', '0')])),
        ('status403', head('403 Forbidden', [('Content-Length', '0')])),
        ('status500', head('500 Internal Server Error', [('Content-Length', '0')])),
        ('status503', head('503 Service Unavailable', [('Content-Length', '0')])),
        ('http10', head('101 Switching Protocols', [('Upgrade', 'websocket'), ('Connection', 'Upgrade'), ('Sec-WebSocket-Accept', ACCEPT)]).replace(b'HTTP/1.1', b'HTTP/1.0')),
        ('no-upgrade', head('101 Switching Protocols', [('Connection', 'Upgrade'), ('Sec-WebSocket-Accept', ACCEPT)])),
        ('upgrade-h2c', head('101 Switching Protocols', [('Upgrade', 'h2c'), ('Connection', 'Upgrade'), ('Sec-WebSocket-Accept', ACCEPT)])),
        ('upgrade-case', head('101 Switching Protocols', [('Upgrade', 'WebSocket'), ('Connection', 'Upgrade'), ('Sec-WebSocket-Accept', ACCEPT)])),
        ('upgrade-list', head('101 Switching Protocols', [('Upgrade', 'h2c, websocket'), ('Connection', 'Upgrade'), ('Sec-WebSocket-Accept', ACCEPT)])),
        ('upgrade-dup', head('101 Switching Protocols', [('Upgrade', 'websocket'), ('Upgrade', 'websocket'), ('Connection', 'Upgrade'), ('Sec-WebSocket-Accept', ACCEPT)])),
        ('no-connection', head('101 Switching Protocols', [('Upgrade', 'websocket'), ('Sec-WebSocket-Accept', ACCEPT)])),
        ('connection-close', head('101 Switching Protocols', [('Upgrade', 'websocket'), ('Connection', 'close'), ('Sec-WebSocket-Accept', ACCEPT)])),
        ('connection-tokens', head('101 Switching Protocols', [('Upgrade', 'websocket'), ('Connection', 'keep-alive, Upgrade'), ('Sec-WebSocket-Accept', ACCEPT)])),
        ('no-accept', head('101 Switching Protocols', [('Upgrade', 'websocket'), ('Connection', 'Upgrade')])),
        ('wrong-accept', head('101 Switching Protocols', [('Upgrade', 'websocket'), ('Connection', 'Upgrade'), ('Sec-WebSocket-Accept', 'AAAAAAAAAAAAAAAAAAAAAAAAAAA')])),
        ('dup-accept', head('101 Switching Protocols', [('Upgrade', 'websocket'), ('Connection', 'Upgrade'), ('Sec-WebSocket-Accept', ACCEPT), ('Sec-WebSocket-Accept', ACCEPT)])),
        ('deflate', accept([('Sec-WebSocket-Extensions', 'permessage-deflate')])),
        ('deflate-params', accept([('Sec-WebSocket-Extensions', 'permessage-deflate; server_no_context_takeover; client_no_context_takeover; server_max_window_bits=10')])),
        ('deflate-clientmax', accept([('Sec-WebSocket-Extensions', 'permessage-deflate; client_max_window_bits=12')])),
        ('deflate-clientmax-novalue', accept([('Sec-WebSocket-Extensions', 'permessage-deflate; client_max_window_bits')])),
        ('deflate-servermax-bad', accept([('Sec-WebSocket-Extensions', 'permessage-deflate; server_max_window_bits=20')])),
        ('deflate-clientmax-bad', accept([('Sec-WebSocket-Extensions', 'permessage-deflate; client_max_window_bits=7')])),
        ('deflate-unknown-param', accept([('Sec-WebSocket-Extensions', 'permessage-deflate; x-param=1')])),
        ('deflate-dup-param', accept([('Sec-WebSocket-Extensions', 'permessage-deflate; client_no_context_takeover; client_no_context_takeover')])),
        ('extension-other', accept([('Sec-WebSocket-Extensions', 'x-webkit-deflate-frame')])),
        ('extension-dup', accept([('Sec-WebSocket-Extensions', 'permessage-deflate'), ('Sec-WebSocket-Extensions', 'permessage-deflate')])),
        ('extension-empty', accept([('Sec-WebSocket-Extensions', '')])),
        ('subprotocol-ok', accept([('Sec-WebSocket-Protocol', 'chat')])),
        ('subprotocol-case', accept([('Sec-WebSocket-Protocol', 'Chat')])),
        ('subprotocol-dup', accept([('Sec-WebSocket-Protocol', 'chat'), ('Sec-WebSocket-Protocol', 'chat')])),
    ]
    if lane == 'holdout':
        responses = responses[len(responses) // 2:] + responses[:len(responses) // 2]
    for name, response in responses:
        case = {'url': 'ws://ws1.test/chat', 'origin': 'http://origin.test', 'user_agent': UA, 'segments': [response], 'end': 'close'}
        if name.startswith('subprotocol'):
            case['subprotocols'] = ['chat', 'other']
        elif name == 'subprotocol-case':
            case['subprotocols'] = ['chat']
        out.append((f'{lane}-{name}', case))
    for name, response, protocols in [('subprotocol-missing', accept(), ['chat']), ('subprotocol-unrequested', accept([('Sec-WebSocket-Protocol', 'chat')]), []),
                                      ('subprotocol-mismatch', accept([('Sec-WebSocket-Protocol', 'nope')]), ['chat'])]:
        out.append((f'{lane}-{name}', {'url': 'ws://ws1.test/chat', 'origin': 'http://origin.test', 'user_agent': UA, 'subprotocols': protocols,
                                       'segments': [response], 'end': 'close'}))

    frames = [
        ('text', [text(b'hello')]),
        ('text-empty', [text(b'')]),
        ('binary', [binary(bytes(range(32)))]),
        ('utf8', [text('h\u00e9llo \u2603'.encode())]),
        ('frag-text', [text(b'he', False), continuation(b'llo', True)]),
        ('frag-empty', [text(b'', False), continuation(b'', True)]),
        ('frag-split-codepoint', [text(b'\xc3', False), continuation(b'\xa9', True)]),
        ('frag-bad-codepoint', [text(b'\xc3', False), continuation(b'', True)]),
        ('binary-frag', [binary(b'abc', False), continuation(b'def', False), continuation(b'ghi', True)]),
        ('continuation-first', [continuation(b'x', True)]),
        ('new-message-unfinished', [text(b'a', False), binary(b'b', True)]),
        ('text-then-text', [text(b'a'), text(b'b')]),
        ('ping', [ping()]),
        ('ping-payload', [ping(b'probe')]),
        ('pong', [pong(b'probe')]),
        ('ping-empty-text', [text(b''), ping()]),
        ('ping-fragmented', [frame(False, 9, b'p')]),
        ('ping-large', [frame(True, 9, b'p' * 126)]),
        ('close-1000', [close_frame(1000)]),
        ('close-1000-reason', [close_frame(1000, b'bye')]),
        ('close-empty', [close_frame(None)]),
        ('close-1001', [close_frame(1001)]),
        ('close-1002', [close_frame(1002)]),
        ('close-1003', [close_frame(1003)]),
        ('close-1005', [close_frame(1005)]),
        ('close-1006', [close_frame(1006)]),
        ('close-1007', [close_frame(1007)]),
        ('close-1009', [close_frame(1009)]),
        ('close-1011', [close_frame(1011)]),
        ('close-1013', [close_frame(1013)]),
        ('close-1015', [close_frame(1015)]),
        ('close-3000', [close_frame(3000)]),
        ('close-4999', [close_frame(4999)]),
        ('close-5000', [close_frame(5000)]),
        ('close-0', [close_frame(0)]),
        ('close-1byte', [frame(True, 8, b'\x03')]),
        ('close-bad-utf8', [close_frame(1000, b'\xff')]),
        ('close-long-reason', [close_frame(1000, b'r' * 123)]),
        ('close-then-ping', [close_frame(1000), ping()]),
        ('close-then-text', [close_frame(1000), text(b'x')]),
        ('text-then-close', [text(b'hi'), close_frame(1000)]),
        ('reserved1', [bytes([0xc1, 1, 0x61])]),
        ('reserved2', [bytes([0xa1, 1, 0x61])]),
        ('reserved3', [bytes([0x91, 1, 0x61])]),
        ('opcode3', [bytes([0x83, 1, 0x61])]),
        ('opcode11', [bytes([0x8b, 0, 0])]),
        ('len125', [binary(b'a' * 125)]),
        ('len126', [binary(b'a' * 126)]),
        ('len999', [binary(b'a' * 999)]),
        ('len1000', [binary(b'a' * 1000)]),
        ('len1001', [binary(b'a' * 1001)]),
        ('len4096', [binary(b'a' * 4096)]),
        ('len65535', [binary(b'a' * 65535)]),
        ('len65536', [binary(b'b' * 65536)]),
        ('text-invalid-utf8', [text(b'\xff\xfe')]),
        ('text-overlong', [text(b'\xc0\xaf')]),
        ('ping-then-big', [ping(b'p'), binary(b'a' * 2000)]),
        ('big-then-ping', [binary(b'a' * 2000), ping(b'p')]),
    ]
    if lane == 'holdout':
        frames = frames[::-1]
    for name, frames_list in frames:
        data = b''.join(frames_list)
        for index, style in enumerate(['whole', 'random']):
            case = {'url': 'ws://ws1.test/chat', 'origin': 'http://origin.test', 'user_agent': UA,
                    'segments': [accept()] + segment(data, rng, style), 'end': 'close'}
            if index == 1 and name not in ('len65535', 'len65536'):
                case['end'] = 'reset'
            out.append((f'{lane}-frame-{name}-{index}', case))

    actions = [
        ('text', [('send', True, 1, b'hello')]),
        ('text-empty', [('send', True, 1, b'')]),
        ('binary', [('send', True, 2, bytes(range(32)))]),
        ('frag-text', [('send', False, 1, b'he'), ('send', True, 0, b'llo')]),
        ('frag-split-codepoint', [('send', False, 1, b'\xc3'), ('send', True, 0, b'\xa9')]),
        ('bad-utf8', [('send', True, 1, b'\xff')]),
        ('bad-continuation-utf8', [('send', False, 1, b'he'), ('send', True, 0, b'\xff')]),
        ('len126', [('send', True, 2, b'b' * 126)]),
        ('len1000', [('send', True, 2, b'b' * 1000)]),
        ('len65536', [('send', True, 2, b'b' * 65536)]),
        ('close-1000', [('close', 1000, b'')]),
        ('close-reason', [('close', 3000, b'bye')]),
        ('close-1005', [('close', 1005, b'')]),
        ('close-999', [('close', 999, b'')]),
        ('close-1006', [('close', 1006, b'')]),
        ('close-1014', [('close', 1014, b'')]),
        ('close-5000', [('close', 5000, b'')]),
        ('close-bad-utf8-reason', [('close', 1000, b'\xff')]),
        ('close-long-reason', [('close', 1000, b'r' * 124)]),
        ('send-close', [('send', True, 1, b'hi'), ('close', 1000, b'')]),
        ('close-send', [('close', 1000, b''), ('send', True, 1, b'hi')]),
    ]
    if lane == 'holdout':
        actions = actions[len(actions) // 2:] + actions[:len(actions) // 2]
    for name, script in actions:
        out.append((f'{lane}-send-{name}', {'url': 'ws://ws1.test/chat', 'origin': 'http://origin.test', 'user_agent': UA,
                                            'segments': [accept()], 'end': 'hang', 'actions': script}))

    for name, response, end, frame_data in [
        ('reset', accept(), 'reset', text(b'hi')),
        ('reset-close', accept(), 'reset', close_frame(1000)),
        ('reset-none', accept(), 'reset', b''),
        ('close-after-text', accept(), 'close', text(b'hi')),
        ('close-after-frag', accept(), 'close', text(b'he', False) + continuation(b'llo', True)),
        ('hang', accept(), 'hang', text(b'hi')),
        ('hang-none', accept(), 'hang', b''),
    ]:
        out.append((f'{lane}-end-{name}', {'url': 'ws://ws1.test/chat', 'origin': 'http://origin.test', 'user_agent': UA,
                                           'segments': [response] + segment(frame_data, rng, 'random'), 'end': end}))
    for name in ['backpressure', 'backpressure-close']:
        data = text(b'a') + binary(b'b' * 2500) + ping(b'p')
        if name.endswith('close'):
            data += close_frame(1000, b'done')
        out.append((f'{lane}-{name}', {'url': 'ws://ws1.test/chat', 'origin': 'http://origin.test', 'user_agent': UA,
                                       'segments': [accept()] + segment(data, rng, 'random'), 'end': 'close', 'backpressure': True}))

    for index in range(30 if lane == 'seen' else 60):
        response = accept() if rng.randrange(4) else accept([('Sec-WebSocket-Protocol', 'chat')]) if rng.randrange(2) else head('200 OK')
        pieces = []
        has_close = False
        for _ in range(rng.randrange(1, 4)):
            kind = rng.randrange(7)
            if kind == 0:
                pieces.append(text(bytes(rng.randrange(32, 127) for _ in range(rng.randrange(0, 40)))))
            elif kind == 1:
                pieces.append(binary(bytes(rng.randrange(256) for _ in range(rng.randrange(0, 60)))))
            elif kind == 2:
                pieces.append(text(b'frag', False) + continuation(b'ment', True))
            elif kind == 3:
                pieces.append(ping(bytes([rng.randrange(97, 123)])))
            elif kind == 4:
                pieces.append(close_frame(rng.choice([1000, 1001, 3000, 4999]), b''))
                has_close = True
            elif kind == 5:
                pieces.append(binary(b'x' * rng.choice([125, 126, 1000, 4096])))
            else:
                pieces.append(text(bytes([rng.randrange(32, 127)])))
        data = b''.join(pieces)
        case = {'url': f'ws://ws1.test/r{index}', 'origin': 'http://origin.test', 'user_agent': UA,
                'segments': [response] + segment(data, rng, rng.choice(['whole', 'random', 'tiny'])),
                'end': rng.choice(['close', 'close', 'reset', 'hang']), 'backpressure': bool(rng.randrange(3) == 0) and not has_close}
        if rng.randrange(5) == 0:
            case['subprotocols'] = ['chat']
        out.append((f'{lane}-random-{index:03d}', case))

    deflated = accept([('Sec-WebSocket-Extensions', 'permessage-deflate')])
    deflated_no_takeover = accept([('Sec-WebSocket-Extensions', 'permessage-deflate; server_no_context_takeover; client_no_context_takeover')])
    deflated_client_max = accept([('Sec-WebSocket-Extensions', 'permessage-deflate; client_max_window_bits=9')])
    deflated_client_max_10 = accept([('Sec-WebSocket-Extensions', 'permessage-deflate; client_max_window_bits=10')])
    deflated_server_max = accept([('Sec-WebSocket-Extensions', 'permessage-deflate; server_max_window_bits=10')])

    def deflate_frames(name, response, data, end='close'):
        for index, style in enumerate(['whole', 'random']):
            case = {'url': 'ws://ws1.test/chat', 'origin': 'http://origin.test', 'user_agent': UA,
                    'segments': [response] + segment(data, rng, style), 'end': end}
            if index == 1 and end == 'close':
                case['end'] = 'reset'
            out.append((f'{lane}-deflate-{name}-{index}', case))

    deflate_frames('text', deflated, compressed(b'hello', compressor(), opcode=1))
    deflate_frames('binary', deflated, compressed(bytes(range(32)), compressor()))
    deflate_frames('empty', deflated, compressed(b'', compressor(), opcode=1))
    deflate_frames('empty-frame', deflated, frame(True, 1, b'', rsv1=True))
    stream = compressor()
    whole = deflate(b'hello world hello world', stream)
    split = len(whole) // 2
    deflate_frames('fragmented', deflated,
                   frame(False, 1, whole[:split], rsv1=True) + continuation(whole[split:], True))
    deflate_frames('control-between-fragments', deflated,
                   frame(False, 1, whole[:1], rsv1=True) + ping(b'probe') + continuation(whole[1:], True))
    deflate_frames('empty-fragmented', deflated,
                   frame(False, 1, b'\x00', rsv1=True) + continuation(b'', True))
    stream = compressor()
    takeover = compressed(b'a' * 40, stream, opcode=1) + compressed(b'a' * 40, stream, opcode=1)
    deflate_frames('context-takeover', deflated, takeover)
    stream = compressor()
    no_context = compressed(b'a' * 40, stream, opcode=1) + compressed(b'a' * 40, compressor(), opcode=1)
    deflate_frames('server-no-context-takeover', deflated_no_takeover, no_context)
    deflate_frames('mixed', deflated,
                   compressed(b'compressed', compressor(), opcode=1) + text(b'plain') + compressed(b'again', compressor(), opcode=1))
    deflate_frames('invalid', deflated, frame(True, 1, b'\xde\xad\xbe', rsv1=True))
    deflate_frames('rsv1-continuation', deflated,
                   frame(False, 1, b'\x00', rsv1=True) + frame(True, 0, b'\x00\x00', rsv1=True))
    deflate_frames('unnegotiated', accept(), compressed(b'hello', compressor(), opcode=1))
    deflate_frames('ping-first', deflated, ping(b'probe') + compressed(b'hello', compressor(), opcode=1))
    deflate_frames('then-close', deflated, compressed(b'hello', compressor(), opcode=1) + close_frame(1000, b'done'))
    large = b'The quick brown fox jumps over the lazy dog. ' * 4000
    deflate_frames('large-output', deflated, compressed(large, compressor(), opcode=1))
    noise = bytes(random.Random(9001).randrange(256) for _ in range(70000))
    deflate_frames('large-compressed', deflated, compressed(noise, compressor()))

    def deflate_send(name, response, actions, end='hang'):
        out.append((f'{lane}-deflate-send-{name}', {'url': 'ws://ws1.test/chat', 'origin': 'http://origin.test',
                                                    'user_agent': UA, 'segments': [response], 'actions': actions, 'end': end}))

    deflate_send('text', deflated, [('send', True, 1, b'hello')])
    deflate_send('empty', deflated, [('send', True, 1, b'')])
    deflate_send('binary', deflated, [('send', True, 2, bytes(range(32)))])
    deflate_send('fragmented', deflated, [('send', False, 1, b'he'), ('send', True, 0, b'llo')])
    deflate_send('context-takeover', deflated, [('send', True, 1, b'a' * 40), ('send', True, 1, b'a' * 40)])
    deflate_send('no-context-takeover', deflated_no_takeover,
                 [('send', True, 1, b'a' * 40), ('send', True, 1, b'a' * 40)])
    deflate_send('client-max-window-bits', deflated_client_max, [('send', True, 1, b'a' * 40)])
    deflate_send('large', deflated, [('send', True, 2, noise)])
    first = noise[:40000]
    second = bytes(random.Random(9002).randrange(256) for _ in range(40000))
    deflate_send('fragmented-large', deflated, [('send', False, 2, first), ('send', True, 0, second)])
    deflate_send('then-close', deflated, [('send', True, 1, b'hi'), ('close', 1000, b'')])
    deflate_send('invalid-utf8', deflated, [('send', True, 1, b'\xff')])

    if lane == 'holdout':
        deflate_frames('text-alt', deflated, compressed(b'holdout text', compressor(), opcode=1))
        deflate_frames('binary-alt', deflated, compressed(bytes(range(64)), compressor()))
        stream = compressor()
        alt = deflate(b'holdout fragmented message', stream)
        deflate_frames('fragmented-alt', deflated,
                       frame(False, 2, alt[:3], rsv1=True) + continuation(alt[3:], True))
        deflate_frames('invalid-alt', deflated, frame(True, 1, b'\xff\xff\xff', rsv1=True))
        deflate_frames('ping-between-alt', deflated,
                       ping(b'alt') + compressed(b'holdout ping', compressor(), opcode=1))

    truncated = deflate(b'hello world hello world', compressor())[:-3]
    deflate_frames('truncated', deflated, frame(True, 1, truncated, rsv1=True))
    deflate_frames('ping-rsv1', deflated, frame(True, 9, b'probe', rsv1=True))
    deflate_frames('close-rsv1', deflated, frame(True, 8, b'\x03\xe8bye', rsv1=True))
    deflate_frames('server-max-window-bits', deflated_server_max, compressed(b'server window bits', compressor(10), opcode=1))
    deflate_send('client-max-window-bits-10', deflated_client_max_10, [('send', True, 1, b'a' * 40)])

    for _, case in out:
        case.setdefault('accept_language', 'en-US,en;q=0.9')
    if lane == 'holdout':
        for index, (_, case) in enumerate(out):
            separator = '&' if '?' in case['url'] else '?'
            case['url'] = f"{case['url']}{separator}lane=h{index:03d}"
    return out


def generate(lane):
    return cases(lane)


def random_case(rng):
    if rng.randrange(2):
        response = accept([('Sec-WebSocket-Extensions', 'permessage-deflate')]) if rng.randrange(2) else accept()
        pieces = []
        for _ in range(rng.randrange(1, 5)):
            kind = rng.randrange(5)
            if kind == 0:
                pieces.append(text(bytes(rng.randrange(256) for _ in range(rng.randrange(0, 300)))))
            elif kind == 1:
                pieces.append(binary(bytes(rng.randrange(256) for _ in range(rng.randrange(0, 3000)))))
            elif kind == 2:
                pieces.append(ping(bytes(rng.randrange(97, 123) for _ in range(rng.randrange(0, 20)))))
            elif kind == 3:
                pieces.append(close_frame(1000, b''))
            else:
                pieces.append(text(b'f', False) + continuation(b'g', True))
        return {'url': 'ws://ws1.test/fuzz', 'origin': 'http://origin.test', 'user_agent': UA, 'accept_language': 'en-US,en;q=0.9',
                'segments': [response] + segment(b''.join(pieces), rng), 'end': 'close'}
    return {'url': 'ws://ws1.test/fuzz', 'origin': 'http://origin.test', 'user_agent': UA, 'accept_language': 'en-US,en;q=0.9',
            'segments': segment(accept(), rng), 'end': 'close'}


def random_response(rng):
    return accept() if rng.randrange(2) else head('101 Switching Protocols', [('Upgrade', 'websocket'), ('Connection', 'Upgrade'), ('Sec-WebSocket-Accept', ACCEPT)])
