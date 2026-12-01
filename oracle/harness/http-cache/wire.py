import struct

SETUP = 0
REQUEST = 1
ADVANCE = 2
RESTART = 3
ENTRIES = 4
FAULT = 5

NORMAL, BYPASS, VALIDATE, DISABLE, ONLY_FROM_CACHE, ASYNC_REVALIDATION, BYPASS_ASYNC = range(7)

RESPONSE = 0
ERROR = 1

OPEN_OR_CREATE, OPEN, CREATE, DOOM, ENTRY_DOOM, READ_META, WRITE_META, READ_BODY, WRITE_BODY = range(9)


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


def setup(max_bytes, mode=0):
    return bytes([SETUP]) + struct.pack('>I', max_bytes) + bytes([mode])


def response(status, headers, body=b'', truncated=None):
    if isinstance(body, str):
        body = body.encode('utf-8')
    out = bytes([RESPONSE]) + short(status) + struct.pack('>H', len(headers))
    for name, value in headers:
        out += short(name) + short(value)
    out += long(body)
    if truncated is None:
        out += b'\x00'
    else:
        after, error = truncated
        out += b'\x01' + struct.pack('>Ii', after, error)
    return out


def error(code):
    return bytes([ERROR]) + struct.pack('>i', code)


def request(url, method='GET', load=NORMAL, headers=(), body=b'', responses=()):
    if isinstance(body, str):
        body = body.encode('utf-8')
    out = bytes([REQUEST]) + short(url) + short(method) + bytes([load]) + struct.pack('>H', len(headers))
    for name, value in headers:
        out += short(name) + short(value)
    out += long(body) + struct.pack('>H', len(responses))
    for item in responses:
        out += item
    return out


def advance(micros):
    return bytes([ADVANCE]) + struct.pack('>q', micros)


def restart():
    return bytes([RESTART])


def entries():
    return bytes([ENTRIES])


def fault(kind, key='', stream=0, at=0, error_code=-2):
    return bytes([FAULT, kind]) + short(key) + bytes([stream]) + struct.pack('>Ii', at, error_code)


def record(ops):
    return bytes([1]) + b''.join(ops)
