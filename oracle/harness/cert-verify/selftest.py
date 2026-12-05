import hashlib
import pathlib
import sys
import tempfile
import unittest

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import pki
import pki_crypto as crypto

MESSAGE = b'pki selftest'

KNOWN_ANSWERS = {
    'rsa-sha256': ('anchor-root-a', 'rsa', {}, 'sha256', '615d01a145a5b25b652b0406df40539411e03eb3eaadd16a99cdbba27b522f44947cc25ed0aa32aa65b69cf0c77a49171a6848c612a9be8b08410a195e3872bdad338120457435cfbe80b36b8363ce371a0ae1988a52801b66fd15f0f75c17b21a43044e9150d6ded7f094b174081906e2000a0ece7daaa1415ae3ae9809517bbfd5a083f83a4dc225df16f0f63690699fe850996b25b54f25a5a00353278c9230737745243d27185942b9ecda3526e21486bdf6423ad5c6e2c101a017cb19b6bcfcf60fbac26d83b8fed12253b4c2cb8c9204f99350df1037f8eab1fba50edee3989e7f2a04fdd705e6bfeca512c32b688cc3964027796fe3d8931fd1ad937e'),
    'rsa-sha1': ('anchor-root-a', 'rsa', {}, 'sha1', '6894790f314e2441e27edf3bc28bca5cad3b363a00e8711fb511810d5bdffe1a8cd324ce99c3d25fbae79cd5bc367ed84beeb3759e78d0bce20b1af925ae2ff9f9cf80fc275f59eac9a65ae0b83f34229ed94c58c84f7961f5dd4c6a262c04108f80e2a48221cf05d78f1e6738deec046f4830c8d31b4cf264bf0d8841b5fa333f9059209193dfda2c16a4246fb12dba17517f3ab7f992d1dc3eb21b1b7366867dbf76e646f60334dc0e1e7d1ed8597140bc9f689ba569d4cf1c6cb6e6878bc2dad139a511bfd56679cb3bb1481da24e185430ee8b5ae2b582335a1dae482ddab6f4b99eeae366c4a0784960a302cea7f8a06e9edf062e8ccefca9067c041e69'),
    'p384-sha384': ('anchor-root-b', 'ec', {'curve': 'P-384'}, 'sha384', '3066023100bb7dda3c6971f3fe981d4a3a0ba2461f982a43d639a833da76093b1009de1f497a94d7422681491f318e0c8f234c3daf0231009d2afa8aa7ac54ed7d88ef8bf6ac5c3cbb64230dfbfae01d5e41d7e84a0510ff958e54b9a63ed086bdb92d8a81e69b26'),
    'p521-sha512': ('ecleaf', 'ec', {'curve': 'P-521'}, 'sha512', '308188024200ba55fbf6136ca2837cf38a556a033b480aa09c6abc382708fbd8ba94912fc7d6eb7bbfd03e651bef5740c6b3fcc3eb59f8ba35fd66afff0d2c8397ed4e26f1355d024201c80ad71a4e29182e255f2d12a22e7351e8d9a15556adfa3501b8d1e3f908ae1f36a196a97c6f4c8c437bfb9dfdfa7c1a8784d91e9ec76eed3fb3eb6fd86cde997d'),
    'p224-sha256': ('ecleaf', 'ec', {'curve': 'P-224'}, 'sha256', '303e021d00a2b1d94736da8621b55891df644952c8a0009a8050b262a664ec33ad021d009dbc5e86de7a1a671ecf36b1b20e743e1df297f210d5083f23adc581'),
    'p256-sha1': ('anchor-leaf', 'ec', {}, 'sha1', '3045022100ec4dfda90009d8a7deec01d4da181de91909d2f6824b95368c2ba2cbbcec1eaa02204b3af03d04efc8c017ae025dc86afd4bc55138b08e988570b12e6ea42a50fbd8'),
}
ED25519_KNOWN = ('edleaf', '4d23134dcd25fe44c5630423ef1118e6acb3b77c71311626439e420448cb64f4e8724537834a48915fdde7928a776415c2f46296158d5db2847e421d95e5200a',
                 '302a300506032b6570032100a229a22f7487d072679253833e2b240390364835acb6aaa2f44c93c88e38c049')


def rsa_verify(key, digest_name, message, signature):
    size = key.modulus_size()
    digest = pki.DIGEST_INFO[digest_name] + pki.HASHES[digest_name](message).digest()
    expected = b'\x00\x01' + b'\xff' * (size - len(digest) - 3) + b'\x00' + digest
    return pow(int.from_bytes(signature, 'big'), key.exponent, key.modulus).to_bytes(size, 'big') == expected


def ecdsa_parts(signature):
    _, body, end = pki.parse_tlv(signature)
    assert end == len(signature)
    return [int.from_bytes(content, 'big') for _, content in pki.parse_children(body)]


