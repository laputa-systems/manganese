import struct

SETUP = 0
SETTINGS = 1
REQUEST = 2
DOMAIN = 3

COOKIES, LEGACY_COOKIE_ACCESS, STORAGE_ACCESS, TOP_LEVEL_STORAGE_ACCESS, FEDERATED_IDENTITY_SHARING, LEGACY_COOKIE_SCOPE = range(6)

ALLOW, BLOCK, SESSION_ONLY = 1, 2, 4

WEBUI, COMPONENT, POLICY, SUPERVISED, CUSTOM_EXTENSION, INSTALLED_WEBAPP, NOTIFICATION, ONE_TIME, PREF, JS_OPTIMIZER, \
    EXTENSION_INSTALL_TIME, TESTS, OTHER_TESTS, DEFAULT, NONE = range(15)

UNSET, NON_SECURE, SECURE = range(3)

TOP_LEVEL_STORAGE_ACCESS_GRANT = 1
STORAGE_ACCESS_GRANT = 2
FORCE_DISABLE_THIRD_PARTY = 4
STORAGE_ACCESS_GRANT_HEADER = 8
SANDBOX_SAME_SITE_NONE = 16
FORCE_ENABLE_THIRD_PARTY = 32


def short(value):
    if isinstance(value, str):
        value = value.encode('utf-8')
    if len(value) > 0xffff:
        raise ValueError('short field longer than 65535 bytes')
    return struct.pack('>H', len(value)) + value


def schemes(values):
    return struct.pack('>H', len(values)) + b''.join(short(value) for value in values)


def setup(block_third_party_cookies=False, secure_schemes=(), matching_schemes=(), third_party_schemes=(), secure_origins=()):
    out = bytes([SETUP, 1 if block_third_party_cookies else 0])
    out += schemes(list(secure_schemes)) + schemes(list(matching_schemes)) + schemes(list(third_party_schemes))
    out += struct.pack('>H', len(secure_origins))
    for origin, sites in secure_origins:
        out += short(origin) + schemes(list(sites))
    return out


def rule(primary, secondary='*', setting=ALLOW, source=NONE, incognito=False, expiration=None, lifetime=0):
    out = short(primary) + short(secondary) + bytes([setting, source, 1 if incognito else 0])
    if expiration is None:
        return out + b'\x00'
    return out + b'\x01' + struct.pack('>qq', expiration, lifetime)


def settings(content_type, rules):
    return bytes([SETTINGS, content_type]) + struct.pack('>H', len(rules)) + b''.join(rules)


def request(url, site_for_cookies='', top_frame_origin='', cookie_scheme=NON_SECURE, overrides=0):
    return bytes([REQUEST]) + short(url) + short(site_for_cookies) + short(top_frame_origin) + bytes([cookie_scheme, overrides])


def domain(value, cookie_scheme=NON_SECURE):
    return bytes([DOMAIN]) + short(value) + bytes([cookie_scheme])


def record(ops):
    return bytes([1]) + b''.join(ops)
