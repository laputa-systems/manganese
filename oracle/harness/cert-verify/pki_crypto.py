import hashlib
import hmac
import secrets
from typing import NamedTuple


class Curve(NamedTuple):
    p: int
    a: int
    b: int
    gx: int
    gy: int
    n: int
    size: int


CURVES = {
    'P-224': Curve(
        p=0xffffffffffffffffffffffffffffffff000000000000000000000001,
        a=0xfffffffffffffffffffffffffffffffefffffffffffffffffffffffe,
        b=0xb4050a850c04b3abf54132565044b0b7d7bfd8ba270b39432355ffb4,
        gx=0xb70e0cbd6bb4bf7f321390b94a03c1d356c21122343280d6115c1d21,
        gy=0xbd376388b5f723fb4c22dfe6cd4375a05a07476444d5819985007e34,
        n=0xffffffffffffffffffffffffffff16a2e0b8f03e13dd29455c5c2a3d,
        size=28,
    ),
    'P-256': Curve(
        p=0xffffffff00000001000000000000000000000000ffffffffffffffffffffffff,
        a=0xffffffff00000001000000000000000000000000fffffffffffffffffffffffc,
        b=0x5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604b,
        gx=0x6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296,
        gy=0x4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5,
        n=0xffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551,
        size=32,
    ),
    'P-384': Curve(
        p=0xfffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffeffffffff0000000000000000ffffffff,
        a=0xfffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffeffffffff0000000000000000fffffffc,
        b=0xb3312fa7e23ee7e4988e056be3f82d19181d9c6efe8141120314088f5013875ac656398d8a2ed19d2a85c8edd3ec2aef,
        gx=0xaa87ca22be8b05378eb1c71ef320ad746e1d3b628ba79b9859f741e082542a385502f25dbf55296c3a545e3872760ab7,
        gy=0x3617de4a96262c6f5d9e98bf9292dc29f8f41dbd289a147ce9da3113b5f0b8c00a60b1ce1d7e819d7a431d7c90ea0e5f,
        n=0xffffffffffffffffffffffffffffffffffffffffffffffffc7634d81f4372ddf581a0db248b0a77aecec196accc52973,
        size=48,
    ),
    'P-521': Curve(
        p=0x01ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff,
        a=0x01fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffc,
        b=0x51953eb9618e1c9a1f929a21a0b68540eea2da725b99b315f3b8b489918ef109e156193951ec7e937b1652c0bd3bb1bf073573df883d2c34f1ef451fd46b503f00,
        gx=0x00c6858e06b70404e9cd9e3ecb662395b4429c648139053fb521f828af606b4d3dbaa14b5e77efe75928fe1dc127a2ffa8de3348b3c1856a429bf97e7e31c2e5bd66,
        gy=0x011839296a789a3bc0045c8a5fb42c7d1bd998f54449579b446817afbd17273e662c97ee72995ef42640c550b9013fad0761353c7086a272c24088be94769fd16650,
        n=0x01fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffa51868783bf2f966b7fcc0148f709a5d03bb5c9b8899c47aebb6fb71e91386409,
        size=66,
    ),
}

SMALL_PRIMES = (3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37, 41, 43, 47, 53, 59, 61, 67, 71, 73, 79, 83, 89, 97)


def ec_add(curve, left, right):
    if left is None:
        return right
    if right is None:
        return left
    (x1, y1), (x2, y2) = left, right
    p = curve.p
    if x1 == x2:
        if (y1 + y2) % p == 0:
            return None
        slope = (3 * x1 * x1 + curve.a) * pow(2 * y1, -1, p) % p
    else:
        slope = (y2 - y1) * pow(x2 - x1, -1, p) % p
    x3 = (slope * slope - x1 - x2) % p
    return x3, (slope * (x1 - x3) - y1) % p


def ec_multiply(curve, scalar, point=None):
    result = None
    addend = point if point is not None else (curve.gx, curve.gy)
    while scalar:
        if scalar & 1:
            result = ec_add(curve, result, addend)
        addend = ec_add(curve, addend, addend)
        scalar >>= 1
    return result


def ec_public(curve, private):
    return ec_multiply(curve, private)


def ec_generate(curve):
    return secrets.randbelow(curve.n - 1) + 1


def bits2int(data, bit_length):
    value = int.from_bytes(data, 'big')
    excess = len(data) * 8 - bit_length
    return value >> excess if excess > 0 else value


def rfc6979_nonces(curve, private, digest, hash_name):
    order = curve.n
    bit_length = order.bit_length()
    octets = (bit_length + 7) // 8
    seed = private.to_bytes(octets, 'big') + (bits2int(digest, bit_length) % order).to_bytes(octets, 'big')
    size = hashlib.new(hash_name).digest_size

    def mac(key, data):
        return hmac.new(key, data, hash_name).digest()

    v = b'\x01' * size
    k = b'\x00' * size
    k = mac(k, v + b'\x00' + seed)
    v = mac(k, v)
    k = mac(k, v + b'\x01' + seed)
    v = mac(k, v)
    while True:
        material = b''
        while len(material) * 8 < bit_length:
            v = mac(k, v)
            material += v
        candidate = bits2int(material, bit_length)
        if 1 <= candidate < order:
            yield candidate
        k = mac(k, v + b'\x00')
        v = mac(k, v)


