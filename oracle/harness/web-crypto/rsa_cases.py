"""Shared RSA inputs for import/export, signatures, encryption and wrapping."""

import base64
import os
import random

PSS = 'RSA-PSS'
PKCS1 = 'RSASSA-PKCS1-v1_5'
OAEP = 'RSA-OAEP'
HASHES = ['SHA-1', 'SHA-256', 'SHA-384', 'SHA-512']


def case(name: str, hash_name: str, operation: str, message: bytes = b'', label: bytes = b'',
         salt: int = 20, flag: bool = False, bits: int = 1024, exponent: bytes = b'\x01\x00\x01') -> dict[str, object]:
    return {'name': name, 'hash': hash_name, 'operation': operation, 'input': list(message),
            'label': list(label), 'salt': salt, 'flag': flag, 'bits': bits, 'exponent': list(exponent)}


def public_components(bits: int, exponent: int) -> dict[str, object]:
    modulus = ((1 << (bits - 1)) | 1) if bits else 0

    def encode(value: int) -> str:
        encoded = value.to_bytes(max(1, (value.bit_length() + 7) // 8), 'big')
        return base64.urlsafe_b64encode(encoded).decode('ascii').rstrip('=')

    return {**case(PSS, 'SHA-256', 'public_components'),
            'components': {'n': encode(modulus), 'e': encode(exponent)}}


def cases_for(lane: str, count: int) -> list[dict[str, object]]:
    cases = []
    if lane == 'seen':
        for name in [PSS, PKCS1, OAEP]:
            for hash_name in HASHES:
                cases.extend([
                    case(name, hash_name, 'private_formats'),
                    case(name, hash_name, 'public_formats'),
                ])
                operation = 'cross_encrypt' if name == OAEP else 'cross_sign'
                cases.append(case(name, hash_name, operation, b'Web Crypto', label=b'\x00\xff\x80'))
                cases.append(case(name, hash_name, 'private_formats', flag=True))
                cases.append(case(name, hash_name, 'public_formats', flag=True))
            cases.append(case(name, 'SHA-256', 'generate', bits=512, exponent=b'\x00\x03'))
        cases.extend([
            case(PSS, 'SHA-256', 'generate', bits=513),
            case(PSS, 'SHA-256', 'generate', exponent=b'\x11'),
            case(PSS, 'SHA-256', 'sign', salt=223),
            case(PSS, 'SHA-256', 'verify', bytes(256), salt=4_294_967_295),
            case(PSS, 'SHA-256', 'cross_sign', b'saltless', salt=0),
            case(OAEP, 'SHA-256', 'cross_wrap', bytes(range(16)), label=b'\x00\xff'),
            case(OAEP, 'SHA-512', 'encrypt', bytes(127)),
            case(OAEP, 'SHA-256', 'decrypt', bytes(255)),
            case(OAEP, 'SHA-256', 'decrypt', bytes(256)),
        ])
        cases.extend(public_components(bits, 65537) for bits in [0, 511, 512, 8192, 8193, 16_384, 16_385, 32_768])
        cases.extend(public_components(1024, exponent) for exponent in [2, 17, 2**33 - 1, 2**33 + 1])
        return cases

    seed = 60442 if lane == 'holdout' else int(os.environ.get('SEED') or '7295') ^ 0x8017
    rng = random.Random(seed)
    for _ in range(count):
        name = rng.choice([PSS, PKCS1, OAEP])
        hash_name = rng.choice(HASHES)
        label = rng.randbytes(rng.randrange(17))
        salt = rng.choice([0, 1, 20, 42, 95])
        choice = rng.randrange(16)
        if choice < 5:
            cases.append(case(name, hash_name, 'public_formats', flag=bool(choice % 2)))
        elif choice < 7:
            cases.append(case(name, hash_name, 'private_formats', flag=bool(choice % 2)))
        elif choice < 9:
            operation = 'cross_encrypt' if name == OAEP else 'cross_sign'
            cases.append(case(name, hash_name, operation, rng.randbytes(rng.randrange(64)), label, salt))
        elif name == OAEP:
            cases.append(case(name, hash_name, 'decrypt', rng.randbytes(rng.randrange(253, 260)), label))
        else:
            cases.append(case(name, hash_name, 'verify', rng.randbytes(rng.randrange(253, 260)), salt=salt))
    return cases
