"""Step programs for the post-quantum algorithms, `supports()` and keys on a curve other than the requested one."""

from collections.abc import Callable
from dataclasses import dataclass
import json
import os
import random

from script_cases import (CURVE_OIDS, CURVES, FORMATS, GENERATORS, ORDERS, P224_GENERATOR, USAGES, Case, Step, apply, b64,
                          cipher, der, derive_bits, derive_key, ec, ec_spki, export, gcm, generate, hmac, hkdf, load,
                          oct_jwk, pbkdf2, public_of, ref, rsa, rsa_anchors, scalar_bytes, unwrap, verify, wrap,
                          wrapped_jwk)

KEMS = ['ML-KEM-768', 'ML-KEM-1024', 'MLKEM768-X25519']
SIGNERS = ['ML-DSA-44', 'ML-DSA-65', 'ML-DSA-87']
NAMES = [*KEMS, *SIGNERS]
SEED_LENGTHS = {'ML-KEM-768': 64, 'ML-KEM-1024': 64, 'MLKEM768-X25519': 32,
                'ML-DSA-44': 32, 'ML-DSA-65': 32, 'ML-DSA-87': 32}
PUBLIC_LENGTHS = {'ML-KEM-768': 1184, 'ML-KEM-1024': 1568, 'MLKEM768-X25519': 1216,
                  'ML-DSA-44': 1312, 'ML-DSA-65': 1952, 'ML-DSA-87': 2592}
CIPHERTEXT_LENGTHS = {'ML-KEM-768': 1088, 'ML-KEM-1024': 1568, 'MLKEM768-X25519': 1120}
SIGNATURE_LENGTHS = {'ML-DSA-44': 2420, 'ML-DSA-65': 3309, 'ML-DSA-87': 4627}
OIDS = {name: bytes.fromhex('0609608648016503040' + suffix) for name, suffix in [
    ('ML-KEM-768', '402'), ('ML-KEM-1024', '403'), ('ML-DSA-44', '311'), ('ML-DSA-65', '312'), ('ML-DSA-87', '313')]}
NEW_USAGES = ['encapsulateKey', 'encapsulateBits', 'decapsulateKey', 'decapsulateBits']
ALL_USAGES = [*USAGES, *NEW_USAGES]
X25519_BASE = bytes([9]) + bytes(31)
P224_ORDER = 0xffffffffffffffffffffffffffff16a2e0b8f03e13dd29455c5c2a3d
FOREIGN_ORDERS = {'P-224': P224_ORDER, **ORDERS}
FOREIGN_GENERATORS = {'P-224': P224_GENERATOR, **GENERATORS}


def public_usages(name: str) -> list[str]:
    return ['encapsulateKey', 'encapsulateBits'] if name in KEMS else ['verify']


def private_usages(name: str) -> list[str]:
    return ['decapsulateKey', 'decapsulateBits'] if name in KEMS else ['sign']


def seed_of(name: str) -> bytes:
    return bytes(range(SEED_LENGTHS[name]))


def secret_key(name: str, usages: list[str] | None = None, seed: bytes | None = None, extractable: bool = True,
               key: str = 'k') -> Step:
    return load('raw-seed', seed_of(name) if seed is None else seed, name,
                private_usages(name) if usages is None else usages, extractable, key)


def pair(name: str, seed: bytes | None = None) -> Case:
    return [secret_key(name, seed=seed), public_of('k', public_usages(name))]


def encapsulate_bits(name: str, key: str = 'p', opaque: bool = True) -> Step:
    return {'do': 'encapsulateBits', 'alg': name, 'key': key, 'opaque': opaque}


def encapsulate_key(name: str, shared: object, usages: list[str], extractable: bool = True, key: str = 'p') -> Step:
    return {'do': 'encapsulateKey', 'alg': name, 'key': key, 'shared': shared, 'extractable': extractable,
            'usages': usages, 'as': 's', 'opaque': True}


def decapsulate_bits(name: str, ciphertext: object, key: str = 'k', opaque: bool = False) -> Step:
    if isinstance(ciphertext, bytes):
        ciphertext = list(ciphertext)
    return {'do': 'decapsulateBits', 'alg': name, 'key': key, 'data': ciphertext, 'opaque': opaque}


def decapsulate_key(name: str, ciphertext: bytes, shared: object, usages: list[str], extractable: bool = True,
                    key: str = 'k') -> Step:
    return {'do': 'decapsulateKey', 'alg': name, 'key': key, 'data': list(ciphertext), 'shared': shared,
            'extractable': extractable, 'usages': usages, 'as': 's'}


def supports(operation: str, alg: object, extra: object = None) -> Step:
    step: Step = {'do': 'supports', 'operation': operation, 'alg': alg}
    if extra is not None:
        step['extra'] = extra
    return step