def ecdsa_sign(curve, private, digest, hash_name):
    order = curve.n
    e = bits2int(digest, order.bit_length())
    for nonce in rfc6979_nonces(curve, private, digest, hash_name):
        point = ec_multiply(curve, nonce)
        r = point[0] % order
        if r == 0:
            continue
        s = pow(nonce, -1, order) * (e + r * private) % order
        if s:
            return r, s


def ecdsa_verify(curve, public, digest, r, s):
    order = curve.n
    if not (0 < r < order and 0 < s < order):
        return False
    e = bits2int(digest, order.bit_length())
    w = pow(s, -1, order)
    point = ec_add(curve, ec_multiply(curve, e * w % order), ec_multiply(curve, r * w % order, public))
    return point is not None and point[0] % order == r


def is_probable_prime(candidate, rounds=40):
    if candidate < 2:
        return False
    for small in SMALL_PRIMES:
        if candidate == small:
            return True
        if candidate % small == 0:
            return False
    d = candidate - 1
    shifts = 0
    while d % 2 == 0:
        d //= 2
        shifts += 1
    for _ in range(rounds):
        base = secrets.randbelow(candidate - 3) + 2
        x = pow(base, d, candidate)
        if x in (1, candidate - 1):
            continue
        for _ in range(shifts - 1):
            x = x * x % candidate
            if x == candidate - 1:
                break
        else:
            return False
    return True


def random_prime(bits, exponent):
    while True:
        candidate = secrets.randbits(bits) | (3 << (bits - 2)) | 1
        if (candidate - 1) % exponent and is_probable_prime(candidate):
            return candidate


def rsa_generate(bits, exponent):
    while True:
        p = random_prime(bits - bits // 2, exponent)
        q = random_prime(bits // 2, exponent)
        if p == q:
            continue
        if p < q:
            p, q = q, p
        n = p * q
        if n.bit_length() != bits:
            continue
        lam = (p - 1) * (q - 1) // _gcd(p - 1, q - 1)
        if _gcd(exponent, lam) != 1:
            continue
        d = pow(exponent, -1, lam)
        return n, exponent, d, p, q, d % (p - 1), d % (q - 1), pow(q, -1, p)


def _gcd(left, right):
    while right:
        left, right = right, left % right
    return left


def rsa_private(n, d, block):
    value = int.from_bytes(block, 'big')
    if value >= n:
        raise ValueError('RSA input is not smaller than the modulus')
    return pow(value, d, n).to_bytes((n.bit_length() + 7) // 8, 'big')


ED_P = 2**255 - 19
ED_Q = 2**252 + 27742317777372353535851937790883648493
ED_D = -121665 * pow(121666, -1, ED_P) % ED_P


def _recover_x(y, sign):
    x2 = (y * y - 1) * pow(ED_D * y * y + 1, -1, ED_P) % ED_P
    x = pow(x2, (ED_P + 3) // 8, ED_P)
    if (x * x - x2) % ED_P:
        x = x * pow(2, (ED_P - 1) // 4, ED_P) % ED_P
    if (x & 1) != sign:
        x = ED_P - x
    return x


_BASE_Y = 4 * pow(5, -1, ED_P) % ED_P
_BASE_X = _recover_x(_BASE_Y, 0)
ED_BASE = (_BASE_X, _BASE_Y, 1, _BASE_X * _BASE_Y % ED_P)


def _ed_add(left, right):
    a = (left[1] - left[0]) * (right[1] - right[0]) % ED_P
    b = (left[1] + left[0]) * (right[1] + right[0]) % ED_P
    c = 2 * left[3] * right[3] * ED_D % ED_P
    d = 2 * left[2] * right[2] % ED_P
    e, f, g, h = b - a, d - c, d + c, b + a
    return e * f % ED_P, g * h % ED_P, f * g % ED_P, e * h % ED_P


def _ed_multiply(scalar, point):
    result = (0, 1, 1, 0)
    while scalar:
        if scalar & 1:
            result = _ed_add(result, point)
        point = _ed_add(point, point)
        scalar >>= 1
    return result


def _ed_compress(point):
    zinv = pow(point[2], -1, ED_P)
    x, y = point[0] * zinv % ED_P, point[1] * zinv % ED_P
    return (y | ((x & 1) << 255)).to_bytes(32, 'little')


def _ed_secret(seed):
    digest = hashlib.sha512(seed).digest()
    scalar = int.from_bytes(digest[:32], 'little')
    scalar &= (1 << 254) - 8
    scalar |= 1 << 254
    return scalar, digest[32:]


def ed25519_public(seed):
    scalar, _ = _ed_secret(seed)
    return _ed_compress(_ed_multiply(scalar, ED_BASE))


def ed25519_sign(seed, message):
    scalar, prefix = _ed_secret(seed)
    public = _ed_compress(_ed_multiply(scalar, ED_BASE))
    r = int.from_bytes(hashlib.sha512(prefix + message).digest(), 'little') % ED_Q
    commitment = _ed_compress(_ed_multiply(r, ED_BASE))
    k = int.from_bytes(hashlib.sha512(commitment + public + message).digest(), 'little') % ED_Q
    return commitment + ((r + k * scalar) % ED_Q).to_bytes(32, 'little')
