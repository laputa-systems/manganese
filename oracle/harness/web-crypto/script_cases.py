"""Step programs for the parameters, formats, usages and rejections that `script.js` observes."""

import base64
import json
import os
from pathlib import Path
import random

ROOT = Path(__file__).resolve().parents[3]
Step = dict[str, object]
Case = list[Step]

USAGES = ['encrypt', 'decrypt', 'sign', 'verify', 'deriveKey', 'deriveBits', 'wrapKey', 'unwrapKey']
FORMATS = ['raw', 'raw-public', 'raw-private', 'raw-seed', 'raw-secret', 'pkcs8', 'spki', 'jwk']
HASHES = ['SHA-1', 'SHA-256', 'SHA-384', 'SHA-512']
AES = ['AES-CBC', 'AES-CTR', 'AES-GCM', 'AES-KW']
KDFS = ['HKDF', 'PBKDF2']
CURVES = ['P-256', 'P-384', 'P-521']
AES_USAGES = ['encrypt', 'decrypt', 'wrapKey', 'unwrapKey']
RSA_NAMES = ['RSA-PSS', 'RSASSA-PKCS1-v1_5', 'RSA-OAEP']

ORDERS = {
    'P-256': 0xffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551,
    'P-384': 0xffffffffffffffffffffffffffffffffffffffffffffffffc7634d81f4372ddf581a0db248b0a77aecec196accc52973,
    'P-521': int('01fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffa51868783bf2f966b7fcc0148f709'
                 'a5d03bb5c9b8899c47aebb6fb71e91386409', 16),
}
GENERATORS = {
    'P-256': bytes.fromhex(
        '6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296'
        '4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5'),
    'P-384': bytes.fromhex(
        'aa87ca22be8b05378eb1c71ef320ad746e1d3b628ba79b9859f741e082542a385502f25dbf55296c3a545e3872760ab7'
        '3617de4a96262c6f5d9e98bf9292dc29f8f41dbd289a147ce9da3113b5f0b8c00a60b1ce1d7e819d7a431d7c90ea0e5f'),
    'P-521': bytes.fromhex(
        '00c6858e06b70404e9cd9e3ecb662395b4429c648139053fb521f828af606b4d3dbaa14b5e77efe75928fe1dc127a2ffa8de'
        '3348b3c1856a429bf97e7e31c2e5bd66'
        '011839296a789a3bc0045c8a5fb42c7d1bd998f54449579b446817afbd17273e662c97ee72995ef42640c550b9013fad0761'
        '353c7086a272c24088be94769fd16650'),
}
P224_GENERATOR = bytes.fromhex(
    'b70e0cbd6bb4bf7f321390b94a03c1d356c21122343280d6115c1d21bd376388b5f723fb4c22dfe6cd4375a05a074764'
    '44d5819985007e34')
CURVE_OIDS = {
    'P-224': bytes.fromhex('06052b81040021'),
    'P-256': bytes.fromhex('06082a8648ce3d030107'),
    'P-384': bytes.fromhex('06052b81040022'),
    'P-521': bytes.fromhex('06052b81040023'),
}


def b64(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).decode('ascii').rstrip('=')


