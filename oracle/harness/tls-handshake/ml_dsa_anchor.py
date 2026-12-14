"""Frozen browser and BrowserTls against the same ML-DSA origins."""
import base64
import collections
import contextlib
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

PEER = ROOT / '.work/tmp/target/x86_64-unknown-linux-musl/debug/examples/ml_dsa_peer'
DATA = ROOT / 'crates/cert-verify/tests/data/ml-dsa'
WORK = ROOT / '.work/tmp/tls-handshake/ml-dsa'
ERRORS = {-107: 'net::ERR_SSL_PROTOCOL_ERROR', -202: 'net::ERR_CERT_AUTHORITY_INVALID'}
LEVELS = ('44', '65', '87')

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
        item['force'] = {'command': ['/fixture/ml_dsa_peer', 'serve', '127.0.0.1:{port}', '{leaf}', '{key}', origin],
                         'chain_arguments': []}
    return item


def cases():
    leaf = {level: (DATA / f'leaf-{level}.der').read_bytes() for level in LEVELS}
    forged = leaf['65'][:-1] + bytes([leaf['65'][-1] ^ 1])
    built = [case(f'openssl-{level}', leaf[level], level, 'OK') for level in LEVELS]
    built.append(case('chain-signature', forged, '65', 'net::ERR_CERT_AUTHORITY_INVALID'))
    built += [case(f'rustls-{level}', leaf[level], level, 'OK', 'signed', []) for level in LEVELS]
    built += [case(f'certificate-verify-{level}', leaf[level], level, 'net::ERR_SSL_PROTOCOL_ERROR', 'corrupted',
                   ['alert DecryptError']) for level in LEVELS]
    built.append(case('parameter-set', leaf['44'], '65', 'net::ERR_SSL_PROTOCOL_ERROR', 'signed'))
    return built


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
    with subprocess.Popen([PEER, 'serve', f'127.0.0.1:{port}', WORK / f"{item['name']}.chain.pem", item['key'].path,
                           item['origin']], stderr=subprocess.PIPE, text=True) as server:
        try:
            if server.stderr.readline() != 'listening\n':
                raise SystemExit(f"ml-dsa anchor: {item['name']}: the origin did not listen")
            yield port
            _, errors = server.communicate(timeout=20)
        finally:
            server.kill()
        alerts.extend(line for line in errors.splitlines() if line.startswith('alert '))
        if server.returncode:
            raise SystemExit(f"ml-dsa anchor: {item['name']}: the origin failed: {errors}")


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
        raise SystemExit(f'ml-dsa anchor: {PEER.relative_to(ROOT)} is missing')
    shutil.rmtree(WORK, ignore_errors=True)
    WORK.mkdir(parents=True)
    shutil.copy2(PEER, WORK / 'ml_dsa_peer')
    roots_der = [(DATA / f'root-{level}.der').read_bytes() for level in LEVELS]
    roots = []
    for level, der in zip(LEVELS, roots_der):
        roots.append(WORK / f'root-{level}.pem')
        roots[-1].write_text(fixture.pem(der))
    built = cases()
    policy = {'CACertificates': [fixture.b64(der) for der in roots_der]}
    result = fixture.run(built, policy, None, label='tls-handshake-ml-dsa', files_dir=WORK)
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
        raise SystemExit('ml-dsa anchor:\n' + '\n'.join(failures))
    print(f"ml-dsa anchor {len(built)}/{len(built)}; evidence {result['run_dir'].relative_to(ROOT)}/evidence.json")


if __name__ == '__main__':
    main()
