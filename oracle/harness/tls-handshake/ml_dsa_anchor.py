"""Frozen browser and BrowserTls against the same CertificateVerify origins."""
import base64
import collections
import contextlib
import enum
import hashlib
import pathlib
import shutil
import socket
import ssl
import subprocess
import sys
import threading

ROOT = pathlib.Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/harness/https'))
import fixture
import pki
from pki import Certificate as IssuedCertificate, Key

PEER = ROOT / '.work/tmp/target/x86_64-unknown-linux-musl/debug/examples/handshake_peer'
DATA = ROOT / 'crates/cert-verify/tests/data/ml-dsa'
WORK = ROOT / '.work/tmp/tls-handshake/certificate-verify'
ERRORS = {
    -107: 'net::ERR_SSL_PROTOCOL_ERROR',
    -202: 'net::ERR_CERT_AUTHORITY_INVALID',
    -207: 'net::ERR_CERT_INVALID',
    -211: 'net::ERR_CERT_WEAK_KEY',
}
LEVELS = ('44', '65', '87')
P224_GENERATOR = bytes.fromhex('04b70e0cbd6bb4bf7f321390b94a03c1d356c21122343280d6115c1d21bd376388b5f723fb4c22dfe6cd4375a05a07476444d5819985007e34')
X25519_PUBLIC = bytes([9]) + bytes(31)


class Mode(enum.StrEnum):
    """What `handshake_peer` serves as."""

    SERVE = 'serve'
    FORGE = 'forge'


class Version(enum.StrEnum):
    TLS13 = 'tls13'
    TLS12 = 'tls12'


class Scheme(enum.IntEnum):
    RSA_PKCS1_SHA256 = 0x0401
    ECDSA_P256_SHA256 = 0x0403
    ECDSA_P384_SHA384 = 0x0503
    ECDSA_P521_SHA512 = 0x0603
    RSA_PSS_SHA256 = 0x0804
    RSA_PSS_SHA512 = 0x0806
    ED25519 = 0x0807
    ML_DSA_44 = 0x0904


class Leaf(enum.Enum):
    RSA2048 = 'rsa2048'
    RSA1024 = 'rsa1024'
    RSA512 = 'rsa512'
    RSA511 = 'rsa511'
    P224 = 'p224'
    P256 = 'p256'
    P384 = 'p384'
    P521 = 'p521'
    ED25519 = 'ed25519'
    X25519 = 'x25519'
    BAD_BC = 'bad-bc'
    ML_DSA_44 = 'mldsa44'


class Alert(enum.StrEnum):
    """An alert as `handshake_peer` and the harness report it."""

    DECODE_ERROR = 'alert DecodeError'
    ILLEGAL_PARAMETER = 'alert IllegalParameter'
    DECRYPT_ERROR = 'alert DecryptError'
    CERTIFICATE_UNKNOWN = 'alert CertificateUnknown'


RSA_LEAVES = (Leaf.RSA2048, Leaf.RSA1024, Leaf.RSA512)
UNPARSEABLE_LEAVES = (Leaf.RSA511, Leaf.P224, Leaf.X25519)
RSA_PSS = (Scheme.RSA_PSS_SHA256, Scheme.RSA_PSS_SHA512)
TLS12_ECDSA = (Scheme.ECDSA_P256_SHA256, Scheme.ECDSA_P384_SHA384)

Certificate = collections.namedtuple('Certificate', 'der')
KeyFile = collections.namedtuple('KeyFile', 'path')


def key_file(level):
    path = WORK / f'leaf-{level}.key.pem'
    body = base64.b64encode((DATA / f'leaf-{level}.key').read_bytes()).decode()
    path.write_text(f'-----BEGIN PRIVATE KEY-----\n{body}\n-----END PRIVATE KEY-----\n')
    return KeyFile(path)


def case(name, leaf, key, expected, origin=None, alerts=None):
    item = {'name': name, 'host': f'{name}.https.test', 'chain': [Certificate(leaf)], 'key': key_file(key),
            'expected': expected, 'origin': origin, 'alerts': alerts}
    if origin is not None:
        item['origin'] = [Mode.SERVE, origin]
        item['force'] = {'command': ['/fixture/handshake_peer', Mode.SERVE, '127.0.0.1:{port}', '{leaf}', '{key}', origin],
                         'chain_arguments': []}
    return item


