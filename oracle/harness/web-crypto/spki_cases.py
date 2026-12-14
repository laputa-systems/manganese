"""Step programs for the `AlgorithmIdentifier` and envelope a `SubjectPublicKeyInfo` may carry."""

import dataclasses
from dataclasses import dataclass
import os
import random

from post_quantum_cases import OIDS, PUBLIC_LENGTHS, damaged, public_usages, spki
from script_cases import (CURVE_OIDS, CURVES, GENERATORS, HASHES, ORDERS, Case, der, export, load, rsa, rsa_anchors,
                          values)

RSA_ENCRYPTION = bytes.fromhex('06092a864886f70d010101')
RSA_PSS_OID = bytes.fromhex('06092a864886f70d01010a')
EC_PUBLIC_KEY = bytes.fromhex('06072a8648ce3d0201')
EC_DH_OID = bytes.fromhex('06052b8104010c')
ED25519 = bytes.fromhex('06032b6570')
X25519 = bytes.fromhex('06032b656e')
NULL = bytes.fromhex('0500')
# RFC 8032's first test public key.
ED25519_PUBLIC = bytes.fromhex('d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a')


def integer(value: int) -> bytes:
    return der(2, value.to_bytes(value.bit_length() // 8 + 1, 'big'))


def explicit_p256() -> bytes:
    """P-256 spelled out as `SpecifiedECDomain` rather than named by its OID."""
    prime = 2**256 - 2**224 + 2**192 + 2**96 - 1
    b = 0x5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604b
    field = der(0x30, bytes.fromhex('06072a8648ce3d0101') + integer(prime))
    curve = der(0x30, der(4, (prime - 3).to_bytes(32, 'big')) + der(4, b.to_bytes(32, 'big')))
    base = der(4, b'\x04' + GENERATORS['P-256'])
    return der(0x30, integer(1) + field + curve + base + integer(ORDERS['P-256']) + integer(1))


PARAMETERS = [
    bytes.fromhex(encoding) for encoding in
    ['', '0500', '050100', '05000500', '058100', '05', '2500', '0400', '3000', '020100', 'a000', '06052b8104000a']
] + [CURVE_OIDS['P-224'], CURVE_OIDS['P-256'], CURVE_OIDS['P-384'], CURVE_OIDS['P-521'], CURVE_OIDS['P-256'] + NULL,
     explicit_p256(), explicit_p256() + NULL]


@dataclass(frozen=True)
class PublicKey:
    """A well-formed public key: its import parameters and the parts of its `SubjectPublicKeyInfo`."""

    alg: str | dict[str, object]
    usages: list[str]
    oid: bytes
    parameters: bytes
    public: bytes

    def document(self, parameters: bytes | None = None, oid: bytes | None = None) -> bytes:
        return spki((self.oid if oid is None else oid) + (self.parameters if parameters is None else parameters),
                    self.public)


def public_keys() -> list[PublicKey]:
    _, document = rsa_anchors()
    modulus_and_exponent = values(values(document)[0][1])[1][1][1:]
    keys = [PublicKey(rsa(name), ['encrypt'] if name == 'RSA-OAEP' else ['verify'], RSA_ENCRYPTION, NULL,
                      modulus_and_exponent) for name in ['RSA-PSS', 'RSASSA-PKCS1-v1_5', 'RSA-OAEP']]
    keys += [PublicKey({'name': name, 'namedCurve': curve}, usages, EC_PUBLIC_KEY, CURVE_OIDS[curve],
                       b'\x04' + GENERATORS[curve])
             for curve in CURVES for name, usages in [('ECDSA', ['verify']), ('ECDH', [])]]
    keys += [PublicKey('Ed25519', ['verify'], ED25519, b'', ED25519_PUBLIC),
             PublicKey('X25519', [], X25519, b'', bytes([9]) + bytes(31))]
    keys += [PublicKey(name, public_usages(name), oid, b'', bytes(PUBLIC_LENGTHS[name])) for name, oid in OIDS.items()]
    return keys


def imported(key: PublicKey, document: bytes, usages: list[str] | None = None) -> Case:
    return [load('spki', document, key.alg, key.usages if usages is None else usages),
            export('spki'), export('jwk')]


def envelope_documents(key: PublicKey) -> list[bytes]:
    good = key.document()
    algorithm = der(0x30, key.oid + key.parameters)
    bits = der(3, b'\x00' + key.public)
    return [
        spki(key.oid + key.parameters, key.public[:-1] + bytes([key.public[-1] & 0xfe]), unused=1),
        der(0x30, algorithm + bits + NULL),
        der(0x30, algorithm + bits + bits),
        good + b'\x00',
        good[:-1],
        b'\x30\x80' + good[2:] + b'\x00\x00',
        der(0x30, algorithm + der(0x23, bits)),
        der(0x30, algorithm + der(4, b'\x00' + key.public)),
        key.document(oid=b''),
        *[key.document(oid=oid) for oid in [RSA_ENCRYPTION, RSA_PSS_OID, EC_PUBLIC_KEY, EC_DH_OID, ED25519, X25519,
                                            *OIDS.values()] if oid != key.oid],
    ]


def seen_cases() -> list[Case]:
    cases: list[Case] = []
    for key in public_keys():
        cases.extend(imported(key, key.document(parameters)) for parameters in PARAMETERS)
        cases.extend(imported(key, document) for document in envelope_documents(key))
        without_parameters = key.document(b'')
        cases.extend([imported(key, without_parameters, usages=['sign']),
                      imported(key, without_parameters, usages=[])])
    return cases


def random_parameters(rng: random.Random, key: PublicKey) -> bytes:
    match rng.randrange(7):
        case 0:
            return b''
        case 1:
            return key.parameters
        case 2:
            return rng.randbytes(rng.randrange(1, 12))
        case 3:
            tag = rng.choice([1, 2, 3, 4, 5, 6, 0x0c, 0x30, 0x31, 0x80, 0xa0])
            return der(tag, rng.randbytes(rng.choice([0, 0, 1, 2, 9])))
        case 4:
            return rng.choice(PARAMETERS) + rng.choice(PARAMETERS)
        case 5:
            return damaged(rng, rng.choice([encoding for encoding in PARAMETERS if len(encoding) > 1]))
        case _:
            return rng.choice(PARAMETERS)


def random_case(rng: random.Random, keys: list[PublicKey]) -> Case:
    key = rng.choice(keys)
    if isinstance(key.alg, dict) and key.oid == RSA_ENCRYPTION:
        key = dataclasses.replace(key, alg={**key.alg, 'hash': rng.choice(HASHES)})
    document = key.document(random_parameters(rng, key)) if rng.randrange(4) else damaged(rng, key.document())
    usages = key.usages if rng.randrange(8) else rng.choice([[], ['encrypt'], ['verify'], ['sign']])
    return imported(key, document, usages=usages)


def cases_for(lane: str, count: int) -> list[Case]:
    if lane == 'seen':
        return seen_cases()
    rng = random.Random(64007 if lane == 'holdout' else int(os.environ.get('SEED') or '7295') ^ 0x7A13)
    keys = public_keys()
    return [random_case(rng, keys) for _ in range(count * 4 if lane == 'holdout' else count)]
