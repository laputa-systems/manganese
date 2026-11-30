import struct

CONNECTS = {'accept': 0, 'refuse': 1, 'hang': 2}
WRITE_KINDS = {'hang': 1, 'reset': 2}
ENDS = {'close': 0, 'reset': 1, 'hang': 2}
MAX_SEGMENT = 16384


def short(value):
    if isinstance(value, str):
        value = value.encode('latin-1')
    if len(value) > 0xffff:
        raise ValueError('field longer than 65535 bytes')
    return struct.pack('>H', len(value)) + value


def encode(case):
    out = bytearray([1])
    out += short(case['url'])
    out.append(CONNECTS[case.get('connect', 'accept')])
    writes = case.get('writes', [])
    out += struct.pack('>H', len(writes))
    for step in writes:
        if isinstance(step, int):
            if not 1 <= step <= 0xffff:
                raise ValueError('a write step accepts 1 to 65535 bytes')
            out += struct.pack('>BH', 0, step)
        else:
            out += struct.pack('>BH', WRITE_KINDS[step], 0)
    segments = case.get('segments', [])
    out += struct.pack('>H', len(segments))
    for segment in segments:
        if not segment or len(segment) > MAX_SEGMENT:
            raise ValueError('segment length outside 1 to 16384')
        out += struct.pack('>I', len(segment)) + segment
    out.append(ENDS[case.get('end', 'close')])
    out += short(case.get('tunnel', b''))
    out += struct.pack('>I', case.get('elapse_ms', 0))
    out.append(1 if case.get('cancel') else 0)
    return bytes(out)
