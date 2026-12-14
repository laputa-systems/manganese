"""Step programs for what a PKCS#8 `PrivateKeyInfo` may carry beside its private key."""

import dataclasses
from dataclasses import dataclass
import enum
import os
import random

from post_quantum_cases import OIDS, damaged, private_usages, seed_key, seed_of
from script_cases import (CURVE_OIDS, CURVES, GENERATORS, Case, apply, der, export, gcm, load, ref, rsa, rsa_anchors,
                          scalar_bytes, unwrap, values)

VERSION = bytes.fromhex('020100')
EC_PUBLIC_KEY = bytes.fromhex('06072a8648ce3d0201')
RSA_ENCRYPTION = bytes.fromhex('06092a864886f70d010101')
# A `[0] Attributes` field, a `[1] publicKey` field, and bytes that are not DER at all.
TAILS = [der(0xa0, der(0x30, bytes.fromhex('06092a864886f70d0109143100'))), der(0x81, bytes(33)), bytes.fromhex('0500'),
         bytes.fromhex('ffff'), bytes.fromhex('307f'), bytes.fromhex('3080'), b'\x00', der(4, bytes(200))]


@dataclass(frozen=True)
class Key:
    """A well-formed private key: its import parameters and the parts of its `PrivateKeyInfo`."""

    alg: object
    usages: list[str]
    identifier: bytes
    private: bytes

    def document(self, tail: bytes = b'', version: bytes = VERSION, identifier: bytes | None = None,
                 private: bytes | None = None) -> bytes:
        algorithm = der(0x30, self.identifier if identifier is None else identifier)
        return der(0x30, version + algorithm + der(4, self.private if private is None else private) + tail)


def okp_keys() -> list[Key]:
    seed = bytes(range(32))
    return [Key(name, usages, bytes.fromhex(oid), der(4, seed))
            for name, oid, usages in [('Ed25519', '06032b6570', ['sign']), ('X25519', '06032b656e', ['deriveBits'])]]


def ec_private(curve: str, parameters: str | None = None, public: bytes | None = None, extra: bytes = b'') -> bytes:
    body = bytes.fromhex('020101') + der(4, scalar_bytes(curve, 1))
    if parameters is not None:
        body += der(0xa0, CURVE_OIDS[parameters])
    if public is not None:
        body += der(0xa1, der(3, b'\x00' + public))
    return der(0x30, body + extra)


def ec_keys() -> list[Key]:
    return [Key({'name': name, 'namedCurve': curve}, usages, EC_PUBLIC_KEY + CURVE_OIDS[curve],
                ec_private(curve, public=b'\x04' + GENERATORS[curve]))
            for curve in CURVES for name, usages in [('ECDSA', ['sign']), ('ECDH', ['deriveBits'])]]