def ciphertext_of(name: str, filler: bytes) -> bytes:
    size = CIPHERTEXT_LENGTHS[name]
    content = (filler * (size // len(filler) + 1))[:size]
    return content[:-32] + X25519_BASE if name == 'MLKEM768-X25519' else content


def spki(algorithm: bytes, public: bytes, unused: int = 0) -> bytes:
    return der(0x30, der(0x30, algorithm) + der(3, bytes([unused]) + public))


def pkcs8(algorithm: bytes, private: bytes, version: bytes = b'\x02\x01\x00', tail: bytes = b'') -> bytes:
    return der(0x30, version + der(0x30, algorithm) + private + tail)


def seed_key(seed: bytes) -> bytes:
    return der(4, der(0x80, seed))


def format_cases() -> list[Case]:
    cases: list[Case] = []
    for name in NAMES:
        for format in FORMATS:
            cases.append([*pair(name), export(format)])
            cases.append([*pair(name), export(format, 'p')])
            cases.append([secret_key(name, extractable=False), export(format)])
        for format in ['raw-seed', 'pkcs8', 'jwk']:
            cases.append([secret_key(name), export(format), load(format, ref(1), name, private_usages(name), name='j'),
                          export('jwk', 'j')])
        for format in ['raw-public', 'spki', 'jwk']:
            cases.append([*pair(name), export(format, 'p'), load(format, ref(2), name, public_usages(name), name='j'),
                          export('raw-public', 'j'), export('jwk', 'j')])
        for format in FORMATS[:7]:
            for size in [SEED_LENGTHS[name], PUBLIC_LENGTHS[name]]:
                cases.append([load(format, bytes(size), name, private_usages(name))])
                cases.append([load(format, bytes(size), name, public_usages(name)), export('jwk')])
        for format in ['raw', 'raw-public', 'raw-seed', 'spki', 'pkcs8', 'zzz']:
            for requested in [[], ['sign', 'verify'], ['zzz'], ALL_USAGES, private_usages(name)[::-1] * 2,
                              public_usages(name)[::-1] * 2]:
                cases.append([load(format, bytes(SEED_LENGTHS[name]), name, requested), export('jwk')])
        for size in [0, SEED_LENGTHS[name] - 1, SEED_LENGTHS[name] + 1, 32, 64]:
            cases.append([secret_key(name, seed=bytes(size)), export('jwk')])
        length = PUBLIC_LENGTHS[name]
        contents = [bytes(length), b'\xff' * length, b'\x01\x0d' + bytes(length - 2), b'\x00\x0d' + bytes(length - 2),
                    bytes(length - 32) + b'\xff' * 32, bytes(length - 1), bytes(length + 1), b'']
        for content in contents:
            cases.append([load('raw-public', content, name, public_usages(name)), export('raw-public')])
            cases.append([load('raw-public', content, name, []), export('jwk')])
        cases.append([load('raw-public', bytes(length), name, [], False), export('raw-public')])
    return cases


def der_cases() -> list[Case]:
    cases: list[Case] = []
    rsa_pkcs8, rsa_spki = rsa_anchors()
    for name in NAMES:
        uses, private_uses = public_usages(name), private_usages(name)
        oid = OIDS.get(name, OIDS['ML-KEM-768'])
        public, seed = bytes(PUBLIC_LENGTHS[name]), seed_of(name)
        other = OIDS['ML-DSA-65' if name != 'ML-DSA-65' else 'ML-DSA-44']
        good = spki(oid, public)
        publics = [good, spki(oid + b'\x05\x00', public), good + b'\x00', spki(oid, public, 1), spki(oid, public[:-1]),
                   spki(oid, public + b'\x00'), spki(other, public), der(0x30, der(0x30, oid) + der(3, b'\x00' + public) + b'\x05\x00'),
                   der(0x30, b'\x30\x81\x0b' + oid + der(3, b'\x00' + public)), good[:-1], b'', rsa_spki,
                   ec_spki('P-256', b'\x04' + GENERATORS['P-256'])]
        for document in publics:
            cases.append([load('spki', document, name, uses), export('spki')])
        cases.append([load('spki', good, name, private_uses)])
        cases.append([load('spki', good, name, [])])
        private = seed_key(seed)
        privates = [
            pkcs8(oid, private),
            *[pkcs8(oid, private, version) for version in [b'\x02\x01\x01', b'\x02\x01\x02', b'\x02\x02\x00\x00',
                                                            b'\x02\x81\x01\x00', b'']],
            pkcs8(oid + b'\x05\x00', private),
            pkcs8(other, private),
            *[pkcs8(oid, private, tail=tail) for tail in [b'\xa0\x00', b'\x81\x01\x00', b'\x05\x00', b'\xff\xff',
                                                          b'\x30\x7f', b'\x00']],
            pkcs8(oid, private) + b'\x05\x00',
            pkcs8(oid, der(0x24, der(4, der(0x80, seed)))),
            pkcs8(oid, der(4, der(4, seed))),
            pkcs8(oid, der(4, seed)),
            pkcs8(oid, der(4, der(0x30, der(4, seed) + der(4, seed)))),
            pkcs8(oid, der(4, der(0xa0, der(4, seed)))),
            pkcs8(oid, der(4, der(0x80, seed[:-1]))),
            pkcs8(oid, der(4, der(0x80, seed + b'\x00'))),
            pkcs8(oid, der(4, der(0x80, seed) + b'\x05\x00')),
            pkcs8(oid, der(4, b'\x80\x81' + bytes([len(seed)]) + seed)),
            b'\x30\x80' + pkcs8(oid, private)[2:] + b'\x00\x00',
            b'\x30\x81' + pkcs8(oid, private)[1:],
            pkcs8(oid, private)[:-1],
            b'',
            rsa_pkcs8,
        ]
        for document in privates:
            cases.append([load('pkcs8', document, name, private_uses), export('pkcs8'), export('jwk')])
        cases.append([load('pkcs8', pkcs8(oid, private), name, [])])
        cases.append([load('pkcs8', pkcs8(oid, private), name, uses)])
        cases.append([load('pkcs8', b'', name, [])])
    return cases


def jwk_cases() -> list[Case]:
    cases: list[Case] = []
    for name in NAMES:
        private_uses, uses = private_usages(name), public_usages(name)
        natural_use, other_use = ('enc', 'sig') if name in KEMS else ('sig', 'enc')

        def private_variant(requested: list[str] | None = None, extractable: bool = True, omit: list[str] | None = None,
                            **members: object) -> Case:
            data = {'ref': 1, 'set': members, 'omit': omit or []}
            return [secret_key(name), export('jwk'),
                    load('jwk', data, name, private_uses if requested is None else requested, extractable, 'j'),
                    export('jwk', 'j')]

        def public_variant(requested: list[str] | None = None, extractable: bool = True, omit: list[str] | None = None,
                           **members: object) -> Case:
            data = {'ref': 2, 'set': members, 'omit': omit or []}
            return [*pair(name), export('jwk', 'p'),
                    load('jwk', data, name, uses if requested is None else requested, extractable, 'j'),
                    export('jwk', 'j')]

        for variant in [private_variant, public_variant]:
            cases.append(variant())
            for member in ['alg', 'ext', 'key_ops', 'kty', 'pub', 'priv']:
                cases.append(variant(omit=[member]))
            for alg in [name.lower(), 'ML-KEM-768', 'ML-DSA-44', '']:
                cases.append(variant(alg=alg))
            for use in [natural_use, other_use, 'x']:
                cases.append(variant(use=use, omit=['key_ops']))
                cases.append(variant(use=use))
            for operations in [[], ['sign'], ['verify'], ALL_USAGES, NEW_USAGES, ['encrypt', 'encrypt'], ['other']]:
                cases.append(variant(key_ops=operations))
            for kty in ['OKP', 'akp', '']:
                cases.append(variant(kty=kty))
            cases.append(variant(ext=False))
            cases.append(variant(extractable=False, ext=False))
            cases.append(variant(requested=[]))
            cases.append(variant(requested=['encrypt']))
            for pub in ['', 'A', '!', 'AA==', b64(bytes(PUBLIC_LENGTHS[name])), b64(bytes(PUBLIC_LENGTHS[name] - 1)),
                        b64(b'\xff' * PUBLIC_LENGTHS[name])]:
                cases.append(variant(pub=pub))
        for priv in ['', 'A', '!', b64(bytes(SEED_LENGTHS[name])), b64(bytes(SEED_LENGTHS[name] - 1)),
                     b64(bytes(SEED_LENGTHS[name] + 1))]:
            cases.append(private_variant(priv=priv))
        zero = {'kty': 'AKP', 'alg': name, 'pub': b64(bytes(PUBLIC_LENGTHS[name]))}
        private = {**zero, 'priv': b64(seed_of(name))}
        for document in [zero, private, {**zero, 'priv': '!'}, {**zero, 'priv': ''}, {'kty': 'AKP', 'priv': '!'},
                         {'kty': 'AKP', 'pub': '!', 'priv': '!'}, {**private, 'pub': b64(bytes(3))},
                         {'kty': 'RSA', 'alg': 'x'}, {'kty': 'AKP'}, {}]:
            for requested in [[], uses, private_uses, ['zzz']]:
                cases.append([load('jwk', document, name, requested), export('jwk')])
        for member in ['kty', 'alg', 'pub', 'priv', 'use', 'ext', 'key_ops']:
            for value in [None, 5, True, [], {}]:
                cases.append(wrapped_jwk(json.dumps({**private, member: value}), name, private_uses))
    return cases


def generation_cases() -> list[Case]:
    cases: list[Case] = []
    for name in NAMES:
        uses, private_uses = public_usages(name), private_usages(name)
        natural = [*uses, *private_uses]
        for format in FORMATS:
            cases.append([generate(name, natural[::-1]), export(format, 'k.public', opaque=True)])
            cases.append([generate({'name': name}, natural, False), export(format, 'k.private', opaque=True)])
            cases.append([generate(name, natural), export(format, 'k.private', opaque=True)])
        for requested in [uses, private_uses, [uses[0], private_uses[0]], [], ['sign'], ['verify'], ['encrypt'],
                          [*natural, 'deriveBits'], ALL_USAGES, NEW_USAGES, natural * 2, ['zzz']]:
            cases.append([generate(name, requested), export('jwk', 'k.public', opaque=True)])
        for requested in [uses, uses[::-1], [], private_uses, ['zzz']]:
            cases.append([secret_key(name), public_of('k', requested), export('jwk', 'p')])
            cases.append([secret_key(name, extractable=False), public_of('k', requested), export('raw-public', 'p')])
            cases.append([*pair(name), public_of('p', requested, name='q')])
    for usage in NEW_USAGES:
        for alg in [{'name': 'AES-GCM', 'length': 128}, hmac('SHA-256'), ec('ECDSA', 'P-256'), ec('ECDH', 'P-256'),
                    'Ed25519', 'X25519', {**rsa('RSA-OAEP'), 'modulusLength': 2048, 'publicExponent': [1, 0, 1]}]:
            cases.append([generate(alg, [usage])])
        for alg in ['AES-GCM', hmac('SHA-256'), 'HKDF', 'PBKDF2']:
            cases.append([load('raw-secret', bytes(32), alg, [usage], alg not in ['HKDF', 'PBKDF2'])])
        for members in [{'key_ops': ['encrypt', usage]}, {'use': 'enc', 'key_ops': ['encrypt', usage]},
                        {'use': 'sig', 'key_ops': ['encrypt', usage]}]:
            cases.append([load('jwk', oct_jwk(bytes(32), **members), 'AES-GCM', ['encrypt']), export('jwk')])
    return cases


def wrapping_cases() -> list[Case]:
    cases: list[Case] = []
    for name in NAMES:
        for wrapping in ['AES-GCM', 'AES-KW']:
            setup = load('raw-secret', bytes(range(32)), wrapping, ['wrapKey', 'unwrapKey'], name='w')
            for format in ['raw', 'raw-seed', 'pkcs8', 'jwk', 'raw-secret']:
                cases.append([setup, secret_key(name), wrap(format, cipher(wrapping)),
                              unwrap(format, ref(2), cipher(wrapping), name, private_usages(name)), export('jwk', 'u')])
            for format in ['raw-public', 'spki', 'jwk']:
                cases.append([setup, *pair(name), wrap(format, cipher(wrapping), 'p'),
                              unwrap(format, ref(3), cipher(wrapping), name, public_usages(name)), export('jwk', 'u')])
    return cases


SHARED_KEYS = [
    ('AES-GCM', ['encrypt', 'decrypt']), ('AES-CBC', ['encrypt']), ('AES-CTR', ['wrapKey']), ('AES-KW', ['wrapKey']),
    ({'name': 'AES-GCM', 'length': 128}, ['encrypt']), ('ChaCha20-Poly1305', ['encrypt']), ('AES-GCM', []),
    ('AES-GCM', ['sign']), ('AES-GCM', ['zzz']), (hmac('SHA-256'), ['sign', 'verify']), (hmac('SHA-1'), ['sign']),
    (hmac('SHA-512'), ['sign']), *[(hmac('SHA-256', length=length), ['sign']) for length in [0, 8, 248, 249, 256, 257]],
    ('HKDF', ['deriveBits']), ('PBKDF2', ['deriveKey']), ('HKDF', []), ('Ed25519', ['verify']),
    (ec('ECDSA', 'P-256'), ['verify']), (ec('ECDH', 'P-256'), []), (rsa('RSA-OAEP'), ['encrypt']), ('X25519', []),
    ('ML-KEM-768', ['encapsulateBits']), ('ML-DSA-44', ['verify']),
]


def encapsulation_cases() -> list[Case]:
    cases: list[Case] = []
    for name in KEMS:
        ciphertext = ciphertext_of(name, bytes(range(1, 200)))
        cases.append([*pair(name), encapsulate_bits(name)])
        for shared, usages in SHARED_KEYS:
            for extractable in [True, False]:
                cases.append([*pair(name), encapsulate_key(name, shared, usages, extractable), export('raw-secret', 's', True)])
                cases.append([*pair(name), decapsulate_key(name, ciphertext, shared, usages, extractable),
                              export('raw-secret', 's')])
        for filler in [bytes(1), b'\xff', bytes(range(256)), b'\x5a']:
            cases.append([secret_key(name), decapsulate_bits(name, ciphertext_of(name, filler))])
            cases.append([secret_key(name, extractable=False), decapsulate_bits(name, ciphertext_of(name, filler))])
        for size in [0, 1, CIPHERTEXT_LENGTHS[name] - 1, CIPHERTEXT_LENGTHS[name] + 1, *CIPHERTEXT_LENGTHS.values()]:
            cases.append([secret_key(name), decapsulate_bits(name, bytes(size), opaque=True)])
        cases.append([secret_key(name), decapsulate_bits(name, bytes(CIPHERTEXT_LENGTHS[name]), opaque=True)])
        for usage in public_usages(name):
            limited = [secret_key(name), public_of('k', [usage])]
            cases.append([*limited, encapsulate_bits(name)])
            cases.append([*limited, encapsulate_key(name, 'AES-GCM', ['encrypt'])])
            cases.append([*limited, encapsulate_key(name, 'AES-GCM', ['sign'])])
        for usage in private_usages(name):
            limited = secret_key(name, [usage])
            for size in [CIPHERTEXT_LENGTHS[name], 1]:
                cases.append([limited, decapsulate_bits(name, ciphertext[:size])])
                cases.append([limited, decapsulate_key(name, ciphertext[:size], 'AES-GCM', ['encrypt'])])
        cases.append([secret_key(name), encapsulate_bits(name, 'k')])
        cases.append([*pair(name), decapsulate_bits(name, ciphertext, 'p')])
        for other in [*[kem for kem in KEMS if kem != name]]:
            cases.append([*pair(name), encapsulate_bits(other)])
            cases.append([secret_key(name), decapsulate_bits(other, ciphertext)])
        for stranger in [secret_key('ML-DSA-44'), load('raw-secret', bytes(32), 'AES-GCM', ['encrypt'])]:
            cases.append([stranger, encapsulate_bits(name, 'k')])
            cases.append([stranger, decapsulate_key(name, ciphertext, 'AES-GCM', ['encrypt'])])
    hybrid = 'MLKEM768-X25519'
    for public in [b'\xff' * 1184 + X25519_BASE, bytes(1216), bytes(1184) + b'\x01' + bytes(31),
                   bytes(1184) + X25519_BASE, b'\x01\x0d' + bytes(1182) + X25519_BASE]:
        start = load('raw-public', public, hybrid, public_usages(hybrid))
        cases.append([start, encapsulate_bits(hybrid, 'k')])
        cases.append([start, encapsulate_key(hybrid, 'AES-GCM', ['sign'], key='k')])
    for point in [bytes(32), b'\x01' + bytes(31), X25519_BASE, b'\xff' * 32]:
        for start in [bytes(1088), b'\xff' * 1088]:
            cases.append([secret_key(hybrid), decapsulate_bits(hybrid, start + point)])
    return cases


def signature_cases() -> list[Case]:
    cases: list[Case] = []
    message = b'message'
    for name in SIGNERS:
        for text in [b'', message]:
            cases.append([*pair(name), apply('sign', name, text, opaque=True), verify(name, ref(2), text, 'p'),
                          verify(name, ref(2), text + b'!', 'p')])
        for length in [0, 1, 254, 255, 256, 1000]:
            alg = {'name': name, 'context': [3] * length}
            cases.append([*pair(name), apply('sign', alg, message, opaque=True), verify(alg, ref(2), message, 'p'),
                          verify(name, ref(2), message, 'p')])
            cases.append([*pair(name), verify(alg, bytes(SIGNATURE_LENGTHS[name]), message, 'p')])
            cases.append([*pair(name), verify(alg, b'', message, 'p')])
        size = SIGNATURE_LENGTHS[name]
        for taken, appended in [(size - 1, []), (size, [0]), (0, []), (size - 1, [255])]:
            altered = {'ref': 2, 'take': taken, 'append': appended}
            cases.append([*pair(name), apply('sign', name, message, opaque=True), verify(name, altered, message, 'p')])
        for length in [0, 1, size - 1, size, size + 1]:
            for filler in [b'\x00', b'\xff']:
                cases.append([*pair(name), verify(name, filler * length, message, 'p')])
        cases.append([*pair(name), apply('sign', name, message, key='p')])
        cases.append([*pair(name), verify(name, bytes(size), message)])
        over = {'name': name, 'context': [0] * 256}
        cases.append([*pair(name), apply('sign', over, message, key='p')])
        cases.append([*pair(name), verify(over, b'', message)])
        for other in [signer for signer in SIGNERS if signer != name]:
            cases.append([*pair(name), apply('sign', other, message)])
            cases.append([*pair(name), verify(other, b'', message, 'p')])
    for name in NAMES:
        for operation in ['encrypt', 'decrypt']:
            cases.append([secret_key(name), apply(operation, cipher('AES-GCM'), message)])
        cases.append([secret_key(name), apply('sign', hmac('SHA-256'), message)])
        cases.append([secret_key(name), apply('sign', 'Ed25519', message)])
        cases.append([secret_key(name), derive_bits(hkdf(), 128)])
        cases.append([*pair(name), derive_bits({'name': 'X25519', 'public': 'p'}, 128)])
        cases.append([secret_key(name), load('raw-secret', bytes(32), 'AES-GCM', ['encrypt'], name='s'),
                      wrap('raw', cipher('AES-GCM'), 's', 'k')])
    for stranger in [load('raw-secret', bytes(32), hmac('SHA-256'), ['sign']),
                     generate('Ed25519', ['sign', 'verify'])]:
        key = 'k' if stranger['do'] == 'import' else 'k.private'
        cases.append([stranger, apply('sign', 'ML-DSA-44', message, key=key)])
    return cases


def foreign_curve_documents(curve: str) -> tuple[list[bytes], list[bytes]]:
    size = len(FOREIGN_GENERATORS[curve]) // 2
    point = FOREIGN_GENERATORS[curve]
    x, y = point[:size], point[size:]
    uncompressed = b'\x04' + point
    off_curve = uncompressed[:-1] + bytes([uncompressed[-1] ^ 1])
    compressed = bytes([2 + (y[-1] & 1)]) + x
    points = [uncompressed, compressed, off_curve, bytes([2]) + b'\xff' * size, bytes([5]) + x,
              bytes([6 + (y[-1] & 1)]) + point, bytes([7 - (y[-1] & 1)]) + point, b'\x00', uncompressed[:-1],
              uncompressed + b'\x00', b'\x04' + b'\xff' * (2 * size), b'']
    order = FOREIGN_ORDERS[curve]
    one = scalar_bytes(curve, 1) if curve != 'P-224' else (1).to_bytes(28, 'big')

    def private(scalar: bytes, public: bytes | None = None, parameters: str | None = None) -> bytes:
        body = bytes.fromhex('020101') + der(4, scalar)
        if parameters is not None:
            body += der(0xa0, CURVE_OIDS[parameters])
        if public is not None:
            body += der(0xa1, der(3, b'\x00' + public))
        algorithm = bytes.fromhex('06072a8648ce3d0201') + CURVE_OIDS[curve]
        return pkcs8(algorithm, der(4, der(0x30, body)))

    privates = [private(one), private(one, uncompressed), private(one, compressed), private(one, b'\x05' + x), private(one, off_curve),
                private((2).to_bytes(size, 'big'), uncompressed), private(bytes(size)), private(b''), private(b'\x01'),
                private(bytes(4) + one), private(b'\x01' + one), private(order.to_bytes((order.bit_length() + 7) // 8, 'big')),
                private(b'\xff' * size), private(one, parameters=curve), private(one, parameters='P-256')]
    return [ec_spki(curve, item) for item in points], privates


def foreign_curve_cases() -> list[Case]:
    cases: list[Case] = []
    for curve in ['P-224', 'P-256', 'P-384', 'P-521']:
        publics, privates = foreign_curve_documents(curve)
        if curve in CURVES:
            compact = b'\x05' + GENERATORS[curve][:len(GENERATORS[curve]) // 2]
            for name, uses in [('ECDSA', ['verify']), ('ECDH', [])]:
                cases.append([load('raw', compact, ec(name, curve), uses), export('raw')])
                cases.extend([load('spki', document, ec(name, curve), uses), export('raw')] for document in publics)
        for requested in CURVES:
            if requested == curve:
                continue
            for name, public_uses, private_uses in [('ECDSA', ['verify'], ['sign']), ('ECDH', [], ['deriveBits'])]:
                cases.extend([load('spki', document, ec(name, requested), public_uses)] for document in publics)
                cases.extend([load('pkcs8', document, ec(name, requested), private_uses)] for document in privates)
    return cases


OPERATIONS = ['encrypt', 'decrypt', 'sign', 'verify', 'digest', 'generateKey', 'importKey', 'exportKey', 'deriveBits',
              'deriveKey', 'wrapKey', 'unwrapKey', 'getPublicKey', *NEW_USAGES]


def rsa_generation(name: str = 'RSA-PSS', bits: int = 2048, exponent: list[int] | None = None) -> dict[str, object]:
    return {**rsa(name), 'modulusLength': bits, 'publicExponent': [1, 0, 1] if exponent is None else exponent}


def supported_algorithms() -> list[object]:
    """Algorithms as a caller writes them, complete and not."""
    algorithms: list[object] = [*NAMES, 'ML-KEM-512', 'X25519MLKEM768', 'X-Wing', 'SHA-224', 'SHA-1', 'SHA-256', 'SHA-384',
                                'SHA-512', 'AES-CBC', 'AES-CTR', 'AES-GCM', 'AES-KW', 'ChaCha20-Poly1305', 'HMAC', 'HKDF',
                                'PBKDF2', 'ECDSA', 'ECDH', 'Ed25519', 'X25519', 'RSA-PSS', 'RSASSA-PKCS1-v1_5', 'RSA-OAEP']
    for name in ['AES-CBC', 'AES-CTR', 'AES-GCM', 'AES-KW']:
        algorithms += [{'name': name, 'length': length} for length in [0, 128, 192, 256, 257]]
    algorithms += [{'name': 'AES-CBC', 'iv': [1] * length} for length in [0, 15, 16, 17]]
    algorithms += [{'name': 'AES-CTR', 'counter': [1] * size, 'length': length}
                   for size, length in [(16, 0), (16, 1), (16, 128), (16, 129), (16, 256), (15, 64), (17, 64)]]
    algorithms += [gcm(), gcm(iv=[]), gcm(iv=[1]), *[gcm(tagLength=length) for length in [0, 8, 32, 96, 100, 128, 129]]]
    algorithms += [chacha_parameters(12), chacha_parameters(0), chacha_parameters(16), chacha_parameters(12, 96),
                   chacha_parameters(12, 128)]
    algorithms += [hmac(hash_name) for hash_name in ['SHA-1', 'SHA-256', 'SHA-512']]
    algorithms += [hmac('SHA-256', length=length) for length in [0, 1, 255, 100000]]
    algorithms += [hkdf(), pbkdf2(), pbkdf2(iterations=0), {'name': 'HKDF', 'hash': 'SHA-256', 'salt': []},
                   {'name': 'PBKDF2', 'hash': 'SHA-256', 'salt': []}]
    for name in ['ECDSA', 'ECDH']:
        algorithms += [ec(name, curve) for curve in [*CURVES, 'P-224', 'secp256k1']]
    algorithms += [{'name': 'ECDSA', 'hash': 'SHA-256'}, {'name': 'ECDSA', 'hash': 'SHA-224'}]
    algorithms += [{'name': 'RSA-PSS', 'saltLength': length} for length in [0, 32, 100000]]
    algorithms += [rsa(name) for name in ['RSA-PSS', 'RSASSA-PKCS1-v1_5', 'RSA-OAEP']]
    algorithms += [{'name': 'RSA-OAEP', 'label': [1, 2]}]
    algorithms += [rsa_generation(bits=bits) for bits in [0, 248, 256, 257, 512, 2047, 8192, 8200]]
    algorithms += [rsa_generation(exponent=exponent) for exponent in [[3], [0, 1, 0, 1], [0, 0, 3], [5], [], [0],
                                                                    [1, 0, 0, 0, 1]]]
    algorithms += [{'name': 'RSA-PSS', 'modulusLength': 2048, 'publicExponent': [3]}]
    algorithms += [{'name': name, 'context': [0] * length} for name in SIGNERS for length in [0, 255, 256]]
    return algorithms


def chacha_parameters(size: int, tag_length: int | None = None) -> dict[str, object]:
    parameters: dict[str, object] = {'name': 'ChaCha20-Poly1305', 'iv': [1] * size}
    if tag_length is not None:
        parameters['tagLength'] = tag_length
    return parameters


DERIVED_KEYS = [
    None, 'HKDF', 'PBKDF2', 'AES-GCM', 'ChaCha20-Poly1305', 'Ed25519', 'X25519', 'SHA-256', 'ML-KEM-768', 'ML-DSA-44',
    'HMAC', hmac('SHA-256'), hmac('SHA-384'), *[hmac('SHA-256', length=length) for length in [0, 8, 9, 256, 257, 512]],
    *[{'name': 'AES-GCM', 'length': length} for length in [100, 128, 192, 256]], {'name': 'AES-KW', 'length': 256},
    ec('ECDH', 'P-256'), rsa('RSA-OAEP'),
]
LENGTHS = [None, 0, 1, 7, 8, 128, 255, 256, 257, 264, 384, 528, 1 << 20, (1 << 20) + 1]


def supports_cases() -> list[Case]:
    cases = [[supports(operation, algorithm) for operation in OPERATIONS] for algorithm in supported_algorithms()]
    cases.append([supports(operation, 'AES-GCM') for operation in ['', 'Encrypt', 'encapsulate', 'nope']])
    cases.append([supports(operation, name, extra) for name in KEMS for operation in NEW_USAGES
                  for extra in ['nope', 'AES-GCM', 5]])
    keys = [generate('X25519', ['deriveBits'], name='x'), generate(ec('ECDH', 'P-384'), ['deriveBits'], name='e'),
            generate(ec('ECDSA', 'P-256'), ['sign'], name='d'), load('raw-secret', bytes(32), 'AES-GCM', ['encrypt'], name='a')]
    derivations = [hkdf(), pbkdf2(), *[{'name': name, 'public': public} for name in ['X25519', 'ECDH']
                                      for public in ['x.public', 'e.public', 'd.public', 'x.private', 'a']]]
    for algorithm in derivations:
        cases.append([*keys, *[supports('deriveBits', algorithm, length) for length in LENGTHS],
                      *[supports('deriveKey', algorithm, derived) for derived in DERIVED_KEYS]])
    return cases


def public_key_order_cases() -> list[Case]:
    """`getPublicKey` checks the key before it reads the requested usages."""
    stranger = load('raw-secret', bytes(32), 'AES-GCM', ['encrypt'])
    return [*[[stranger, public_of('k', requested)] for requested in [['zzz'], ['sign']]],
            *[[generate(ec('ECDSA', 'P-256'), ['sign', 'verify']), public_of(key, ['zzz'])]
              for key in ['k.public', 'k.private']]]


def seen_cases() -> list[Case]:
    return [*format_cases(), *der_cases(), *jwk_cases(), *generation_cases(), *wrapping_cases(), *encapsulation_cases(),
            *signature_cases(), *foreign_curve_cases(), *supports_cases(), *public_key_order_cases()]


def some_usages(rng: random.Random, natural: list[str]) -> list[str]:
    if rng.randrange(5):
        return rng.sample(natural, rng.randrange(1, len(natural) + 1))
    return rng.sample(ALL_USAGES, rng.randrange(len(ALL_USAGES) + 1))


def damaged(rng: random.Random, document: bytes) -> bytes:
    """Damages the header of a DER document, or its length."""
    content = bytearray(document)
    choice = rng.randrange(6)
    if choice == 0:
        content[rng.randrange(min(len(content), 32))] = rng.randrange(256)
    elif choice == 1:
        content[rng.randrange(min(len(content), 32))] ^= 1 << rng.randrange(8)
    elif choice == 2:
        del content[rng.randrange(len(content)):]
    elif choice == 3:
        content += rng.randbytes(rng.randrange(1, 8))
    elif choice == 4:
        content[rng.randrange(len(content))] ^= 1 << rng.randrange(8)
    return bytes(content)


def random_public(rng: random.Random, name: str) -> bytes:
    length = PUBLIC_LENGTHS[name]
    if name in SIGNERS:
        return rng.randbytes(length + rng.choice([0, 0, 0, -1, 1]))
    content = bytearray(length)
    for _ in range(rng.randrange(8)):
        content[rng.randrange(length)] = rng.randrange(256)
    return bytes(content[:length - (not rng.randrange(8))])


def random_import(rng: random.Random) -> Case:
    name = rng.choice(NAMES)
    format = rng.choice(['raw-seed', 'raw-public', 'spki', 'pkcs8', rng.choice(FORMATS[:7])])
    private = format in ['raw-seed', 'pkcs8', 'raw-private'] or (format not in ['raw-public', 'spki'] and rng.randrange(2))
    oid = OIDS.get(name, OIDS['ML-KEM-768'])
    if format == 'spki':
        data = damaged(rng, spki(oid, random_public(rng, name)))
    elif format == 'pkcs8':
        data = damaged(rng, pkcs8(oid, seed_key(rng.randbytes(SEED_LENGTHS[name])),
                                  tail=rng.randbytes(rng.choice([0, 0, rng.randrange(6)]))))
    elif private:
        data = rng.randbytes(SEED_LENGTHS[name] + rng.choice([0, 0, 0, 0, -1, 1]))
    else:
        data = random_public(rng, name)
    natural = private_usages(name) if private else public_usages(name)
    return [load(format, data, name, some_usages(rng, natural), bool(rng.randrange(4))),
            export(rng.choice(['jwk', 'jwk', 'spki', 'pkcs8', 'raw-public', 'raw-seed', 'raw']))]


def random_jwk(rng: random.Random) -> Case:
    name, private = rng.choice(NAMES), rng.randrange(2)
    seed = rng.randbytes(SEED_LENGTHS[name])
    natural = private_usages(name) if private else public_usages(name)
    member = rng.choice(['kty', 'alg', 'pub', 'priv', 'use', 'key_ops', 'ext'])
    value = {
        'kty': rng.choice(['AKP', 'OKP']), 'alg': rng.choice(NAMES),
        'pub': b64(rng.randbytes(PUBLIC_LENGTHS[name] - rng.randrange(2))),
        'priv': b64(rng.randbytes(SEED_LENGTHS[name] - rng.randrange(2))),
        'use': rng.choice(['sig', 'enc', 'x']), 'key_ops': rng.sample(ALL_USAGES, rng.randrange(5)),
        'ext': bool(rng.randrange(2)),
    }[member]
    changes = rng.randrange(3)
    data = {'ref': 1 if private else 2, 'set': {member: value} if changes == 1 else {},
            'omit': [member] if changes == 2 else []}
    start = [secret_key(name, seed=seed), export('jwk')] if private else [*pair(name, seed), export('jwk', 'p')]
    return [*start, load('jwk', data, name, some_usages(rng, natural), bool(rng.randrange(2)), 'j'), export('jwk', 'j')]


def random_decapsulation(rng: random.Random) -> Case:
    name = rng.choice(KEMS)
    ciphertext = rng.randbytes(CIPHERTEXT_LENGTHS[name] - (not rng.randrange(10)))
    start = secret_key(name, some_usages(rng, private_usages(name)), rng.randbytes(SEED_LENGTHS[name]))
    if rng.randrange(2):
        return [start, decapsulate_bits(rng.choice([name, name, name, rng.choice(KEMS)]), ciphertext)]
    shared, usages = rng.choice(SHARED_KEYS)
    return [start, decapsulate_key(name, ciphertext, shared, usages, bool(rng.randrange(3))), export('raw-secret', 's')]


def random_operation(rng: random.Random) -> Case:
    name = rng.choice(NAMES)
    seed = rng.randbytes(SEED_LENGTHS[name])
    start = [secret_key(name, some_usages(rng, private_usages(name)), seed),
             public_of('k', some_usages(rng, public_usages(name)))]
    key = rng.choice(['p', 'p', 'k'])
    used = rng.choice([name, name, name, rng.choice(NAMES)])
    if name in KEMS:
        kem = used if used in KEMS else name
        if rng.randrange(2):
            return [*start, encapsulate_bits(kem, key)]
        shared, usages = rng.choice(SHARED_KEYS)
        return [*start, encapsulate_key(kem, shared, usages, bool(rng.randrange(3)), key)]
    signer = used if used in SIGNERS else name
    alg: object = signer
    if rng.randrange(2):
        alg = {'name': signer, 'context': list(rng.randbytes(rng.choice([0, 1, 255, 256, rng.randrange(40)])))}
    message = rng.randbytes(rng.randrange(80))
    signing_key = rng.choice(['k', 'k', 'p'])
    return [secret_key(name, seed=seed), public_of('k', public_usages(name)), apply('sign', alg, message, signing_key, True),
            verify(alg, ref(2), message + rng.choice([b'', b'', b'?']), rng.choice(['p', 'p', 'k']))]


def random_supports(rng: random.Random) -> Case:
    algorithms = supported_algorithms()
    steps: Case = []
    for _ in range(12):
        operation = rng.choice(OPERATIONS)
        extra = None
        if operation == 'deriveBits':
            extra = rng.choice([None, rng.randrange(600), rng.randrange(100) * 8])
        elif operation == 'deriveKey':
            extra = rng.choice(DERIVED_KEYS)
        algorithm = rng.choice(algorithms)
        if operation in ['deriveBits', 'deriveKey'] and rng.randrange(2):
            algorithm = rng.choice([hkdf(), pbkdf2()])
        steps.append(supports(operation, algorithm, extra))
    return steps


def random_foreign_curve(rng: random.Random) -> Case:
    curve = rng.choice(['P-224', 'P-256', 'P-384', 'P-521'])
    requested = rng.choice([candidate for candidate in CURVES if candidate != curve])
    publics, privates = foreign_curve_documents(curve)
    if rng.randrange(2):
        return [load('spki', damaged(rng, rng.choice(publics)), ec('ECDSA', requested), ['verify'])]
    return [load('pkcs8', damaged(rng, rng.choice(privates)), ec('ECDSA', requested), ['sign'])]


FAMILIES: list[Callable[[random.Random], Case]] = [
    random_import, random_jwk, random_decapsulation, random_operation, random_supports, random_foreign_curve]


def seeded(lane: str) -> random.Random:
    return random.Random(663351 if lane == 'holdout' else int(os.environ.get('SEED') or '7295') ^ 0x9D07)


def cases_for(lane: str, count: int) -> list[Case]:
    if lane == 'seen':
        return seen_cases()
    rng = seeded(lane)
    return [rng.choice(FAMILIES)(rng) for _ in range(count * 4 if lane == 'holdout' else count)]


@dataclass
class Exchange:
    """One operation with fresh randomness, whose output the other implementation checks."""

    produce: Case
    consume: Callable[[object], tuple[Case, list[object]]]


def encapsulation_exchange(name: str, seed: bytes) -> Exchange:
    def consume(made: object) -> tuple[Case, list[object]]:
        if not isinstance(made, dict):
            raise TypeError(f'an encapsulation is an object, not {made!r}')
        return [secret_key(name, seed=seed), decapsulate_bits(name, made['ciphertext'])], [{'ok': made['sharedKey']}]

    return Exchange([*pair(name, seed), encapsulate_bits(name, opaque=False)], consume)


def signature_exchange(name: str, seed: bytes, message: bytes, context: bytes) -> Exchange:
    alg = {'name': name, 'context': list(context)}

    def consume(made: object) -> tuple[Case, list[object]]:
        steps = [*pair(name, seed), verify(alg, made, message, 'p'), verify(alg, made, message + b'!', 'p')]
        return steps, [{'ok': True}, {'ok': False}]

    return Exchange([*pair(name, seed), apply('sign', alg, message)], consume)


def exchanges(lane: str, count: int) -> list[Exchange]:
    rng = seeded(lane)
    rounds = {'seen': 2, 'holdout': 6}.get(lane, max(1, count // 100))
    made: list[Exchange] = []
    for _ in range(rounds):
        made += [encapsulation_exchange(name, rng.randbytes(SEED_LENGTHS[name])) for name in KEMS]
        made += [signature_exchange(name, rng.randbytes(SEED_LENGTHS[name]), rng.randbytes(rng.randrange(200)),
                                    rng.randbytes(rng.randrange(256))) for name in SIGNERS]
    return made
