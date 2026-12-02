"""Observe native TLS resumption metadata with a loopback-only test certificate."""

import argparse
import base64
from contextlib import contextmanager
import hashlib
import os
from pathlib import Path
import socket
import socketserver
import ssl
import subprocess
import sys
import tempfile
import threading
import time

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle' / 'launch'))
from cdp import Cdp

HOST = 'resumption.tls.test'


def exact(sock: socket.socket, size: int) -> bytes:
    data = b''
    while len(data) < size:
        part = sock.recv(size - len(data))
        if not part:
            raise EOFError('SOCKS request ended')
        data += part
    return data


class Relay(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = False
    block_on_close = True
    tls: ssl.SSLContext
    connections: list[tuple[str, bool, str]]
    errors: list[str]


class Peer(socketserver.BaseRequestHandler):
    def handle(self) -> None:
        sock = self.request
        sock.settimeout(10)
        try:
            header = exact(sock, 2)
            if header != b'\x05\x01' or exact(sock, 1) != b'\x00':
                raise ValueError('unexpected SOCKS greeting')
            sock.sendall(b'\x05\x00')
            if exact(sock, 4) != b'\x05\x01\x00\x03':
                raise ValueError('unexpected CONNECT')
            host = exact(sock, exact(sock, 1)[0]).decode('ascii')
            port = int.from_bytes(exact(sock, 2), 'big')
            if host != HOST or port != 443:
                sock.sendall(b'\x05\x02\x00\x01' + bytes(6))
                return
            sock.sendall(b'\x05\x00\x00\x01\x7f\x00\x00\x01\x00\x00')
            with self.server.tls.wrap_socket(sock, server_side=True) as stream:
                head = b''
                while b'\r\n\r\n' not in head:
                    part = stream.recv(4096)
                    if not part:
                        raise EOFError('HTTP request ended')
                    head += part
                path = head.split(b' ', 2)[1].decode('ascii')
                self.server.connections.append((path, stream.session_reused, stream.version()))
                stream.sendall(b'HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\nCache-Control: no-store\r\n\r\nok')
        except (OSError, ValueError, EOFError, ssl.SSLError) as error:
            self.server.errors.append(repr(error))


@contextmanager
def browser(chrome: Path, profile: Path, spki: str):
    args = [str(chrome), '--headless=new', '--disable-gpu', '--in-process-gpu', '--no-sandbox',
            '--no-first-run', '--no-default-browser-check', '--disable-background-networking',
            '--disable-component-update', '--disable-sync', '--disable-default-apps', '--disable-extensions',
            '--no-pings', '--metrics-recording-only', '--disable-quic',
            '--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1',
            '--proxy-server=socks5://127.0.0.1:1080', '--proxy-bypass-list=<-loopback>',
            f'--ignore-certificate-errors-spki-list={spki}', '--remote-debugging-port=0',
            f'--user-data-dir={profile}', 'about:blank']
    env = {**os.environ, 'LD_LIBRARY_PATH': str(chrome.parent / 'lib')}
    with subprocess.Popen(args, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=env) as process:
        client = None
        try:
            portfile = profile / 'DevToolsActivePort'
            deadline = time.monotonic() + 20
            while not portfile.is_file():
                if process.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError('Hydrogen did not publish its DevTools port')
                time.sleep(0.02)
            client = Cdp.connect_when_ready(f'http://127.0.0.1:{portfile.read_text().splitlines()[0]}', 5)
            yield client
        finally:
            try:
                if client is not None:
                    active_error = sys.exc_info()[0] is not None
                    try:
                        client.send('Browser.close', timeout=3)
                    except (OSError, TimeoutError) as error:
                        if not active_error:
                            raise
                        print(f'browser close failed: {error}', file=sys.stderr)
                    finally:
                        client.close()
            finally:
                if process.poll() is None:
                    try:
                        process.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        process.wait()


def generate(directory: Path) -> tuple[Path, Path, str]:
    key = directory / 'key.pem'
    cert = directory / 'cert.pem'
    subprocess.run(['openssl', 'req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '2',
                    '-keyout', str(key), '-out', str(cert), '-subj', f'/CN={HOST}',
                    '-addext', f'subjectAltName=DNS:{HOST}'], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True)
    public_pem = subprocess.run(['openssl', 'x509', '-in', str(cert), '-pubkey', '-noout'], capture_output=True, check=True).stdout
    public_der = subprocess.run(['openssl', 'pkey', '-pubin', '-outform', 'DER'], input=public_pem, capture_output=True, check=True).stdout
    return cert, key, base64.b64encode(hashlib.sha256(public_der).digest()).decode('ascii')


def observe(client: Cdp) -> list[dict[str, object]]:
    page = client.page()
    client.send('Network.enable', session=page)
    client.send('Network.setCacheDisabled', {'cacheDisabled': True}, session=page)
    results = []
    for path in ('/first', '/second'):
        url = f'https://{HOST}{path}'
        navigation = client.send('Page.navigate', {'url': url}, session=page, timeout=30)
        if 'errorText' in navigation:
            raise AssertionError(f'{url}: {navigation}')
        while True:
            response = client.wait_event('Network.responseReceived', session=page, timeout=10)['response']
            if response['url'] == url:
                break
        details = response['securityDetails']
        chain = client.send('Network.getCertificate', {'origin': url}, session=page)['tableNames']
        results.append({'ct': details['certificateTransparencyCompliance'], 'chain': chain, 'protocol': details['protocol']})
    return results


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--chrome', required=True, type=Path)
    args = parser.parse_args()
    scratch = ROOT / '.work' / 'tmp'
    scratch.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='tls-resumption-', dir=scratch) as directory:
        root = Path(directory)
        cert, key, spki = generate(root)
        for version in (ssl.TLSVersion.TLSv1_2, ssl.TLSVersion.TLSv1_3):
            context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            context.minimum_version = version
            context.maximum_version = version
            context.load_cert_chain(cert, key)
            context.set_alpn_protocols(['http/1.1'])
            profile = root / version.name
            profile.mkdir()
            with Relay(('127.0.0.1', 1080), Peer) as relay:
                relay.tls = context
                relay.connections = []
                relay.errors = []
                thread = threading.Thread(target=relay.serve_forever)
                thread.start()
                try:
                    with browser(args.chrome.resolve(strict=True), profile, spki) as client:
                        metadata = observe(client)
                finally:
                    relay.shutdown()
                    thread.join()
                if relay.errors:
                    raise AssertionError(f'{version.name}: {relay.errors!r}')
                selected = {path: (resumed, protocol) for path, resumed, protocol in relay.connections if path in ('/first', '/second')}
                if set(selected) != {'/first', '/second'} or selected['/first'][0] or not selected['/second'][0]:
                    raise AssertionError(f'{version.name}: resumption not observed: {relay.connections!r}')
                expected_protocol = 'TLSv1.2' if version == ssl.TLSVersion.TLSv1_2 else 'TLSv1.3'
                if any(protocol != expected_protocol for _, protocol in selected.values()):
                    raise AssertionError(f'{version.name}: unexpected protocol: {selected!r}')
                if metadata[0] != metadata[1] or not metadata[0]['chain']:
                    raise AssertionError(f'{version.name}: metadata changed: {metadata!r}')
                print(f'{version.name}: full then resumed, CT={metadata[0]["ct"]}, chain={len(metadata[0]["chain"])}')
    print('native CT and certificate metadata persisted on resumption; SPKI exception used')


if __name__ == '__main__':
    main()
