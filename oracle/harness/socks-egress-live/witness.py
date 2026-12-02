"""Compare native Hydrogen's live SOCKS traffic with the connector's scripted seam."""

import argparse
from contextlib import contextmanager
from dataclasses import dataclass, field
from pathlib import Path
import socket
import socketserver
import struct
import subprocess
import sys
import tempfile
import threading
import time
import os

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle' / 'launch'))
sys.path.insert(0, str(ROOT / 'oracle' / 'harness' / 'socks-egress'))
from cdp import Cdp
from wire import encode

METHOD_OK = b'\x05\x00'
SUCCESS = b'\x05\x00\x00\x01\x7f\x00\x00\x01\x00\x00'
RESPONSE = b'HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok'


@dataclass
class Case:
    name: str
    host: str
    url_host: str
    port: int
    method_reply: bytes = METHOD_OK
    connect_reply: bytes = SUCCESS
    delayed: str = ''
    greeting: bytes = b''
    connect: bytes = b''
    request: bytes = b''
    received: threading.Event = field(default_factory=threading.Event)
    release: threading.Event = field(default_factory=threading.Event)
    completed: threading.Event = field(default_factory=threading.Event)
    errors: list[str] = field(default_factory=list)

    @property
    def url(self) -> str:
        return f'http://{self.url_host}:{self.port}/probe?x=1'


