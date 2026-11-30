import struct

ENDS = {'close': 0, 'reset': 1, 'hang': 2}
MAX_SEGMENT = 16384


def short(value):
    if isinstance(value, str):
        value = value.encode('utf-8')
    if len(value) > 0xffff:
        raise ValueError('short field longer than 65535 bytes')
    return struct.pack('>H', len(value)) + value


def long(value):
    if isinstance(value, str):
        value = value.encode('utf-8')
    return struct.pack('>I', len(value)) + value


def encode(case):
    out = bytearray([1])
    out += short(case['url'])
    out += short(case['origin'])
    out += short(case.get('user_agent', ''))
    out += short(case.get('accept_language', ''))
    subprotocols = case.get('subprotocols', [])
    out += struct.pack('>H', len(subprotocols))
    for value in subprotocols:
        out += short(value)
    headers = case.get('headers', [])
    out += struct.pack('>H', len(headers))
    for name, value in headers:
        out += short(name) + short(value)
    segments = case['segments']
    out += struct.pack('>H', len(segments))
    for segment in segments:
        if not segment or len(segment) > MAX_SEGMENT:
            raise ValueError('segment length outside 1 to 16384')
        out += long(segment)
    out.append(ENDS[case.get('end', 'close')])
    actions = case.get('actions', [])
    out += struct.pack('>H', len(actions))
    for action in actions:
        if action[0] == 'send':
            _, fin, opcode, payload = action
            out.append(0)
            out.append(1 if fin else 0)
            out.append(opcode)
            out += long(payload)
        else:
            _, code, reason = action
            out.append(1)
            out += struct.pack('>H', code) + short(reason)
    out.append(1 if case.get('backpressure') else 0)
    return bytes(out)