def compressed_point(curve: str) -> bytes:
    point = b'\x04' + GENERATORS[curve]
    return bytes([2 | (point[-1] & 1)]) + point[1:len(point) // 2 + 1]


def compressed_ec_keys() -> list[Key]:
    """EC keys whose public point is compressed, which the PKCS#8 export repeats."""
    return [dataclasses.replace(key, private=ec_private(key.alg['namedCurve'], public=compressed_point(key.alg['namedCurve'])))
            for key in ec_keys()]


def rsa_keys() -> list[Key]:
    pkcs8, _ = rsa_anchors()
    private = values(values(pkcs8)[0][1])[2][1]
    return [Key(rsa(name), usages, RSA_ENCRYPTION + bytes.fromhex('0500'), private)
            for name, usages in [('RSA-PSS', ['sign']), ('RSASSA-PKCS1-v1_5', ['sign']), ('RSA-OAEP', ['decrypt'])]]


def seed_only_keys() -> list[Key]:
    return [Key(name, private_usages(name), oid, seed_key(seed_of(name))) for name, oid in OIDS.items()]


def imported(key: Key, document: bytes, alg: object = None, usages: list[str] | None = None,
             extractable: bool = True) -> Case:
    return [load('pkcs8', document, key.alg if alg is None else alg, key.usages if usages is None else usages, extractable),
            export('pkcs8'), export('jwk')]


def unwrapped(key: Key, document: bytes) -> Case:
    return [load('raw', bytes(16), 'AES-GCM', ['encrypt', 'unwrapKey'], name='w'),
            apply('encrypt', gcm(), document, key='w'),
            unwrap('pkcs8', ref(1), gcm(), key.alg, key.usages),
            export('pkcs8', 'u')]


def envelope_documents(key: Key) -> list[bytes]:
    good = key.document()
    tail = TAILS[0]
    return [
        good,
        *[key.document(tail) for tail in TAILS],
        key.document(b''.join(TAILS)),
        good + b'\x00',
        good + TAILS[2],
        key.document(tail) + tail,
        *[key.document(TAILS[1], version=bytes.fromhex(version)) for version in ['020101', '020102', '02020000', '0200']],
        b'\x30\x81' + good[1:],
        b'\x30\x80' + key.document(tail)[2:] + b'\x00\x00',
        key.document(tail)[:-1],
        key.document(identifier=key.identifier + TAILS[2]),
        key.document(private=key.private + TAILS[2]),
        key.document(tail, private=key.private + TAILS[0]),
    ]


def ec_documents(key: Key, curve: str) -> list[bytes]:
    point = b'\x04' + GENERATORS[curve]
    other = 'P-384' if curve != 'P-384' else 'P-256'
    privates = [ec_private(curve), ec_private(curve, public=compressed_point(curve)), ec_private(curve, curve, point),
                ec_private(curve, other, point), ec_private(curve, public=point, extra=TAILS[2])]
    return [*[key.document(private=private) for private in privates],
            *[key.document(TAILS[0], private=private) for private in privates],
            key.document(TAILS[0], identifier=EC_PUBLIC_KEY),
            key.document(identifier=EC_PUBLIC_KEY, private=ec_private(curve, curve, point))]


def rsa_documents(key: Key) -> list[bytes]:
    components = values(key.private)[0][1]
    identifiers = [b'', bytes.fromhex('050100'), bytes.fromhex('0400'), bytes.fromhex('05000500'), bytes.fromhex('3000')]
    return [*[key.document(identifier=RSA_ENCRYPTION + parameters) for parameters in identifiers],
            *[key.document(TAILS[0], identifier=RSA_ENCRYPTION + parameters) for parameters in identifiers],
            key.document(private=der(0x30, components + bytes.fromhex('020101'))),
            key.document(TAILS[0], private=der(0x30, components + TAILS[2]))]


def seen_cases() -> list[Case]:
    cases: list[Case] = []
    for key in [*okp_keys(), *ec_keys(), *rsa_keys(), *seed_only_keys()]:
        cases.extend(imported(key, document) for document in envelope_documents(key))
        cases.extend([imported(key, key.document(TAILS[0]), usages=[]),
                      imported(key, key.document(TAILS[0]), usages=['encrypt']),
                      imported(key, key.document(TAILS[0]), extractable=False),
                      unwrapped(key, key.document(TAILS[0])),
                      unwrapped(key, key.document() + TAILS[2])])
    for key in ec_keys():
        cases.extend(imported(key, document) for document in ec_documents(key, key.alg['namedCurve']))
        other = 'P-384' if key.alg['namedCurve'] != 'P-384' else 'P-256'
        cases.append(imported(key, key.document(TAILS[0]), alg={**key.alg, 'namedCurve': other}))
    for key in rsa_keys():
        cases.extend(imported(key, document) for document in rsa_documents(key))
    ed25519, x25519 = okp_keys()
    cases.append(imported(x25519, ed25519.document(TAILS[0])))
    cases.append(imported(ed25519, x25519.document(TAILS[0]), usages=[]))
    return cases


class Damage(enum.Enum):
    """Where a random document departs from its well-formed key."""

    ATTRIBUTES = enum.auto()
    AFTER_DOCUMENT = enum.auto()
    AFTER_PRIVATE_KEY = enum.auto()
    AFTER_IDENTIFIER = enum.auto()
    HEADER = enum.auto()


def random_document(rng: random.Random, key: Key) -> bytes:
    tail = rng.choice([rng.randbytes(rng.randrange(1, 90)), rng.choice(TAILS), b''])
    # Half of the documents keep every departure inside the ignored attributes.
    damage = rng.choice(list(Damage)) if rng.randrange(2) else Damage.ATTRIBUTES
    match damage:
        case Damage.ATTRIBUTES:
            version = VERSION if rng.randrange(6) else bytes([2, 1, rng.randrange(1, 4)])
            return key.document(tail, version=version)
        case Damage.AFTER_DOCUMENT:
            return key.document(rng.choice([*TAILS, b''])) + rng.randbytes(rng.randrange(1, 8))
        case Damage.AFTER_PRIVATE_KEY:
            return key.document(tail, private=key.private + rng.randbytes(rng.randrange(1, 8)))
        case Damage.AFTER_IDENTIFIER:
            return key.document(tail, identifier=key.identifier + rng.randbytes(rng.randrange(1, 8)))
        case Damage.HEADER:
            return damaged(rng, key.document(tail))


def random_case(rng: random.Random, keys: list[Key]) -> Case:
    key = rng.choice(keys)
    document = random_document(rng, key)
    if not rng.randrange(8):
        return unwrapped(key, document)
    usages = key.usages if rng.randrange(8) else rng.choice([[], ['encrypt'], ['verify']])
    return imported(key, document, usages=usages, extractable=bool(rng.randrange(8)))


def cases_for(lane: str, count: int) -> list[Case]:
    if lane == 'seen':
        return seen_cases()
    rng = random.Random(80521 if lane == 'holdout' else int(os.environ.get('SEED') or '7295') ^ 0x1D35)
    keys = [*okp_keys(), *ec_keys(), *compressed_ec_keys(), *rsa_keys(), *seed_only_keys()]
    return [random_case(rng, keys) for _ in range(count * 4 if lane == 'holdout' else count)]