def number(value: int) -> str:
    return b64(value.to_bytes(max(1, (value.bit_length() + 7) // 8), 'big'))


def der(tag: int, content: bytes) -> bytes:
    size = len(content)
    if size < 128:
        return bytes([tag, size]) + content
    encoded = size.to_bytes((size.bit_length() + 7) // 8, 'big')
    return bytes([tag, 0x80 | len(encoded)]) + encoded + content


def ec_spki(curve: str, point: bytes) -> bytes:
    algorithm = der(0x30, bytes.fromhex('06072a8648ce3d0201') + CURVE_OIDS[curve])
    return der(0x30, algorithm + der(3, b'\x00' + point))


def ec_pkcs8(curve: str, scalar: bytes) -> bytes:
    algorithm = der(0x30, bytes.fromhex('06072a8648ce3d0201') + CURVE_OIDS[curve])
    private = der(0x30, bytes.fromhex('020101') + der(4, scalar))
    return der(0x30, bytes.fromhex('020100') + algorithm + der(4, private))


def rsa_anchors() -> tuple[bytes, bytes]:
    anchors = json.loads((ROOT / 'crates/web-crypto/tests/data/rsa-hydrogen.json').read_text())
    return bytes.fromhex(anchors['pkcs8']), bytes.fromhex(anchors['spki'])


def values(data: bytes) -> list[tuple[int, bytes]]:
    found = []
    while data:
        tag, size, start = data[0], data[1], 2
        if size & 0x80:
            start = 2 + (size & 0x7f)
            size = int.from_bytes(data[2:start], 'big')
        found.append((tag, data[start:start + size]))
        data = data[start + size:]
    return found


def rsa_jwk() -> dict[str, object]:
    pkcs8, _ = rsa_anchors()
    info = values(values(pkcs8)[0][1])
    integers = [int.from_bytes(content, 'big') for _, content in values(values(info[2][1])[0][1])]
    return {'kty': 'RSA', **{name: number(value) for name, value in
                             zip(['n', 'e', 'd', 'p', 'q', 'dp', 'dq', 'qi'], integers[1:], strict=True)}}


def hmac(hash_name: str, **members: object) -> dict[str, object]:
    return {'name': 'HMAC', 'hash': hash_name, **members}


def ec(name: str, curve: str) -> dict[str, object]:
    return {'name': name, 'namedCurve': curve}


def rsa(name: str, hash_name: str = 'SHA-256') -> dict[str, object]:
    return {'name': name, 'hash': hash_name}


def ref(index: int) -> dict[str, int]:
    return {'ref': index}


def load(format: str, data: object, alg: object, usages: list[str], extractable: bool = True, name: str = 'k') -> Step:
    if isinstance(data, bytes):
        data = list(data)
    return {'do': 'import', 'as': name, 'format': format, 'data': data, 'alg': alg,
            'extractable': extractable, 'usages': usages}


def generate(alg: object, usages: list[str], extractable: bool = True, name: str = 'k') -> Step:
    return {'do': 'generate', 'as': name, 'alg': alg, 'extractable': extractable, 'usages': usages}


def export(format: str, key: str = 'k', opaque: bool = False) -> Step:
    return {'do': 'export', 'format': format, 'key': key, 'opaque': opaque}


def public_of(key: str, usages: list[str], name: str = 'p') -> Step:
    return {'do': 'publicKey', 'key': key, 'usages': usages, 'as': name}


def apply(operation: str, alg: object, data: object, key: str = 'k', opaque: bool = False) -> Step:
    if isinstance(data, bytes):
        data = list(data)
    return {'do': operation, 'alg': alg, 'key': key, 'data': data, 'opaque': opaque}


def verify(alg: object, signature: object, data: bytes, key: str = 'k') -> Step:
    if isinstance(signature, bytes):
        signature = list(signature)
    return {'do': 'verify', 'alg': alg, 'key': key, 'signature': signature, 'data': list(data)}


def derive_bits(alg: object, length: int | None, key: str = 'k') -> Step:
    return {'do': 'deriveBits', 'alg': alg, 'key': key, 'length': length}


def derive_key(alg: object, derived: object, usages: list[str], extractable: bool = True, key: str = 'k') -> Step:
    return {'do': 'deriveKey', 'alg': alg, 'key': key, 'derived': derived, 'extractable': extractable,
            'usages': usages, 'as': 'd'}


def wrap(format: str, alg: object, key: str = 'k', wrapping: str = 'w') -> Step:
    return {'do': 'wrap', 'format': format, 'key': key, 'wrapping': wrapping, 'alg': alg}


def unwrap(format: str, data: object, alg: object, key_alg: object, usages: list[str], extractable: bool = True,
           unwrapping: str = 'w') -> Step:
    if isinstance(data, bytes):
        data = list(data)
    return {'do': 'unwrap', 'format': format, 'data': data, 'unwrapping': unwrapping, 'alg': alg,
            'keyAlg': key_alg, 'extractable': extractable, 'usages': usages, 'as': 'u'}


def gcm(**members: object) -> dict[str, object]:
    return {'name': 'AES-GCM', 'iv': [7] * 12, **members}


def chacha(**members: object) -> dict[str, object]:
    return {'name': 'ChaCha20-Poly1305', 'iv': [9] * 12, **members}


def hkdf(hash_name: str = 'SHA-256', salt: bytes = b'salt', info: bytes = b'info') -> dict[str, object]:
    return {'name': 'HKDF', 'hash': hash_name, 'salt': list(salt), 'info': list(info)}


def pbkdf2(hash_name: str = 'SHA-256', salt: bytes = b'salt', iterations: int = 2) -> dict[str, object]:
    return {'name': 'PBKDF2', 'hash': hash_name, 'salt': list(salt), 'iterations': iterations}


def cipher(name: str) -> dict[str, object] | str:
    parameters: dict[str, dict[str, object] | str] = {
        'AES-CBC': {'name': 'AES-CBC', 'iv': [3] * 16},
        'AES-CTR': {'name': 'AES-CTR', 'counter': [5] * 16, 'length': 64},
        'AES-GCM': gcm(),
        'AES-KW': 'AES-KW',
        'ChaCha20-Poly1305': chacha(),
    }
    return parameters[name]


def symmetric_alg(name: str) -> object:
    return hmac('SHA-256') if name == 'HMAC' else name


def usable(name: str) -> list[str]:
    if name in KDFS:
        return ['deriveKey', 'deriveBits']
    if name == 'HMAC':
        return ['sign', 'verify']
    if name == 'AES-KW':
        return ['wrapKey', 'unwrapKey']
    return AES_USAGES


def oct_jwk(data: bytes, **members: object) -> dict[str, object]:
    return {'kty': 'oct', 'k': b64(data), **members}


def aes_suffix(name: str) -> str:
    return name.removeprefix('AES-')


def symmetric_import_cases() -> list[Case]:
    cases: list[Case] = []
    names = [*AES, 'ChaCha20-Poly1305', 'HMAC', *KDFS]
    for name in names:
        alg, uses = symmetric_alg(name), usable(name)
        extractable = name not in KDFS
        for length in [0, 15, 16, 24, 31, 32, 33]:
            data = bytes(range(length))
            cases.append([load('raw', data, alg, uses, extractable), export('raw'), export('jwk')])
            cases.append([load('raw-secret', data, alg, uses, extractable), export('raw-secret')])
        for format in FORMATS[1:7]:
            cases.append([load(format, bytes(32), alg, uses, extractable)])
        for format in FORMATS:
            cases.append([load('raw-secret', bytes(32), alg, uses, extractable), export(format)])
            cases.append([load('raw-secret', bytes(32), alg, uses, False), export(format)])
        for requested in [[], ['sign'], ['deriveBits'], uses[::-1] + uses, [uses[0], 'sign', 'encrypt'], ['zzz']]:
            cases.append([load('raw-secret', bytes(32), alg, requested, extractable), export('jwk')])
        cases.append([load('raw-secret', bytes(32), alg, uses, True)])
        cases.append([load('jwk', oct_jwk(bytes(32)), alg, uses, extractable)])
    cases.append([load('zzz', bytes(16), 'AES-GCM', ['encrypt'])])
    cases.append([load('zzz', bytes(16), 'AES-GCM', ['zzz'])])
    cases.append([load('raw', bytes(16), 'AES-GCM', ['encrypt']), export('zzz')])
    cases.append([load('raw', bytes(16), 'AES-GCM', ['encrypt'], False), export('zzz')])
    return cases


def generate_cases() -> list[Case]:
    cases: list[Case] = []
    for name in AES:
        uses = usable(name)
        for length in [0, 1, 64, 127, 128, 192, 256, 257, 512]:
            cases.append([generate({'name': name, 'length': length}, uses), export('raw', opaque=True)])
        for requested, length in [([], 128), (['sign'], 128), (['sign'], 100), ([], 100), ([], 192), (['sign'], 192)]:
            cases.append([generate({'name': name, 'length': length}, requested)])
        cases.append([generate({'name': name, 'length': 256}, uses, False), export('jwk', opaque=True)])
    for requested in [usable('AES-GCM'), [], ['sign']]:
        cases.append([generate('ChaCha20-Poly1305', requested), export('raw-secret', opaque=True), export('raw')])
    for hash_name in HASHES:
        cases.append([generate(hmac(hash_name), ['sign', 'verify']), export('jwk', opaque=True)])
        for length in [0, 1, 7, 8, 9, 100, 4096]:
            cases.append([generate(hmac(hash_name, length=length), ['sign']), export('raw', opaque=True)])
    for requested, length in [([], 8), (['encrypt'], 8), (['encrypt'], 0), ([], 0)]:
        cases.append([generate(hmac('SHA-256', length=length), requested)])
    return cases


def jwk_cases() -> list[Case]:
    cases: list[Case] = []
    key = bytes(range(16))
    for name in AES:
        uses = usable(name)
        right, wrong = f'A128{aes_suffix(name)}', f'A256{aes_suffix(name)}'
        for alg in [right, wrong, f'A192{aes_suffix(name)}', 'A128ZZZ', '', 'HS256']:
            cases.append([load('jwk', oct_jwk(key, alg=alg), name, uses), export('jwk')])
        for length in [0, 17, 24, 32]:
            cases.append([load('jwk', oct_jwk(bytes(length)), name, uses)])
            cases.append([load('jwk', oct_jwk(bytes(length), alg=right), name, uses)])
    for k in [b64(key) + '==', '!!!', 'AAAAA', 'AA AA', '+/8', b64(key)[:-1]]:
        cases.append([load('jwk', {'kty': 'oct', 'k': k}, 'AES-GCM', ['encrypt'])])
    for members in [{}, {'kty': 'oct'}, {'k': b64(key)}, {'kty': 'EC', 'k': b64(key)}, {'kty': 'OCT', 'k': b64(key)}]:
        cases.append([load('jwk', members, 'AES-GCM', ['encrypt'])])
    for use in ['enc', 'sig', 'other', '']:
        for requested in [['encrypt'], ['sign'], ['wrapKey', 'unwrapKey'], []]:
            cases.append([load('jwk', oct_jwk(key, use=use), 'AES-GCM', requested)])
            cases.append([load('jwk', oct_jwk(key, use=use), hmac('SHA-256'), requested)])
    for key_ops in [[], ['encrypt'], ['decrypt'], ['encrypt', 'decrypt'], ['encrypt', 'encrypt'], ['zzz', 'zzz'],
                    ['encrypt', 'zzz'], ['sign'], ['encrypt', 'sign'], ['encrypt', 'deriveBits'],
                    ['encrypt', 'deriveKey'], ['encrypt', 'encapsulateKey'], ['encrypt', 'verify']]:
        cases.append([load('jwk', oct_jwk(key, key_ops=key_ops), 'AES-GCM', ['encrypt'])])
        cases.append([load('jwk', oct_jwk(key, key_ops=key_ops, use='enc'), 'AES-GCM', ['encrypt'])])
        cases.append([load('jwk', oct_jwk(key, key_ops=key_ops, use='sig'), 'AES-GCM', ['encrypt'])])
    for ext in [True, False]:
        for extractable in [True, False]:
            cases.append([load('jwk', oct_jwk(key, ext=ext), 'AES-GCM', ['encrypt'], extractable), export('jwk')])
    cases.append([load('jwk', oct_jwk(key, ext=False, alg='A256GCM'), 'AES-GCM', ['zzz'])])
    cases.append([load('jwk', oct_jwk(key, ext=False, alg='A256GCM', key_ops=['sign']), 'AES-GCM', ['encrypt'])])
    cases.append([load('jwk', oct_jwk(key, extra='member'), 'AES-GCM', ['encrypt']), export('jwk')])
    for hash_name, alg in zip(HASHES, ['HS1', 'HS256', 'HS384', 'HS512']):
        for offered in ['HS1', 'HS256', 'HS384', 'HS512', 'A128GCM']:
            cases.append([load('jwk', oct_jwk(key, alg=offered), hmac(hash_name), ['sign'])])
        cases.append([load('jwk', oct_jwk(key, alg=alg), hmac(hash_name), ['sign']), export('jwk')])
    for alg in ['C20P', 'A256GCM', '']:
        cases.append([load('jwk', oct_jwk(bytes(32), alg=alg), 'ChaCha20-Poly1305', ['encrypt']), export('jwk')])
    for length in [0, 16, 31, 33]:
        cases.append([load('jwk', oct_jwk(bytes(length), alg='C20P'), 'ChaCha20-Poly1305', ['encrypt'])])
    return cases


def wrapped_jwk(document: str | bytes, alg: object, usages: list[str], extractable: bool = True) -> Case:
    data = document.encode() if isinstance(document, str) else document
    return [
        load('raw', bytes(16), 'AES-GCM', ['encrypt', 'unwrapKey'], name='w'),
        apply('encrypt', gcm(), data, key='w'),
        unwrap('jwk', ref(1), gcm(), alg, usages, extractable),
        export('jwk', key='u'),
    ]


def json_type_cases() -> list[Case]:
    key = b64(bytes(16))
    documents = ['', 'null', '[]', '"oct"', '7', '{', 'not json', '{}', '{"kty":5}', '{"kty":"oct"}',
                 '{"kty":"oct","k":5}', '{"kty":"oct","k":null}', '{"kty":["oct"]}']
    for member in ['ext', 'key_ops', 'use', 'alg']:
        for value in ['null', '5', '"yes"', '[]', '{}', 'true', '[5]', '["encrypt",null]']:
            documents.append(f'{{"kty":"oct","k":"{key}","{member}":{value}}}')
    documents.append(f'{{"kty":"oct","k":"{key}","kty":"RSA"}}')
    documents.append(f'{{"kty":"oct","k":"{key}","key_ops":["encrypt"],"key_ops":["decrypt"]}}')
    documents.append(f'  {{"kty":"oct","k":"{key}","unknown":{{"nested":[1,2]}}}}\n')
    body = f'"kty":"oct","k":"{key}"'
    documents += [f'{{{body}}} // line', f'{{/* block */{body}}}', f'{{{body}}}/* unterminated', f'{{{body}}}/',
                  f'{{{body},"x":"a\nb\rc"}}', f'{{{body},"x":"a\tb"}}',
                  f'{{{body},"x":"a\x01b"}}', f'{{{body},"x":"a\x1fb"}}', f'{{\v{body}}}', f'{{\f{body}}}', f'{{"kty":"\\x6fct","k":"{key}"}}', f'{{{body},"x":"\\v"}}', f'{{{body},"x":"\\x41\\xff"}}',
                  f'{{{body},"x":"\\a"}}', f'{{{body},}}', f'{{{body},"key_ops":["encrypt",]}}', f"{{'kty':'oct','k':'{key}'}}",
                  f'\ufeff{{{body}}}', f'\ufeff\ufeff{{{body}}}', f'{{{body}}}{{}}', f'{{{body},"x":NaN}}',
                  f'{{{body},"x":01}}', f'{{{body},"x":1e999}}', f'{{{body},"x":"\\ud800"}}']
    cases = [wrapped_jwk(document, 'AES-GCM', ['encrypt']) for document in documents]
    cases.append(wrapped_jwk(b'{"kty":"oct","k":"\xff"}', 'AES-GCM', ['encrypt']))
    return cases


def cipher_cases() -> list[Case]:
    cases: list[Case] = []
    message = bytes(range(40))
    for name in [*AES[:3], 'ChaCha20-Poly1305']:
        for size in [16, 24, 32]:
            if name == 'ChaCha20-Poly1305' and size != 32:
                continue
            start = load('raw-secret', bytes(size), name, ['encrypt', 'decrypt'])
            for length in [0, 1, 15, 16, 17, 40]:
                cases.append([start, apply('encrypt', cipher(name), bytes(range(length))),
                              apply('decrypt', cipher(name), ref(1))])
            for length in [0, 15, 16, 17, 32]:
                cases.append([start, apply('decrypt', cipher(name), bytes(length))])
        for requested in [['encrypt'], ['decrypt'], ['wrapKey', 'unwrapKey']]:
            for operation in ['encrypt', 'decrypt']:
                cases.append([load('raw-secret', bytes(32), name, requested), apply(operation, cipher(name), message)])
        for other in [*AES[:3], 'ChaCha20-Poly1305']:
            cases.append([load('raw-secret', bytes(32), name, ['wrapKey']), apply('encrypt', cipher(other), message)])
    start = load('raw', bytes(16), 'AES-CBC', ['encrypt', 'decrypt'])
    for length in [0, 8, 15, 17, 32]:
        cases.append([start, apply('encrypt', {'name': 'AES-CBC', 'iv': [1] * length}, message)])
        cases.append([start, apply('decrypt', {'name': 'AES-CBC', 'iv': [1] * length}, bytes(15))])
    start = load('raw', bytes(16), 'AES-CTR', ['encrypt', 'decrypt'])
    for size in [0, 15, 16, 17]:
        for bits in [0, 1, 2, 64, 128, 129, 255]:
            alg = {'name': 'AES-CTR', 'counter': [255] * size, 'length': bits}
            cases.append([start, apply('encrypt', alg, message)])
    start = load('raw', bytes(16), 'AES-GCM', ['encrypt', 'decrypt'])
    for tag in [0, 8, 16, 32, 64, 96, 100, 104, 112, 120, 128, 129, 136]:
        cases.append([start, apply('encrypt', gcm(tagLength=tag), message), apply('decrypt', gcm(tagLength=tag), ref(1))])
    for iv in [0, 1, 12, 16, 64]:
        alg = {'name': 'AES-GCM', 'iv': [2] * iv, 'additionalData': list(b'aad')}
        cases.append([start, apply('encrypt', alg, message), apply('decrypt', alg, ref(1))])
    cases.append([start, apply('encrypt', gcm(additionalData=[1]), message),
                  apply('decrypt', gcm(additionalData=[2]), ref(1))])
    start = load('raw-secret', bytes(range(32)), 'ChaCha20-Poly1305', ['encrypt', 'decrypt'])
    for tag in [0, 32, 64, 96, 104, 120, 128, 129]:
        cases.append([start, apply('encrypt', chacha(tagLength=tag), message)])
    for iv in [0, 8, 11, 12, 13, 16]:
        cases.append([start, apply('encrypt', {'name': 'ChaCha20-Poly1305', 'iv': [4] * iv}, message)])
    for aad in [b'', b'associated data']:
        alg = chacha(additionalData=list(aad))
        cases.append([start, apply('encrypt', alg, message), apply('decrypt', alg, ref(1))])
    cases.append([start, apply('encrypt', chacha(additionalData=[1]), message),
                  apply('decrypt', chacha(additionalData=[2]), ref(1))])
    return cases


def hmac_cases() -> list[Case]:
    cases: list[Case] = []
    data = bytes([255] * 16)
    for hash_name in HASHES:
        for length in [0, 1, 112, 120, 121, 127, 128, 129, 136]:
            cases.append([load('raw', data, hmac(hash_name, length=length), ['sign', 'verify']), export('raw'),
                          apply('sign', 'HMAC', b'message'), verify('HMAC', ref(2), b'message'),
                          verify('HMAC', ref(2), b'messagf'), verify('HMAC', b'', b'message')])
    for requested in [['verify'], ['sign']]:
        for step in [apply('sign', 'HMAC', b'x'), verify('HMAC', bytes(32), b'x')]:
            cases.append([load('raw', data, hmac('SHA-256'), requested), step])
    cases.append([load('raw', data, hmac('SHA-256'), ['sign']), apply('sign', 'Ed25519', b'x')])
    cases.append([load('raw', data, 'AES-GCM', ['encrypt']), apply('sign', 'HMAC', b'x')])
    return cases


def kdf_cases() -> list[Case]:
    cases: list[Case] = []
    secret = bytes(range(22))
    for name, make in [('HKDF', hkdf), ('PBKDF2', pbkdf2)]:
        start = load('raw', secret, name, ['deriveKey', 'deriveBits'], False)
        for hash_name in HASHES:
            for length in [0, 1, 7, 8, 160, 512, 513, 1024]:
                cases.append([start, derive_bits(make(hash_name), length)])
        cases.append([start, derive_bits(make(), None)])
        cases.append([start, derive_bits(make(salt=b''), 256)])
        for requested in [['deriveBits'], ['deriveKey']]:
            only = load('raw', secret, name, requested, False)
            cases.append([only, derive_bits(make(), 128)])
            cases.append([only, derive_key(make(), {'name': 'AES-GCM', 'length': 128}, ['encrypt']), export('raw', 'd')])
        other = pbkdf2() if name == 'HKDF' else hkdf()
        cases.append([start, derive_bits(other, 128)])
        cases.append([start, derive_key(other, {'name': 'AES-GCM', 'length': 128}, ['encrypt'])])
        for derived in [*AES, 'HMAC', 'ChaCha20-Poly1305', *KDFS]:
            for members in derived_members(derived):
                uses = usable(derived)
                extractable = derived not in KDFS
                cases.append([start, derive_key(make(), members, uses, extractable), export('raw-secret', 'd')])
            members = derived_members(derived)[0]
            cases.append([start, derive_key(make(), members, [], derived not in KDFS)])
            cases.append([start, derive_key(make(), members, ['sign', 'encrypt'], derived not in KDFS)])
            cases.append([start, derive_key(make(), members, usable(derived), True), export('jwk', 'd')])
    for length in [8160, 8168]:
        cases.append([load('raw', secret, 'HKDF', ['deriveBits'], False), derive_bits(hkdf(), length)])
    for iterations in [0, 1, 1000]:
        start = load('raw', secret, 'PBKDF2', ['deriveKey', 'deriveBits'], False)
        cases.append([start, derive_bits(pbkdf2(iterations=iterations), 128)])
        cases.append([start, derive_bits(pbkdf2(iterations=iterations), 7)])
        cases.append([start, derive_bits(pbkdf2(iterations=iterations), None)])
    return cases


def derived_members(name: str) -> list[object]:
    if name in AES:
        return [{'name': name, 'length': length} for length in [128, 256, 192, 0, 100]]
    if name == 'HMAC':
        return [hmac(hash_name) for hash_name in HASHES] + [hmac('SHA-256', length=length) for length in [0, 7, 12, 256]]
    return [name]


def ec_usages(name: str) -> tuple[list[str], list[str]]:
    return (['verify'], ['sign']) if name == 'ECDSA' else ([], ['deriveKey', 'deriveBits'])


def scalar_bytes(curve: str, scalar: int) -> bytes:
    return scalar.to_bytes(len(GENERATORS[curve]) // 2, 'big')


def private_key(name: str, curve: str, scalar: int, name_as: str = 'k', extractable: bool = True) -> Step:
    return load('pkcs8', ec_pkcs8(curve, scalar_bytes(curve, scalar)), ec(name, curve), ec_usages(name)[1],
                extractable, name_as)


def generator_jwk(curve: str, **members: object) -> dict[str, object]:
    size = len(GENERATORS[curve]) // 2
    return {'kty': 'EC', 'crv': curve, 'x': b64(GENERATORS[curve][:size]), 'y': b64(GENERATORS[curve][size:]), **members}


def ec_key_cases(rng: random.Random) -> list[Case]:
    cases: list[Case] = []
    for curve in CURVES:
        size = len(GENERATORS[curve]) // 2
        order = ORDERS[curve]
        for scalar in [1, order - 1, rng.randrange(2, order - 1)]:
            for name in ['ECDSA', 'ECDH']:
                public_uses, private_uses = ec_usages(name)
                start = private_key(name, curve, scalar)
                cases.append([start, export('pkcs8'), export('jwk'), public_of('k', public_uses),
                              export('raw', 'p'), export('raw-public', 'p'), export('spki', 'p'), export('jwk', 'p')])
                cases.append([start, export('jwk'), load('jwk', ref(1), ec(name, curve), private_uses, name='j'),
                              export('pkcs8', 'j')])
                cases.append([start, public_of('k', public_uses), export('jwk', 'p'),
                              load('jwk', ref(2), ec(name, curve), public_uses, name='j'), export('raw', 'j')])
                for format in FORMATS:
                    cases.append([start, export(format)])
                    cases.append([start, public_of('k', public_uses), export(format, 'p')])
        for hash_name in HASHES:
            alg = {'name': 'ECDSA', 'hash': hash_name}
            cases.append([private_key('ECDSA', curve, rng.randrange(1, order)), public_of('k', ['verify']),
                          apply('sign', alg, b'message', opaque=True), verify(alg, ref(2), b'message', 'p'),
                          verify(alg, ref(2), b'messagf', 'p'), verify(alg, bytes(size * 2), b'message', 'p'),
                          verify(alg, bytes(size * 2 - 1), b'message', 'p')])
        for name in ['ECDSA', 'ECDH']:
            public_uses, private_uses = ec_usages(name)
            point = b'\x04' + GENERATORS[curve]
            compressed = bytes([2 | (point[-1] & 1)]) + point[1:size + 1]
            for data in [point, compressed, point[:-1], point + b'\x00', b'\x00', b'', point[:-1] + bytes([point[-1] ^ 1]),
                         bytes([6 | (point[-1] & 1)]) + point[1:]]:
                cases.append([load('raw', data, ec(name, curve), public_uses), export('raw'), export('jwk')])
            for requested in [private_uses, ['encrypt'], public_uses]:
                cases.append([load('raw', point, ec(name, curve), requested)])
                cases.append([load('spki', ec_spki(curve, point), ec(name, curve), requested)])
            for requested in [public_uses, ['encrypt'], [], private_uses]:
                cases.append([load('pkcs8', ec_pkcs8(curve, scalar_bytes(curve, 1)), ec(name, curve), requested)])
            for scalar in [0, order]:
                cases.append([load('pkcs8', ec_pkcs8(curve, scalar_bytes(curve, scalar)), ec(name, curve), private_uses)])
            for other in CURVES:
                if other != curve:
                    cases.append([load('spki', ec_spki(other, b'\x04' + GENERATORS[other]), ec(name, curve), public_uses)])
                    cases.append([load('pkcs8', ec_pkcs8(other, scalar_bytes(other, 1)), ec(name, curve), private_uses)])
                    cases.append([load('raw', b'\x04' + GENERATORS[other], ec(name, curve), public_uses)])
            cases.append([load('spki', ec_spki('P-224', b'\x04' + P224_GENERATOR), ec(name, curve), public_uses)])
            cases.append([load('spki', b'\x30\x00', ec(name, curve), public_uses)])
            cases.append([load('pkcs8', b'\x30\x00', ec(name, curve), private_uses)])
            cases += ec_jwk_cases(name, curve)
    return cases


def ec_jwk_cases(name: str, curve: str) -> list[Case]:
    public_uses, private_uses = ec_usages(name)
    size = len(GENERATORS[curve]) // 2
    one = b64(scalar_bytes(curve, 1))
    public, private = generator_jwk(curve), generator_jwk(curve, d=one)
    documents = [(public, public_uses), (private, private_uses)]
    for alg in ['ES256', 'ES384', 'ES512', 'ES521', 'ECDH-ES', '']:
        documents.append(({**public, 'alg': alg}, public_uses))
        documents.append(({**private, 'alg': alg}, private_uses))
    for crv in ['P-256', 'P-384', 'P-521', 'P-224', 'secp256k1', '']:
        documents.append(({**public, 'crv': crv}, public_uses))
    for member in ['kty', 'crv', 'x', 'y']:
        documents.append(({key: value for key, value in public.items() if key != member}, public_uses))
    x, y = GENERATORS[curve][:size], GENERATORS[curve][size:]
    for changed in [{'x': b64(x[1:])}, {'y': b64(b'\x00' + y)}, {'x': b64(y)}, {'y': b64(x)}, {'x': ''}, {'x': '!'},
                    {'kty': 'OKP'}, {'kty': 'RSA'}]:
        documents.append(({**public, **changed}, public_uses))
    for d in ['', '!', b64(bytes(size)), b64(scalar_bytes(curve, 2)), b64(scalar_bytes(curve, ORDERS[curve])),
              b64(b'\x01'), b64(b'\x00' + scalar_bytes(curve, 1))]:
        documents.append(({**public, 'd': d}, private_uses))
    for use in ['sig', 'enc', 'other']:
        documents.append(({**public, 'use': use}, public_uses))
        documents.append(({**private, 'use': use}, private_uses))
    for key_ops in [['verify'], ['sign'], ['deriveBits'], ['deriveBits', 'deriveKey'], ['sign', 'sign']]:
        documents.append(({**private, 'key_ops': key_ops}, private_uses))
    documents.append(({**public, 'ext': False}, public_uses))
    return [[load('jwk', document, ec(name, curve), requested), export('jwk')] for document, requested in documents]


def ecdh_cases(rng: random.Random) -> list[Case]:
    cases: list[Case] = []
    for curve in CURVES:
        size = len(GENERATORS[curve]) // 2
        first, second = (rng.randrange(1, ORDERS[curve]) for _ in range(2))
        setup = [private_key('ECDH', curve, first), private_key('ECDH', curve, second, 'o'), public_of('o', [])]
        alg = {'name': 'ECDH', 'public': 'p'}
        for length in [None, 0, 1, 7, 8, 12, size * 8 - 8, size * 8 - 1, size * 8, size * 8 + 1, size * 8 + 8]:
            cases.append([*setup, derive_bits(alg, length)])
        for derived in [*AES, 'HMAC', 'ChaCha20-Poly1305', *KDFS]:
            for members in derived_members(derived):
                cases.append([*setup, derive_key(alg, members, usable(derived), derived not in KDFS),
                              export('raw-secret', 'd')])
        cases.append([*setup, derive_bits({'name': 'ECDH', 'public': 'o'}, 128)])
        cases.append([*setup, derive_bits({'name': 'X25519', 'public': 'p'}, 128)])
        cases.append([*setup, derive_key({'name': 'ECDH', 'public': 'o'}, {'name': 'AES-GCM', 'length': 192}, ['encrypt'])])
        for other in CURVES:
            if other != curve:
                cases.append([private_key('ECDH', curve, first), load('raw', b'\x04' + GENERATORS[other],
                              ec('ECDH', other), [], name='p'), derive_bits(alg, 128)])
        cases.append([private_key('ECDH', curve, first), load('raw', b'\x04' + GENERATORS[curve], ec('ECDSA', curve),
                      ['verify'], name='p'), derive_bits(alg, 128)])
        for requested in [['deriveBits'], ['deriveKey']]:
            only = load('pkcs8', ec_pkcs8(curve, scalar_bytes(curve, first)), ec('ECDH', curve), requested)
            tail = [private_key('ECDH', curve, second, 'o'), public_of('o', [])]
            cases.append([only, *tail, derive_bits(alg, 128)])
            cases.append([only, *tail, derive_key(alg, {'name': 'AES-GCM', 'length': 128}, ['encrypt'])])
    return cases


def pair_cases() -> list[Case]:
    cases: list[Case] = []
    algorithms = [ec(name, curve) for name in ['ECDSA', 'ECDH'] for curve in CURVES] + ['Ed25519', 'X25519']
    for alg in algorithms:
        name = alg if isinstance(alg, str) else alg['name']
        signing = name in ['ECDSA', 'Ed25519']
        both = ['sign', 'verify'] if signing else ['deriveKey', 'deriveBits']
        for requested in [both, both[::-1], both[:1], both[1:], [], ['encrypt'], [*both, 'encrypt']]:
            cases.append([generate(alg, requested)])
        cases.append([generate(alg, both, False), export('jwk', 'k.private')])
        cases.append([generate(alg, both, False), export('spki', 'k.public', opaque=True), export('pkcs8', 'k.private')])
        cases.append([generate(alg, both), export('jwk', 'k.private', opaque=True), export('jwk', 'k.public', opaque=True),
                      export('pkcs8', 'k.private', opaque=True), export('raw', 'k.public', opaque=True)])
        public_uses = ['verify'] if signing else []
        for requested in [public_uses, ['verify'], ['sign'], ['deriveBits'], ['zzz'], []]:
            cases.append([generate(alg, both), public_of('k.private', requested)])
        cases.append([generate(alg, both), public_of('k.public', public_uses)])
        cases.append([generate(alg, both), public_of('k.public', ['encrypt'])])
    for name, uses in [('AES-GCM', ['encrypt']), ('HMAC', ['sign']), ('HKDF', ['deriveBits'])]:
        start = load('raw', bytes(16), symmetric_alg(name), uses, name not in KDFS)
        for requested in [[], ['verify']]:
            cases.append([start, public_of('k', requested)])
    return cases


def okp_edge_cases() -> list[Case]:
    cases: list[Case] = []
    private = bytes(range(32))
    for name, oid in [('Ed25519', '06032b6570'), ('X25519', '06032b656e')]:
        public_uses, private_uses = (['verify'], ['sign']) if name == 'Ed25519' else ([], ['deriveKey', 'deriveBits'])
        pkcs8 = der(0x30, bytes.fromhex('020100') + der(0x30, bytes.fromhex(oid)) + der(4, der(4, private)))
        start = load('pkcs8', pkcs8, name, private_uses)
        cases.append([start, export('pkcs8'), export('jwk'), public_of('k', public_uses), export('raw', 'p'),
                      export('spki', 'p'), export('jwk', 'p')])
        for format in FORMATS:
            cases.append([start, export(format)])
            cases.append([start, public_of('k', public_uses), export(format, 'p')])
            cases.append([load(format, {'kty': 'OKP', 'crv': name} if format == 'jwk' else bytes(32), name, public_uses)])
        for length in [0, 31, 32, 33]:
            cases.append([load('raw', bytes(length), name, public_uses), export('jwk')])
            cases.append([load('raw', bytes(length), name, ['encrypt'])])
        x = b64(bytes(32))
        for members in [{}, {'kty': 'OKP'}, {'kty': 'OKP', 'crv': name}, {'kty': 'OKP', 'x': x},
                        {'kty': 'EC', 'crv': name, 'x': x}, {'kty': 'OKP', 'crv': 'X448', 'x': x},
                        {'kty': 'OKP', 'crv': name, 'x': b64(bytes(31))},
                        {'kty': 'OKP', 'crv': name, 'x': x, 'alg': 'EdDSA'},
                        {'kty': 'OKP', 'crv': name, 'x': x, 'alg': name},
                        {'kty': 'OKP', 'crv': name, 'x': x, 'alg': 'other'},
                        {'kty': 'OKP', 'crv': name, 'x': x, 'use': 'enc'},
                        {'kty': 'OKP', 'crv': name, 'x': x, 'use': 'sig'}]:
            cases.append([load('jwk', members, name, public_uses), export('jwk')])
        for d in ['', b64(bytes(31)), b64(private)]:
            cases.append([load('jwk', {'kty': 'OKP', 'crv': name, 'x': x, 'd': d}, name, private_uses)])
    x25519 = [generate('X25519', ['deriveKey', 'deriveBits']), generate('Ed25519', ['sign', 'verify'], name='e')]
    for peer in ['k.private', 'e.public', 'e.private']:
        cases.append([*x25519, derive_bits({'name': 'X25519', 'public': peer}, 128, 'k.private')])
    for length in [0, 1, 7, 255, 256, 257, 264]:
        cases.append([*x25519, {**derive_bits({'name': 'X25519', 'public': 'k.public'}, length, 'k.private'),
                                'opaque': True}])
    cases.append([*x25519, derive_key({'name': 'X25519', 'public': 'k.public'}, hmac('SHA-256'), ['sign'],
                                      key='k.private')])
    return cases


def rsa_key_cases() -> list[Case]:
    cases: list[Case] = []
    pkcs8, spki = rsa_anchors()
    for name in RSA_NAMES:
        public_uses, private_uses = (['encrypt', 'wrapKey'], ['decrypt', 'unwrapKey']) if name == 'RSA-OAEP' else (['verify'], ['sign'])
        private = load('pkcs8', pkcs8, rsa(name), private_uses)
        public = load('spki', spki, rsa(name), public_uses, name='p')
        cases.append([private, export('jwk'), public_of('k', public_uses), export('spki', 'p'), export('jwk', 'p')])
        cases.append([private, export('jwk'), load('jwk', ref(1), rsa(name), private_uses, name='j'), export('pkcs8', 'j')])
        for format in FORMATS:
            cases.append([private, export(format)])
            cases.append([public, export(format, 'p')])
        for format in ['raw', 'raw-public', 'raw-secret', 'raw-seed']:
            cases.append([load(format, bytes(32), rsa(name), public_uses)])
        cases.append([load('pkcs8', pkcs8, rsa(name), public_uses)])
        cases.append([load('pkcs8', pkcs8, rsa(name), [])])
        cases.append([load('spki', spki, rsa(name), private_uses)])
        cases.append([private, public_of('k', private_uses)])
        for hash_name in HASHES:
            cases.append([load('spki', spki, rsa(name, hash_name), public_uses), export('jwk')])
    full = rsa_jwk()
    for member in full:
        partial = {key: value for key, value in full.items() if key != member}
        cases.append([load('jwk', partial, rsa('RSA-PSS'), ['sign'])])
        cases.append([load('jwk', {**full, member: ''}, rsa('RSA-PSS'), ['sign'])])
        cases.append([load('jwk', {**full, member: b64(b'\x00' + bytes([1]))}, rsa('RSA-PSS'), ['sign'])])
    for alg in ['PS1', 'PS256', 'RS256', 'RSA-OAEP', 'RSA-OAEP-256', '']:
        for name in RSA_NAMES:
            uses = ['decrypt'] if name == 'RSA-OAEP' else ['sign']
            cases.append([load('jwk', {**full, 'alg': alg}, rsa(name), uses)])
    cases.append([load('jwk', {**full, 'oth': []}, rsa('RSA-PSS'), ['sign'])])
    for bits in [256, 511, 512, 1024, 16384, 16392]:
        modulus = (1 << (bits - 1)) | 1
        for exponent in [1, 2, 3, 4, 65537, 65538, (1 << 32) + 1, (1 << 33) - 1, (1 << 33) + 1]:
            document = {'kty': 'RSA', 'n': number(modulus), 'e': number(exponent)}
            cases.append([load('jwk', document, rsa('RSA-PSS'), ['verify']), export('spki')])
        cases.append([load('jwk', {'kty': 'RSA', 'n': number(modulus - 1), 'e': number(3)}, rsa('RSA-PSS'), ['verify'])])
    for name in RSA_NAMES:
        uses = ['encrypt', 'decrypt'] if name == 'RSA-OAEP' else ['sign', 'verify']
        for modulus, exponent in [(0, [1, 0, 1]), (248, [1, 0, 1]), (256, [1, 0, 1]), (504, [1, 0, 1]), (512, [3]),
                                  (512, [1, 0, 1]), (513, [1, 0, 1]), (8200, [1, 0, 1]), (2048, [5]), (2048, []),
                                  (2048, [1, 0, 0, 0, 1]), (512, [0, 0, 3])]:
            alg = {**rsa(name), 'modulusLength': modulus, 'publicExponent': exponent}
            cases.append([generate(alg, uses)])
            cases.append([generate(alg, ['deriveBits'])])
            cases.append([generate(alg, uses[1:] if name != 'RSA-OAEP' else [])])
    return cases


def rsa_operation_cases() -> list[Case]:
    cases: list[Case] = []
    pkcs8, spki = rsa_anchors()
    pair = [load('pkcs8', pkcs8, rsa('RSA-PSS'), ['sign']), load('spki', spki, rsa('RSA-PSS'), ['verify'], name='p')]
    for salt in [0, 1, 32, 222, 223]:
        alg = {'name': 'RSA-PSS', 'saltLength': salt}
        cases.append([*pair, apply('sign', alg, b'message', opaque=True), verify(alg, ref(2), b'message', 'p'),
                      verify(alg, ref(2), b'messagf', 'p')])
    cases.append([*pair, apply('sign', 'RSASSA-PKCS1-v1_5', b'x')])
    cases.append([*pair, apply('sign', {'name': 'RSA-PSS', 'saltLength': 32}, b'x', key='p')])
    pair = [load('pkcs8', pkcs8, rsa('RSA-OAEP'), ['decrypt', 'unwrapKey']),
            load('spki', spki, rsa('RSA-OAEP'), ['encrypt', 'wrapKey'], name='w')]
    for length in [0, 190, 191]:
        cases.append([*pair, apply('encrypt', 'RSA-OAEP', bytes(length), key='w', opaque=True),
                      apply('decrypt', 'RSA-OAEP', ref(2))])
    cases.append([*pair, apply('encrypt', {'name': 'RSA-OAEP', 'label': [1]}, b'x', key='w', opaque=True),
                  apply('decrypt', {'name': 'RSA-OAEP', 'label': [2]}, ref(2))])
    for length in [0, 255, 256, 257]:
        cases.append([*pair, apply('decrypt', 'RSA-OAEP', bytes(length))])
    cases.append([*pair, apply('encrypt', 'RSA-OAEP', b'x', key='k')])
    for format in ['raw', 'jwk']:
        cases.append([*pair, load('raw', bytes(range(32)), 'AES-GCM', ['encrypt'], name='s'),
                      {**wrap(format, 'RSA-OAEP', 's'), 'opaque': True},
                      {**unwrap(format, ref(3), 'RSA-OAEP', 'AES-GCM', ['encrypt'], unwrapping='k')},
                      export('raw', 'u')])
    return cases


def wrap_cases() -> list[Case]:
    cases: list[Case] = []
    for wrapping in [*AES, 'ChaCha20-Poly1305']:
        setup = load('raw-secret', bytes(range(32)), wrapping, ['wrapKey', 'unwrapKey'], name='w')
        for length in [1, 8, 16, 17, 24, 40]:
            subject = load('raw', bytes(range(length)), hmac('SHA-256'), ['sign'])
            for format in ['raw', 'jwk']:
                cases.append([setup, subject, wrap(format, cipher(wrapping)),
                              unwrap(format, ref(2), cipher(wrapping), hmac('SHA-256'), ['sign']), export('raw', 'u')])
        for curve in CURVES:
            for format, usages in [('pkcs8', ['sign']), ('jwk', ['sign'])]:
                cases.append([setup, private_key('ECDSA', curve, 2), wrap(format, cipher(wrapping)),
                              unwrap(format, ref(2), cipher(wrapping), ec('ECDSA', curve), usages), export('jwk', 'u')])
        subject = load('raw', bytes(32), hmac('SHA-256'), ['sign'])
        for format in ['raw-secret', 'raw-public', 'spki', 'pkcs8']:
            cases.append([setup, subject, wrap(format, cipher(wrapping))])
        cases.append([setup, load('raw', bytes(32), hmac('SHA-256'), ['sign'], False), wrap('raw', cipher(wrapping))])
        cases.append([setup, load('raw', bytes(32), 'HKDF', ['deriveBits'], False), wrap('raw', cipher(wrapping))])
        for length in [0, 8, 15, 16, 23, 24, 32]:
            cases.append([setup, unwrap('raw', bytes(length), cipher(wrapping), hmac('SHA-256'), ['sign'])])
        for requested in [['wrapKey'], ['unwrapKey']]:
            limited = load('raw-secret', bytes(32), wrapping, requested, name='w')
            cases.append([limited, subject, wrap('raw', cipher(wrapping))])
            cases.append([limited, unwrap('raw', bytes(40), cipher(wrapping), hmac('SHA-256'), ['sign'])])
        other = 'AES-GCM' if wrapping != 'AES-GCM' else 'AES-CBC'
        cases.append([setup, subject, wrap('raw', cipher(other))])
        cases.append([setup, unwrap('raw', bytes(40), cipher(other), hmac('SHA-256'), ['sign'])])
    for length in [0, 1, 65536, 65537]:
        cases.append([{'do': 'randomValues', 'length': length}])
    for hash_name in HASHES:
        cases.append([{'do': 'digest', 'alg': hash_name, 'data': list(b'abc')}])
    return cases


def seen_cases() -> list[Case]:
    rng = random.Random(1906)
    return [*symmetric_import_cases(), *generate_cases(), *jwk_cases(), *json_type_cases(), *cipher_cases(),
            *hmac_cases(), *kdf_cases(), *ec_key_cases(rng), *ecdh_cases(rng), *pair_cases(), *okp_edge_cases(),
            *rsa_key_cases(), *rsa_operation_cases(), *wrap_cases()]


def some_usages(rng: random.Random, natural: list[str]) -> list[str]:
    if natural and rng.randrange(6):
        return rng.sample(natural, rng.randrange(1, len(natural) + 1))
    return rng.sample(USAGES, rng.randrange(len(USAGES) + 1))


def random_symmetric(rng: random.Random) -> Case:
    name = rng.choice([*AES, 'ChaCha20-Poly1305', 'HMAC', *KDFS])
    alg = symmetric_alg(name)
    if name == 'HMAC':
        alg = hmac(rng.choice(HASHES))
        if rng.randrange(2):
            alg['length'] = rng.randrange(0, 270)
    format = rng.choice(['raw', 'raw-secret', 'raw-secret', rng.choice(FORMATS[:7])])
    size = rng.choice([0, 16, 24, 32, 32, rng.randrange(65)])
    extractable = bool(rng.randrange(4)) and (name not in KDFS or not rng.randrange(8))
    return [load(format, rng.randbytes(size), alg, some_usages(rng, usable(name)), extractable),
            export(rng.choice(FORMATS))]


def random_jwk_members(rng: random.Random, name: str) -> tuple[dict[str, object], object]:
    size = rng.choice([16, 24, 32, 32, rng.randrange(40)])
    data = rng.randbytes(size)
    if name == 'HMAC':
        hash_name = rng.choice(HASHES)
        alg, expected = hmac(hash_name), 'HS' + hash_name.removeprefix('SHA-')
    else:
        alg = name
        expected = 'C20P' if name == 'ChaCha20-Poly1305' else f'A{size * 8}{aes_suffix(name)}'
    document = oct_jwk(data)
    if rng.randrange(2):
        document['alg'] = rng.choice([expected, expected, 'A128GCM', 'HS256', 'none'])
    if not rng.randrange(3):
        document['use'] = rng.choice(['enc', 'sig', 'x'])
    if rng.randrange(2):
        document['key_ops'] = [rng.choice(USAGES + ['other']) for _ in range(rng.randrange(5))]
    if not rng.randrange(3):
        document['ext'] = bool(rng.randrange(2))
    if not rng.randrange(12):
        del document[rng.choice(['kty', 'k'])]
    elif not rng.randrange(12):
        document['kty'] = rng.choice(['RSA', 'EC', ''])
    return document, alg


def random_jwk(rng: random.Random) -> Case:
    name = rng.choice([*AES, 'ChaCha20-Poly1305', 'HMAC'])
    document, alg = random_jwk_members(rng, name)
    requested, extractable = some_usages(rng, usable(name)), bool(rng.randrange(2))
    if rng.randrange(3):
        return [load('jwk', document, alg, requested, extractable), export('jwk')]
    if document and not rng.randrange(2):
        document[rng.choice(list(document))] = rng.choice([None, 5, True, 'x', [], [1], {}])
    return wrapped_jwk(json.dumps(document), alg, requested, extractable)


def random_derived(rng: random.Random) -> tuple[object, str]:
    name = rng.choice([*AES, 'HMAC', 'ChaCha20-Poly1305', *KDFS])
    if name in AES:
        return {'name': name, 'length': rng.choice([128, 256, 256, 192, rng.randrange(300)])}, name
    if name == 'HMAC':
        alg = hmac(rng.choice(HASHES))
        if rng.randrange(2):
            alg['length'] = rng.randrange(0, 1100)
        return alg, name
    return name, name


def random_kdf(rng: random.Random) -> Case:
    name = rng.choice(KDFS)
    hash_name, salt = rng.choice(HASHES), rng.randbytes(rng.randrange(40))
    alg = hkdf(hash_name, salt, rng.randbytes(rng.randrange(40))) if name == 'HKDF' else pbkdf2(hash_name, salt, rng.randrange(4))
    start = load('raw', rng.randbytes(rng.randrange(80)), name, some_usages(rng, ['deriveKey', 'deriveBits']) or ['deriveBits'], False)
    if rng.randrange(2):
        length = rng.choice([None, 0, rng.randrange(1, 100) * 8, rng.randrange(800), 255 * 8 * 64 + 8 if name == 'HKDF' else 8])
        return [start, derive_bits(alg, length)]
    members, derived = random_derived(rng)
    return [start, derive_key(alg, members, some_usages(rng, usable(derived)), derived not in KDFS),
            export('raw-secret', 'd')]


def random_cipher(rng: random.Random) -> Case:
    name = rng.choice([*AES[:3], 'ChaCha20-Poly1305'])
    iv = list(rng.randbytes(rng.choice([12, 16, 12, 16, rng.randrange(20)])))
    alg: dict[str, object] = {'name': name}
    if name == 'AES-CBC':
        alg['iv'] = iv
    elif name == 'AES-CTR':
        alg.update(counter=iv, length=rng.choice([1, 8, 64, 128, rng.randrange(140)]))
    else:
        alg.update(iv=iv, additionalData=list(rng.randbytes(rng.randrange(20))))
        if rng.randrange(2):
            alg['tagLength'] = rng.choice([32, 64, 96, 104, 112, 120, 128, rng.randrange(140)])
    size = 32 if name == 'ChaCha20-Poly1305' else rng.choice([16, 32, 32, 24])
    start = load('raw-secret', rng.randbytes(size), name, some_usages(rng, ['encrypt', 'decrypt']) or ['encrypt'])
    if rng.randrange(3):
        return [start, apply('encrypt', alg, rng.randbytes(rng.randrange(70))), apply('decrypt', alg, ref(1))]
    return [start, apply('decrypt', alg, rng.randbytes(rng.randrange(70)))]


def random_wrap(rng: random.Random) -> Case:
    wrapping = rng.choice([*AES, 'ChaCha20-Poly1305'])
    format = rng.choice(['raw', 'jwk', 'raw-secret'])
    setup = load('raw-secret', rng.randbytes(rng.choice([16, 32])), wrapping, ['wrapKey', 'unwrapKey'], name='w')
    subject = load('raw', rng.randbytes(rng.choice([8, 16, 24, 32, rng.randrange(1, 60)])), hmac(rng.choice(HASHES)), ['sign'])
    return [setup, subject, wrap(format, cipher(wrapping)),
            unwrap(format, ref(2), cipher(wrapping), hmac('SHA-256'), ['sign'], bool(rng.randrange(2))),
            export('raw', 'u')]


def random_ec(rng: random.Random) -> Case:
    curve, name = rng.choice(CURVES), rng.choice(['ECDSA', 'ECDH'])
    public_uses, private_uses = ec_usages(name)
    scalar = rng.randrange(1, ORDERS[curve])
    choice = rng.randrange(5)
    if choice == 0:
        return [private_key(name, curve, scalar, extractable=bool(rng.randrange(4))), export(rng.choice(FORMATS))]
    if choice == 1:
        return [private_key(name, curve, scalar), public_of('k', some_usages(rng, public_uses)),
                export(rng.choice(FORMATS), 'p')]
    if choice == 2:
        return [private_key('ECDH', curve, scalar), private_key('ECDH', curve, rng.randrange(1, ORDERS[curve]), 'o'),
                public_of('o', []), derive_bits({'name': 'ECDH', 'public': 'p'},
                                                rng.choice([None, rng.randrange(len(GENERATORS[curve]) * 4 + 16)]))]
    private = rng.randrange(2)
    document = generator_jwk(curve)
    if private:
        document['d'] = b64(scalar_bytes(curve, 1 if rng.randrange(3) else scalar))
    member = rng.choice(['crv', 'x', 'y', 'kty', 'alg', 'use', 'key_ops', 'ext'])
    document[member] = {
        'crv': rng.choice(CURVES), 'x': b64(rng.randbytes(len(GENERATORS[curve]) // 2)), 'y': document['y'],
        'kty': rng.choice(['EC', 'OKP']), 'alg': rng.choice(['ES256', 'ES384', 'ES512', 'ECDH-ES']),
        'use': rng.choice(['sig', 'enc']), 'key_ops': rng.sample(USAGES, rng.randrange(4)),
        'ext': bool(rng.randrange(2)),
    }[member]
    natural = private_uses if private else public_uses
    return [load('jwk', document, ec(name, curve), some_usages(rng, natural), bool(rng.randrange(2))), export('jwk')]


def random_rsa(rng: random.Random) -> Case:
    bits = rng.choice([256, 511, 512, 513, 1024, 2048])
    modulus = (1 << (bits - 1)) | rng.getrandbits(bits - 1) | rng.choice([1, 1, 1, 0])
    exponent = rng.choice([3, 65537, rng.randrange(1, 1 << 20), rng.randrange(1, 1 << 36)])
    name = rng.choice(RSA_NAMES)
    uses = ['encrypt'] if name == 'RSA-OAEP' else ['verify']
    return [load('jwk', {'kty': 'RSA', 'n': number(modulus), 'e': number(exponent)}, rsa(name, rng.choice(HASHES)), uses),
            export(rng.choice(['jwk', 'spki']))]


FAMILIES = [random_symmetric, random_jwk, random_kdf, random_cipher, random_wrap, random_ec, random_rsa]


def cases_for(lane: str, count: int) -> list[Case]:
    if lane == 'seen':
        return seen_cases()
    seed = 551903 if lane == 'holdout' else int(os.environ.get('SEED') or '7295') ^ 0x5C21
    rng = random.Random(seed)
    return [rng.choice(FAMILIES)(rng) for _ in range(count * 5 if lane == 'holdout' else count)]
