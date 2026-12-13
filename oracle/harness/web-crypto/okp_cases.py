"""RFC 8032 and RFC 7748 fixtures and seeded OKP boundary cases."""

import os
import random

ED_PRIVATE = bytes.fromhex('9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60')
ED_PUBLIC = bytes.fromhex('d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a')
ED_SIGNATURE = bytes.fromhex(
    'e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155'
    '5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b'
)
X_PRIVATE = bytes.fromhex('77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a')
X_PUBLIC = bytes.fromhex('de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f')


def pkcs8(algorithm: str, private: bytes) -> bytes:
    oid = 0x70 if algorithm == 'Ed25519' else 0x6e
    return bytes([0x30, 46, 2, 1, 0, 0x30, 5, 6, 3, 0x2b, 0x65, oid, 4, 34, 4, 32]) + private


def case(algorithm: str, operation: str, private: bytes, public: bytes, message: bytes = b'',
         bits: int | None = None, flag: bool = False) -> dict[str, object]:
    return {'algorithm': algorithm, 'operation': operation, 'private_der': list(private),
            'public_raw': list(public), 'input': list(message), 'bits': bits, 'flag': flag}


def cases_for(lane: str, count: int) -> list[dict[str, object]]:
    ed, x = 'Ed25519', 'X25519'
    ed_der, x_der = pkcs8(ed, ED_PRIVATE), pkcs8(x, X_PRIVATE)
    if lane == 'seen':
        cases = []
        for algorithm, private, public in [(ed, ed_der, ED_PUBLIC), (x, x_der, X_PUBLIC)]:
            cases.extend([
                case(algorithm, 'generate', private, public),
                case(algorithm, 'private_formats', private, public),
                case(algorithm, 'private_formats', private, public, flag=True),
                case(algorithm, 'private_formats', private + b'\x00', public),
                case(algorithm, 'public_formats', private, public),
                case(algorithm, 'public_formats', private, public, flag=True),
                case(algorithm, 'public_formats', private, b'\xff' * 32),
                case(algorithm, 'public_formats', private, public[:-1]),
            ])
        cases.extend([
            case(ed, 'sign', ed_der, ED_PUBLIC),
            case(ed, 'verify', ED_SIGNATURE, ED_PUBLIC),
            case(ed, 'verify', ED_SIGNATURE, ED_PUBLIC, b'tampered'),
            case(ed, 'verify', ED_SIGNATURE[:-1], ED_PUBLIC),
            case(ed, 'private_formats', x_der, ED_PUBLIC),
            case(x, 'derive_bits', x_der, bytes(32), bits=0),
        ])
        cases.extend(case(x, 'derive_bits', x_der, X_PUBLIC, bits=bits) for bits in [None, 0, 1, 7, 8, 255, 256, 257])
        cases.extend(case(x, 'derive_key', x_der, X_PUBLIC, bits=bits) for bits in [64, 128, 192, 256])
        return cases

    seed = 38921 if lane == 'holdout' else int(os.environ.get('SEED') or '7295') ^ 0x25519
    rng = random.Random(seed)
    cases = []
    for _ in range(count):
        edwards = rng.randrange(2) == 0
        algorithm = ed if edwards else x
        private = pkcs8(algorithm, rng.randbytes(32))
        if rng.randrange(5) == 0:
            index = rng.randrange(16)
            private = private[:index] + bytes([private[index] ^ 0x80]) + private[index + 1:]
        public = ED_PUBLIC if edwards else X_PUBLIC
        if rng.randrange(4) == 0:
            public = rng.randbytes(rng.choice([31, 32, 33]))
        operations = ['sign', 'private_formats', 'public_formats'] if edwards else ['derive_bits', 'derive_key', 'private_formats', 'public_formats']
        operation = rng.choice(operations)
        lengths = [0, 1, 127, 128, 192, 255, 256, 257]
        bits = rng.choice(lengths if operation == 'derive_key' else [None, *lengths])
        cases.append(case(algorithm, operation, private, public, rng.randbytes(rng.randrange(65)), bits=bits,
                          flag=rng.randrange(4) == 0))
    return cases
