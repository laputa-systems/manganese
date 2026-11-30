import struct

SOURCE = {'http': 1, 'script': 2, 'other': 3}

CREATE = 0
INSERT = 1
GET = 2
DELETE = 3
DELETE_ALL = 4
GET_ALL = 5
REOPEN = 6
ADVANCE = 7


def short(value):
    if isinstance(value, str):
        value = value.encode('utf-8')
    if len(value) > 0xffff:
        raise ValueError('short field longer than 65535 bytes')
    return struct.pack('>H', len(value)) + value


def partition(key):
    if key is None:
        return b'\x00'
    site, ancestor = key
    return b'\x01' + short(site) + bytes([1 if ancestor else 0])


def create(url, line, source='http', key=None):
    return bytes([CREATE]) + short(url) + short(line) + bytes([SOURCE[source]]) + partition(key)


def insert(url, line, source='http', key=None, flags=0, context=0):
    return bytes([INSERT]) + short(url) + short(line) + bytes([SOURCE[source]]) + partition(key) + bytes([flags, context])


def get(url, flags=0, context=0, mode=0, key=None):
    out = bytes([GET]) + short(url) + bytes([flags, context, mode])
    if mode == 2:
        out += partition(key)
    return out


def delete(name, domain, path, port, scheme, value, key=None):
    return bytes([DELETE]) + short(name) + short(domain) + short(path) + struct.pack('>i', port) + bytes([scheme]) + short(value) + partition(key)


def delete_all():
    return bytes([DELETE_ALL])


def get_all():
    return bytes([GET_ALL])


def reopen():
    return bytes([REOPEN])


def advance(micros):
    return bytes([ADVANCE]) + struct.pack('>q', micros)


def record(ops):
    return bytes([1]) + b''.join(ops)