class SpkiKey:
    """A public-key-only SPKI for issuing certificates whose key type cannot sign."""

    def __init__(self, spki_der: bytes):
        self.public = spki_der

    def spki(self, algorithm=None) -> bytes:
        return self.public


def rsa_spki(bits: int) -> bytes:
    modulus = (1 << (bits - 1)) | 1
    return pki.seq(
        pki.seq(pki.oid('1.2.840.113549.1.1.1'), pki.null()),
        pki.bitstring(pki.seq(pki.integer(modulus), pki.integer(65537))),
    )


def forged_leaves(root: IssuedCertificate) -> dict[Leaf, tuple[bytes, KeyFile]]:
    keys = {Leaf.RSA2048: Key('rsa', 'leaf'), Leaf.RSA1024: Key('rsa', 'rsaleaf', bits=1024),
            Leaf.P256: Key('ec', 'ecleaf'), Leaf.P384: Key('ec', 'ecleaf', curve='P-384'),
            Leaf.P521: Key('ec', 'ecleaf', curve='P-521'), Leaf.ED25519: Key('ed25519', 'edleaf')}
    leaves = {leaf: (fixture.issue(leaf.value, key, root, names=[('dns', '*.https.test')]).der, KeyFile(key.path))
              for leaf, key in keys.items()}
    dummy_key = KeyFile(keys[Leaf.RSA2048].path)
    spki_only = {
        Leaf.RSA512: rsa_spki(512),
        Leaf.RSA511: rsa_spki(511),
        Leaf.P224: pki.seq(pki.seq(pki.oid('1.2.840.10045.2.1'), pki.oid('1.3.132.0.33')), pki.bitstring(P224_GENERATOR)),
        Leaf.X25519: pki.seq(pki.seq(pki.oid('1.3.101.110')), pki.bitstring(X25519_PUBLIC)),
    }
    for leaf, spki_der in spki_only.items():
        leaves[leaf] = (fixture.issue(leaf.value, SpkiKey(spki_der), root, names=[('dns', '*.https.test')]).der, dummy_key)
    ec_key = keys[Leaf.P256]
    bad_bc_cert = pki.certificate(
        pki.cn('bad-bc'), ec_key, issuer=root.subject, issuer_key=root.key,
        not_before=fixture.now() - 30 * fixture.DAY, not_after=fixture.now() + 60 * fixture.DAY,
        extensions=[pki.extension('2.5.29.19', bytes.fromhex('0500'), critical=True),
                    pki.key_usage('digitalSignature'), pki.ski(pki.key_id(ec_key)),
                    pki.aki(pki.key_id(root.key)), pki.eku('serverAuth'), pki.san(('dns', '*.https.test'))],
    )
    leaves[Leaf.BAD_BC] = (bad_bc_cert.der, KeyFile(ec_key.path))
    leaves[Leaf.ML_DSA_44] = ((DATA / 'leaf-44.der').read_bytes(), key_file('44'))
    return leaves


def serves(leaf: Leaf, scheme: Scheme, version: Version) -> bool:
    """Whether the Rustls origin can put SCHEME on a flight for LEAF under VERSION."""
    if leaf is Leaf.BAD_BC:
        return scheme is Scheme.ECDSA_P256_SHA256
    if leaf in (*UNPARSEABLE_LEAVES, Leaf.RSA512):
        return (scheme in (Scheme.RSA_PSS_SHA256, Scheme.ECDSA_P256_SHA256) if version is Version.TLS13
                else scheme in (Scheme.RSA_PKCS1_SHA256, Scheme.ECDSA_P256_SHA256))
    if version is Version.TLS13:
        return scheme is not Scheme.RSA_PKCS1_SHA256
    return leaf is not Leaf.ML_DSA_44 and scheme not in (Scheme.ED25519, Scheme.ML_DSA_44)