class Relay(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = False
    block_on_close = True
    current: Case | None = None


class Peer(socketserver.BaseRequestHandler):
    def exact(self, count: int) -> bytes:
        data = b''
        while len(data) < count:
            part = self.request.recv(count - len(data))
            if not part:
                raise ConnectionError('unexpected EOF')
            data += part
        return data

    def handle(self) -> None:
        case = self.server.current
        if case is None:
            return
        self.request.settimeout(10)
        try:
            head = self.exact(2)
            case.greeting = head + self.exact(head[1])
            if case.delayed == 'greeting':
                case.received.set()
                if not case.release.wait(10):
                    raise TimeoutError('greeting release not signaled')
            if not case.method_reply:
                return
            self.request.sendall(case.method_reply)
            if case.method_reply != METHOD_OK:
                return
            head = self.exact(4)
            if head != b'\x05\x01\x00\x03':
                raise ValueError(f'unexpected CONNECT prefix {head!r}')
            size = self.exact(1)
            case.connect = head + size + self.exact(size[0] + 2)
            case.received.set()
            if case.delayed == 'connect' and not case.release.wait(10):
                raise TimeoutError('CONNECT release not signaled')
            if not case.connect_reply:
                return
            self.request.sendall(case.connect_reply)
            if case.connect_reply != SUCCESS:
                return
            request = b''
            while b'\r\n\r\n' not in request:
                chunk = self.request.recv(65536)
                if not chunk:
                    raise ConnectionError('no HTTP request')
                request += chunk
            case.request = request
            self.request.sendall(RESPONSE)
        except (OSError, ValueError, ConnectionError, TimeoutError) as error:
            case.errors.append(repr(error))
        finally:
            case.received.set()
            case.completed.set()


@contextmanager
def browser(chrome: Path, profile: Path):
    args = [str(chrome), '--headless=new', '--disable-gpu', '--in-process-gpu', '--no-sandbox',
            '--no-first-run', '--no-default-browser-check', '--disable-background-networking',
            '--disable-component-update', '--disable-sync', '--disable-default-apps', '--disable-extensions',
            '--no-pings', '--metrics-recording-only', '--disable-quic', '--disable-features=HttpsUpgrades',
            '--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1',
            '--proxy-server=socks5://127.0.0.1:1080', '--proxy-bypass-list=<-loopback>',
            '--remote-debugging-port=0', f'--user-data-dir={profile}', 'about:blank']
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
                    try:
                        client.send('Browser.close', timeout=3)
                    finally:
                        client.close()
            finally:
                if process.poll() is None:
                    try:
                        process.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        process.wait()


def native(client: Cdp, server: Relay, case: Case) -> str:
    server.current = case
    session = client.page()
    client.send('Page.enable', session=session)
    outcome: list[object] = []
    def navigate() -> None:
        try:
            outcome.append(client.send('Page.navigate', {'url': case.url}, session=session, timeout=20))
        except Exception as error:
            outcome.append(error)
    thread = threading.Thread(target=navigate)
    thread.start()
    try:
        if not case.received.wait(10):
            raise TimeoutError(f'{case.name}: no relay traffic')
        if case.delayed:
            if not thread.is_alive():
                raise AssertionError(f'{case.name}: navigation finished before relay release')
            if case.completed.wait(0.2) or not thread.is_alive():
                raise AssertionError(f'{case.name}: operation completed before release')
        case.release.set()
        thread.join(20)
        if thread.is_alive():
            raise TimeoutError(f'{case.name}: navigation did not finish')
        if len(outcome) != 1 or isinstance(outcome[0], Exception):
            raise RuntimeError(f'{case.name}: navigation failed: {outcome!r}')
        if not case.completed.wait(10):
            raise TimeoutError(f'{case.name}: relay did not finish')
        if case.errors:
            raise AssertionError(f'{case.name}: relay errors {case.errors!r}')
        expected_connect = b'\x05\x01\x00\x03' + bytes([len(case.host)]) + case.host.encode('ascii') + struct.pack('>H', case.port)
        if case.greeting != b'\x05\x01\x00':
            raise AssertionError(f'{case.name}: greeting {case.greeting!r}')
        if case.method_reply == METHOD_OK and case.connect != expected_connect:
            raise AssertionError(f'{case.name}: CONNECT {case.connect!r}, expected {expected_connect!r}')
        result = outcome[0]
        if case.connect_reply == SUCCESS and case.method_reply == METHOD_OK:
            if 'errorText' in result:
                raise AssertionError(f'{case.name}: {result!r}')
            client.wait_event('Page.loadEventFired', session=session, timeout=10)
            if client.evaluate(session, 'document.body.innerText') != 'ok':
                raise AssertionError(f'{case.name}: response body was not delivered')
            head = case.request.split(b'\r\n\r\n', 1)[0].split(b'\r\n')
            if head[0] != b'GET /probe?x=1 HTTP/1.1' or f'Host: {case.url_host}:{case.port}'.encode() not in head:
                raise AssertionError(f'{case.name}: HTTP request {case.request!r}')
            return 'OK'
        return result.get('errorText', 'OK').removeprefix('net::')
    finally:
        case.release.set()
        thread.join(20)
        if not thread.is_alive():
            info = client.send('Target.getTargetInfo', session=session)
            client.send('Target.closeTarget', {'targetId': info['targetInfo']['targetId']})
        server.current = None


def candidate(path: Path, case: Case) -> tuple[str, bytes]:
    segments = []
    if case.method_reply:
        segments.append(case.method_reply)
        if case.method_reply == METHOD_OK and case.connect_reply:
            segments.append(case.connect_reply)
    record = encode({'url': case.url, 'segments': segments, 'end': 'close', 'tunnel': case.request})
    packet = b'MGB1' + struct.pack('>I', len(record)) + record
    result = subprocess.run([str(path)], input=packet, capture_output=True, check=True, timeout=20).stdout
    if result[:4] != b'MGB1' or len(result) < 8:
        raise ValueError('candidate returned invalid protocol header')
    length = struct.unpack('>I', result[4:8])[0]
    output = result[8:]
    if len(output) != length:
        raise ValueError('candidate returned invalid response length')
    lines = output.split(b'\n')
    net_error = lines[0].removeprefix(b'result ').decode('ascii')
    marker = output.index(b'\nsent ') + 1
    size_end = output.index(b'\n', marker)
    size = int(output[marker + 5:size_end])
    return net_error, output[size_end + 1:size_end + 1 + size]


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument('--chrome', type=Path, required=True)
    parser.add_argument('--candidate', type=Path, required=True, help='socks-egress MGB1 executable')
    args = parser.parse_args()
    failure = lambda code: bytes([5, code, 0, 1]) + bytes(6)
    cases = [Case('dns', 'named.socks.test', 'named.socks.test', 18101),
             Case('localhost', 'localhost', 'localhost', 18102),
             Case('ipv4', '127.0.0.1', '127.0.0.1', 18103),
             Case('ipv6', '::1', '[::1]', 18104),
             Case('bad-method', 'method.socks.test', 'method.socks.test', 18105, method_reply=b'\x05\xff'),
             Case('closed-greeting', 'closed.socks.test', 'closed.socks.test', 18106, method_reply=b''),
             Case('reject-general', 'general.socks.test', 'general.socks.test', 18107, connect_reply=failure(1)),
             Case('reject-host', 'host.socks.test', 'host.socks.test', 18108, connect_reply=failure(4)),
             Case('reject-refused', 'refused.socks.test', 'refused.socks.test', 18109, connect_reply=failure(5)),
             Case('closed-connect', 'short.socks.test', 'short.socks.test', 18110, connect_reply=b'\x05\x00\x00'),
             Case('held-greeting', 'held-greeting.socks.test', 'held-greeting.socks.test', 18111, method_reply=b'\x05\xff', delayed='greeting'),
             Case('held-connect', 'held-connect.socks.test', 'held-connect.socks.test', 18112, connect_reply=failure(5), delayed='connect')]
    scratch = ROOT / '.work' / 'tmp'
    scratch.mkdir(parents=True, exist_ok=True)
    with Relay(('127.0.0.1', 1080), Peer) as server:
        server_thread = threading.Thread(target=server.serve_forever)
        server_thread.start()
        try:
            for case in cases:
                with tempfile.TemporaryDirectory(prefix='socks-live-', dir=scratch) as directory, browser(args.chrome.resolve(strict=True), Path(directory)) as client:
                    observed = native(client, server, case)
                expected, sent = candidate(args.candidate.resolve(strict=True), case)
                wire = case.greeting + case.connect + (case.request if observed == 'OK' else b'')
                if observed != expected or sent != wire:
                    raise AssertionError(f'{case.name}: browser {observed}, candidate {expected}, browser wire {wire!r}, candidate wire {sent!r}')
                print(f'{case.name}: {observed} matched, {len(wire)} wire bytes')
        finally:
            for case in cases:
                case.release.set()
            server.shutdown()
            server_thread.join()
    print(f'matched {len(cases)} native SOCKS cases')


if __name__ == '__main__':
    main()
