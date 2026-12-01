import struct

SETUP = 0
REQUEST = 1
COOKIE = 2
ADVANCE = 3
ENTRIES = 4

DEFAULT, NO_STORE, RELOAD, NO_CACHE, FORCE_CACHE, ONLY_IF_CACHED = range(6)
INCLUDE, OMIT, SAME_ORIGIN = range(3)
NO_ABORT, ABORT_REDIRECT, ABORT_BODY = range(3)

RESPONSE = 0
ERROR = 1
PENDING = 2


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


def response(status, headers, body=b''):
    if isinstance(body, str):
        body = body.encode('utf-8')
    out = bytes([RESPONSE]) + short(status) + struct.pack('>H', len(headers))
    for name, value in headers:
        out += short(name) + short(value)
    return out + long(body) + b'\x00'


def error(code):
    return bytes([ERROR]) + struct.pack('>i', code)


def pending():
    return bytes([PENDING])


def request(url, method='GET', cache=DEFAULT, credentials=INCLUDE, headers=(), chunks=(), chunked=0,
            priority=3, referrer='', referrer_policy=0, abort=NO_ABORT, abort_arg=0, responses=()):
    if isinstance(chunks, (bytes, str)):
        chunks = [chunks]
    out = bytes([REQUEST]) + short(url) + short(method) + bytes([cache, credentials])
    out += struct.pack('>H', len(headers))
    for name, value in headers:
        out += short(name) + short(value)
    out += bytes([chunked]) + struct.pack('>H', len(chunks))
    for chunk in chunks:
        out += long(chunk)
    out += struct.pack('>H', priority) + short(referrer) + bytes([referrer_policy, abort])
    out += struct.pack('>I', abort_arg) + struct.pack('>H', len(responses))
    for item in responses:
        out += item
    return out


def cookie(url, line):
    return bytes([COOKIE]) + short(url) + short(line)


def advance(micros):
    return bytes([ADVANCE]) + struct.pack('>q', micros)


def entries():
    return bytes([ENTRIES])


def record(ops):
    return bytes([1]) + b''.join(ops)
