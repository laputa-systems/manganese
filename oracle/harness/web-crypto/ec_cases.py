"""Shared NIST curve inputs for live ECDSA and ECDH comparison."""

import os
import random

GENERATORS = {
    'P-256': bytes.fromhex(
        '04' '6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296'
        '4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5'
    ),
    'P-384': bytes.fromhex(
        '04' 'aa87ca22be8b05378eb1c71ef320ad746e1d3b628ba79b9859f741e082542a385502f25dbf55296c3a545e3872760ab7'
        '3617de4a96262c6f5d9e98bf9292dc29f8f41dbd289a147ce9da3113b5f0b8c00a60b1ce1d7e819d7a431d7c90ea0e5f'
    ),
    'P-521': bytes.fromhex(
        '04' '00c6858e06b70404e9cd9e3ecb662395b4429c648139053fb521f828af606b4d3dbaa14b5e77efe75928fe1dc127a2ff'
        'a8de3348b3c1856a429bf97e7e31c2e5bd66' '011839296a789a3bc0045c8a5fb42c7d1bd998f54449579b446817afbd17273e'
        '662c97ee72995ef42640c550b9013fad0761353c7086a272c24088be94769fd16650'
    ),
}
CURVE_OIDS = {
    'P-256': bytes.fromhex('06082a8648ce3d030107'),
    'P-384': bytes.fromhex('06052b81040022'),
    'P-521': bytes.fromhex('06052b81040023'),
}
HASHES = ['SHA-1', 'SHA-256', 'SHA-384', 'SHA-512']


def der(tag: int, content: bytes) -> bytes:
    length = len(content)
    encoded = bytes([length]) if length < 128 else bytes([0x81, length])
    return bytes([tag]) + encoded + content


def pkcs8(curve: str, scalar: bytes, public: bytes | None = None) -> bytes:
    ec_oid = bytes.fromhex('06072a8648ce3d0201')
    curve_oid = CURVE_OIDS[curve]
    private = bytes.fromhex('020101') + der(4, scalar)
    if public is not None:
        private += der(0xa1, der(3, b'\x00' + public))
    private = der(0x30, private)
    return der(0x30, bytes.fromhex('020100') + der(0x30, ec_oid + curve_oid) + der(4, private))


def case(curve: str, name: str, operation: str, private: bytes, public: bytes, message: bytes = b'',
         bits: int | None = None, hash_name: str = 'SHA-256', flag: bool = False) -> dict[str, object]:
    return {'curve': curve, 'name': name, 'operation': operation, 'private_der': list(private),
            'public_raw': list(public), 'input': list(message), 'bits': bits, 'hash': hash_name, 'flag': flag}


def random_scalar(rng: random.Random, curve: str, size: int) -> bytes:
    encoded = rng.randbytes(size)
    return bytes([encoded[0] & 1]) + encoded[1:] if curve == 'P-521' else encoded


def cases_for(lane: str, count: int) -> list[dict[str, object]]:
    cases = []
    if lane == 'seen':
        for curve, public in GENERATORS.items():
            size = len(public) // 2
            private = pkcs8(curve, (1).to_bytes(size, 'big'))
            compressed = bytes([2 | (public[-1] & 1)]) + public[1:size + 1]
            hybrid = bytes([6 | (public[-1] & 1)]) + public[1:]
            for algorithm in ['ECDSA', 'ECDH']:
                cases.extend([
                    case(curve, algorithm, 'generate', private, public),
                    case(curve, algorithm, 'private_formats', private, public),
                    case(curve, algorithm, 'private_formats', private, public, flag=True),
                    case(curve, algorithm, 'private_formats', private + b'\x00', public),
                    case(curve, algorithm, 'public_formats', private, public),
                    case(curve, algorithm, 'public_formats', private, compressed),
                    case(curve, algorithm, 'public_formats', private, hybrid),
                    case(curve, algorithm, 'public_formats', private, public, flag=True),
                    case(curve, algorithm, 'public_formats', private, public[:-1]),
                ])
                cases.extend(case(curve, algorithm, 'private_formats', encoded, public) for encoded in [
                    pkcs8(curve, b'\x01', compressed),
                    pkcs8(curve, b'\x00' + (1).to_bytes(size, 'big'), compressed),
                    pkcs8(curve, (2).to_bytes(size, 'big'), compressed),
                    pkcs8(curve, bytes(size)),
                ])
            cases.extend(case(curve, 'ECDSA', 'cross_sign', private, public, b'ecdsa message', hash_name=hash_name) for hash_name in HASHES)
            cases.extend(case(curve, 'ECDH', 'derive_bits', private, compressed, bits=bits)
                         for bits in [None, 0, 1, 7, 8, 127, size * 8 - 1, size * 8, size * 8 + 1])
            cases.extend(case(curve, 'ECDH', 'derive_key', private, public, bits=bits) for bits in [64, 128, 192, 256])
        return cases

    seed = 907471 if lane == 'holdout' else int(os.environ.get('SEED') or '7295') ^ 0xECDA
    rng = random.Random(seed)
    for _ in range(count):
        curve = rng.choice(tuple(GENERATORS))
        public = GENERATORS[curve]
        size = len(public) // 2
        name = rng.choice(['ECDSA', 'ECDH'])
        operations = ['private_formats', 'public_formats', 'cross_sign'] if name == 'ECDSA' else ['derive_bits', 'derive_key', 'private_formats', 'public_formats']
        operation = rng.choice(operations)
        scalar = (1).to_bytes(size, 'big') if operation == 'cross_sign' else random_scalar(rng, curve, size)
        private = pkcs8(curve, scalar)
        if operation != 'cross_sign' and rng.randrange(4) == 0:
            variant = rng.randrange(3)
            if variant == 0:
                private = private[:-1]
            elif variant == 1:
                public = rng.randbytes(len(public))
            else:
                public = bytes([2 | (public[-1] & 1)]) + public[1:size + 1]
        lengths = [0, 1, 127, 128, 192, 255, 256, 257, size * 8, size * 8 + 1]
        bits = rng.choice(lengths if operation == 'derive_key' else [None, *lengths])
        cases.append(case(curve, name, operation, private, public, rng.randbytes(rng.randrange(65)),
                          bits=bits, hash_name=rng.choice(HASHES), flag=rng.randrange(4) == 0))
    return cases