def alert_for(leaf: Leaf, scheme: Scheme, version: Version) -> Alert:
    """The alert BoringSSL sends a forged signature of SCHEME over LEAF's key."""
    if leaf in UNPARSEABLE_LEAVES:
        return Alert.DECODE_ERROR
    tls12 = version is Version.TLS12
    # A TLS 1.2 client rejects a key its cipher suite cannot use, or a curve it never offered,
    # before it verifies the chain. The origin picks an RSA suite for an RSA scheme.
    rsa_suite = scheme is Scheme.RSA_PKCS1_SHA256 or scheme in RSA_PSS
    if tls12 and ((leaf in RSA_LEAVES) != rsa_suite or leaf is Leaf.P521):
        return Alert.ILLEGAL_PARAMETER
    match leaf:
        # Neither verifier accepts an Ed25519 key, a 512-bit RSA key, or a malformed extension, so the chain fails first.
        case Leaf.ED25519 | Leaf.RSA512 | Leaf.BAD_BC:
            return Alert.CERTIFICATE_UNKNOWN
        case Leaf.RSA2048:
            fits = scheme in RSA_PSS or (tls12 and scheme is Scheme.RSA_PKCS1_SHA256)
        # A 1024-bit modulus is too short for rsa_pss_rsae_sha512.
        case Leaf.RSA1024:
            fits = scheme is Scheme.RSA_PSS_SHA256 or (tls12 and scheme is Scheme.RSA_PKCS1_SHA256)
        case Leaf.P256:
            fits = scheme is Scheme.ECDSA_P256_SHA256 or (tls12 and scheme in TLS12_ECDSA)
        case Leaf.P384:
            fits = scheme is Scheme.ECDSA_P384_SHA384 or (tls12 and scheme in TLS12_ECDSA)
        case Leaf.P521:
            fits = False
        case Leaf.ML_DSA_44:
            fits = scheme is Scheme.ML_DSA_44
    return Alert.DECRYPT_ERROR if fits else Alert.ILLEGAL_PARAMETER


def forged_case(leaf: Leaf, der: bytes, key: KeyFile, scheme: Scheme, version: Version) -> dict[str, object]:
    name = f'{leaf.value}-{scheme:04x}-{version}'
    command = ['/fixture/handshake_peer', Mode.FORGE, '127.0.0.1:{port}', '{leaf}', f'{scheme:#06x}', version]
    alert = alert_for(leaf, scheme, version)
    if alert is Alert.CERTIFICATE_UNKNOWN:
        expected = 'net::ERR_CERT_WEAK_KEY' if leaf is Leaf.RSA512 else 'net::ERR_CERT_INVALID'
    else:
        expected = 'net::ERR_SSL_PROTOCOL_ERROR'
    return {'name': name, 'host': f'{name}.https.test', 'chain': [Certificate(der)], 'key': key,
            'expected': expected, 'origin': [Mode.FORGE, f'{scheme:#06x}', version], 'alerts': [alert],
            'force': {'command': command, 'chain_arguments': []}}


def forged_cases(root: IssuedCertificate) -> list[dict[str, object]]:
    return [forged_case(leaf, der, key, scheme, version)
            for leaf, (der, key) in forged_leaves(root).items() for version in Version for scheme in Scheme
            if serves(leaf, scheme, version)]


def cases(root: IssuedCertificate) -> list[dict[str, object]]:
    leaf = {level: (DATA / f'leaf-{level}.der').read_bytes() for level in LEVELS}
    forged = leaf['65'][:-1] + bytes([leaf['65'][-1] ^ 1])
    built = [case(f'openssl-{level}', leaf[level], level, 'OK') for level in LEVELS]
    built.append(case('chain-signature', forged, '65', 'net::ERR_CERT_AUTHORITY_INVALID'))
    built += [case(f'rustls-{level}', leaf[level], level, 'OK', 'signed', []) for level in LEVELS]
    built += [case(f'certificate-verify-{level}', leaf[level], level, 'net::ERR_SSL_PROTOCOL_ERROR', 'corrupted',
                   [Alert.DECRYPT_ERROR]) for level in LEVELS]
    built.append(case('parameter-set', leaf['44'], '65', 'net::ERR_SSL_PROTOCOL_ERROR', 'signed', [Alert.ILLEGAL_PARAMETER]))
    return built + forged_cases(root)


@contextlib.contextmanager
def openssl_origin(item):
    """The port of one connection served by this host's OpenSSL."""
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(WORK / f"{item['name']}.chain.pem", item['key'].path)

    def serve(listener):
        try:
            connection, _ = listener.accept()
            connection.settimeout(20)
            with context.wrap_socket(connection, server_side=True) as tls:
                tls.recv(65536)
        except (ssl.SSLError, OSError):
            pass

    with socket.create_server(('127.0.0.1', 0)) as listener:
        listener.settimeout(20)
        thread = threading.Thread(target=serve, args=(listener,))
        thread.start()
        try:
            yield listener.getsockname()[1]
        finally:
            thread.join()


