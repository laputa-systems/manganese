"""Extra symmetric Web Crypto parameter and operation cases."""

import os
import random

HASHES = ['SHA-1', 'SHA-256', 'SHA-384', 'SHA-512']
TARGETS = ['AES-CBC', 'AES-CTR', 'AES-GCM', 'AES-KW', 'HMAC']


def case(name: str, operation: str, key: bytes = bytes(16), data: bytes = b'', iv: bytes = bytes(12),
         aad: bytes = b'', tag: int = 128, hash_name: str = 'SHA-256', bits: int | None = None,
         target: str = 'AES-CTR') -> dict[str, object]:
    return {'name': name, 'operation': operation, 'key': list(key), 'input': list(data), 'iv': list(iv),
            'aad': list(aad), 'tag': tag, 'hash': hash_name, 'bits': bits, 'target': target}


def cases_for(lane: str, count: int) -> list[dict[str, object]]:
    gcm, cbc, hkdf, pbkdf2 = 'AES-GCM', 'AES-CBC', 'HKDF', 'PBKDF2'
    if lane == 'seen':
        cases = [case(gcm, 'encrypt', data=bytes(range(33)), iv=bytes(range(size)), aad=b'header', tag=tag)
                 for size in [0, 1, 8, 12, 16, 31] for tag in [32, 64, 96, 104, 112, 120, 127, 128]]
        cases.extend(case(gcm, 'wrap', data=bytes(range(19)), iv=bytes(size), aad=b'context', tag=tag)
                     for size, tag in [(8, 32), (12, 128), (31, 112)])
        cases.append(case(cbc, 'wrap', data=bytes(range(19)), iv=bytes(16)))
        cases.extend(case(hkdf, 'derive_bits', data=b'info', aad=b'salt', hash_name=hash_name, bits=bits)
                     for hash_name in HASHES for bits in [None, 0, 7, 128, 520])
        cases.extend(case(hkdf, 'derive_key', key=b'secret', data=b'info', aad=b'salt',
                          hash_name=hash_name, bits=bits, target=target)
                     for hash_name in HASHES for target in TARGETS for bits in [None, 128, 192, 256])
        cases.extend(case(pbkdf2, 'derive_key', data=b'ignored', aad=b'salt', hash_name=hash_name, bits=bits, target=target)
                     for hash_name in HASHES for target in ['AES-CTR', 'AES-KW'] for bits in [128, 192, 256])
        cases.append(case(gcm, 'uuid'))
        return cases

    seed = 36869 if lane == 'holdout' else int(os.environ.get('SEED') or '7295') ^ 0x38D
    rng = random.Random(seed)
    cases = []
    for _ in range(count):
        name = rng.choice([gcm, gcm, cbc, hkdf, pbkdf2])
        if name in [gcm, cbc]:
            operation = rng.choice(['encrypt', 'wrap', 'decrypt']) if name == gcm else 'wrap'
            iv_size = rng.choice([0, 1, 8, 11, 12, 12, 16, 17, 33]) if name == gcm else rng.choice([15, 16, 16, 16, 17])
            key = rng.randbytes(rng.choice([16, 16, 24, 31, 32, 32]))
            data = rng.randbytes(rng.randrange(1, 101))
            cases.append(case(name, operation, key, data, rng.randbytes(iv_size), rng.randbytes(rng.randrange(25)),
                              rng.choice([32, 48, 64, 96, 104, 112, 120, 128])))
        else:
            operation = rng.choice(['derive_bits', 'derive_key']) if name == hkdf else 'derive_key'
            bits = rng.choice([None, 0, 7, 128, 192, 256, 384, 520])
            cases.append(case(name, operation, rng.randbytes(rng.randrange(60)), rng.randbytes(rng.randrange(30)),
                              aad=rng.randbytes(rng.randrange(30)), hash_name=rng.choice(HASHES),
                              bits=bits, target=rng.choice(TARGETS)))
    return cases