class KnownAnswers(unittest.TestCase):
    def test_signatures_match_pinned_reference_outputs(self):
        for name, (label, kind, options, digest, expected) in KNOWN_ANSWERS.items():
            key = pki.Key(kind, label, **options)
            signature = key.sign_pkcs1(digest, MESSAGE) if kind == 'rsa' else key.sign_ecdsa(digest, MESSAGE)
            self.assertEqual(signature.hex(), expected, name)

    def test_ed25519_matches_pinned_reference_output(self):
        label, signature, public = ED25519_KNOWN
        key = pki.Key('ed25519', label)
        self.assertEqual(key.sign_ed25519(MESSAGE).hex(), signature)
        self.assertEqual(key.public.hex(), public)

    def test_rfc_8032_vector_1(self):
        seed = bytes.fromhex('9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60')
        self.assertEqual(crypto.ed25519_public(seed).hex(), 'd75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a')
        self.assertEqual(crypto.ed25519_sign(seed, b'').hex(), 'e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b')

    def test_rfc_6979_p256_sha256_sample(self):
        curve = crypto.CURVES['P-256']
        private = int('C9AFA9D845BA75166B5C215767B1D6934E50C3DB36E89B127B8A622B120F6721', 16)
        r, s = crypto.ecdsa_sign(curve, private, hashlib.sha256(b'sample').digest(), 'sha256')
        self.assertEqual(r, int('EFD48B2AACB6A8FD1140DD9CD45E81D69D2C877B56AAF991C34D0EA84EAF3716', 16))
        self.assertEqual(s, int('F7CB1C942D657C41D436C7A1B6E29F65F3E900DBB9AFF4064DC4AB2F843ACDA8', 16))


class CommittedKeys(unittest.TestCase):
    def test_every_committed_key_is_self_consistent(self):
        paths = sorted(pki.KEY_DIR.glob('*.pem'))
        self.assertGreater(len(paths), 100)
        for path in paths:
            children = pki.parse_children(pki.parse_tlv(pki.pem_decode(path.read_text()))[1])
            algorithm = pki.parse_children(children[1][1])[0][1]
            inner = pki.parse_tlv(children[2][1])[1]
            if algorithm == pki.oid_body(pki.RSA_ENCRYPTION):
                _, n, e, d, p, q, *_ = [int.from_bytes(content, 'big') for _, content in pki.parse_children(inner)]
                self.assertEqual(p * q, n, path.name)
                self.assertEqual(pow(pow(3, e, n), d, n), 3, path.name)
            elif algorithm == pki.oid_body(pki.EC_PUBLIC_KEY):
                fields = pki.parse_children(inner)
                curve = next(name for name, dotted in pki.CURVE_OIDS.items() if pki.oid_body(dotted) == pki.parse_children(children[1][1])[1][1])
                group = crypto.CURVES[curve]
                x, y = crypto.ec_public(group, int.from_bytes(fields[1][1], 'big'))
                stored = next(content for tag, content in fields if tag == 0xa1)
                self.assertEqual(pki.parse_tlv(stored)[1][2:], x.to_bytes(group.size, 'big') + y.to_bytes(group.size, 'big'), path.name)
            else:
                self.assertEqual(algorithm, pki.oid_body(pki.ED25519), path.name)


class GeneratedKeys(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        original = pki.KEY_DIR
        pki.KEY_DIR = pathlib.Path(self.directory.name)
        self.addCleanup(setattr, pki, 'KEY_DIR', original)

    def test_rsa_keys_sign_pkcs1_and_pss(self):
        for exponent in (65537, 3):
            key = pki.Key('rsa', 'generated', bits=1024, exponent=exponent)
            self.assertEqual(key.exponent, exponent)
            self.assertEqual(key.modulus.bit_length(), 1024)
            for digest in ('md5', 'sha1', 'sha256'):
                self.assertTrue(rsa_verify(key, digest, MESSAGE, key.sign_pkcs1(digest, MESSAGE)), digest)
            self.assertEqual(len(key.sign_pss('sha256', MESSAGE, 32)), 128)

    def test_rsa_signature_that_does_not_fit_is_refused(self):
        key = pki.Key('rsa', 'generated', bits=512)
        with self.assertRaises(ValueError):
            key.sign_pkcs1('sha512', MESSAGE)

    def test_ec_keys_sign_and_verify_on_every_curve(self):
        for curve in pki.CURVE_OIDS:
            key = pki.Key('ec', 'generated', curve=curve)
            public = crypto.ec_public(key.group, key.scalar)
            for digest in ('sha1', 'sha256', 'sha384', 'sha512'):
                r, s = ecdsa_parts(key.sign_ecdsa(digest, MESSAGE))
                self.assertTrue(crypto.ecdsa_verify(key.group, public, pki.HASHES[digest](MESSAGE).digest(), r, s), (curve, digest))
            reloaded = pki.Key('ec', 'generated', curve=curve)
            self.assertEqual(reloaded.public, key.public)

    def test_ed25519_key_round_trips(self):
        key = pki.Key('ed25519', 'generated')
        self.assertEqual(len(key.sign_ed25519(MESSAGE)), 64)
        self.assertEqual(pki.Key('ed25519', 'generated').public, key.public)


if __name__ == '__main__':
    unittest.main()