@contextlib.contextmanager
def peer_origin(item, alerts):
    """The port of one connection served by the Rustls origin, collecting the alerts it reports."""
    with socket.create_server(('127.0.0.1', 0)) as probe:
        port = probe.getsockname()[1]
    mode, *rest = item['origin']
    chain = WORK / f"{item['name']}.chain.pem"
    arguments = [chain, item['key'].path, *rest] if mode is Mode.SERVE else [chain, *rest]
    with subprocess.Popen([PEER, mode, f'127.0.0.1:{port}', *arguments], stderr=subprocess.PIPE, text=True) as server:
        try:
            if server.stderr.readline() != 'listening\n':
                raise SystemExit(f"handshake anchor: {item['name']}: the origin did not listen")
            yield port
            _, errors = server.communicate(timeout=20)
        finally:
            server.kill()
        alerts.extend(line for line in errors.splitlines() if line.startswith('alert '))
        if server.returncode:
            raise SystemExit(f"handshake anchor: {item['name']}: the origin failed: {errors}")


def candidate(item, roots):
    alerts = []
    origin = openssl_origin(item) if item['origin'] is None else peer_origin(item, alerts)
    with origin as port:
        output = subprocess.run([PEER, 'connect', f'127.0.0.1:{port}', item['host'], *roots], check=True,
                                capture_output=True, text=True, timeout=20).stdout.split()
    code = int(output[0])
    if code == 0:
        return {'error': 'OK', 'chain': output[1:]}, alerts
    return {'error': ERRORS.get(code, f'net error {code}')}, alerts


def main():
    if not PEER.is_file():
        raise SystemExit(f'handshake anchor: {PEER.relative_to(ROOT)} is missing')
    shutil.rmtree(WORK, ignore_errors=True)
    WORK.mkdir(parents=True)
    shutil.copy2(PEER, WORK / 'handshake_peer')
    roots_der = [(DATA / f'root-{level}.der').read_bytes() for level in LEVELS]
    roots = []
    for level, der in zip(LEVELS, roots_der):
        roots.append(WORK / f'root-{level}.pem')
        roots[-1].write_text(fixture.pem(der))
    root = fixture.issue('Manganese Handshake Signature Root', Key('rsa', 'anchor-root-a'), ca=True)
    roots_der.append(root.der)
    roots.append(WORK / 'root-forged.pem')
    roots[-1].write_text(fixture.pem(root.der))
    built = cases(root)
    policy = {'CACertificates': [fixture.b64(der) for der in roots_der]}
    result = fixture.run(built, policy, None, label='tls-handshake-certificate-verify', files_dir=WORK)
    failures = []
    for item, comparison in zip(built, result['evidence']['comparisons']):
        browser = {key: value for key, value in comparison['browser'].items() if key != 'ct'}
        browser_alerts = sorted({event for attempt in comparison['forced'] for event in attempt.get('events', [])})
        ours, our_alerts = candidate(item, roots)
        leaf = hashlib.sha256(item['chain'][0].der).hexdigest()
        print(f"{item['name']}: browser {browser.get('error')} {browser_alerts} candidate {ours['error']} {our_alerts}")
        if browser != ours or browser.get('error') != item['expected']:
            failures.append(f"{item['name']}: expected {item['expected']}, browser {browser}, candidate {ours}")
        if item['expected'] == 'OK' and ours.get('chain', [])[:1] != [leaf]:
            failures.append(f"{item['name']}: the verified chain does not start at the served leaf")
        if item['alerts'] is not None and not (browser_alerts == our_alerts == item['alerts']):
            failures.append(f"{item['name']}: expected alerts {item['alerts']}, browser {browser_alerts}, candidate {our_alerts}")
    if failures:
        raise SystemExit('handshake anchor:\n' + '\n'.join(failures))
    print(f"handshake anchor {len(built)}/{len(built)}; evidence {result['run_dir'].relative_to(ROOT)}/evidence.json")


if __name__ == '__main__':
    main()
