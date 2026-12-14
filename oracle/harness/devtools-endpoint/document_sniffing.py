"""Compare what the frozen browser and the document service report for sniffed navigations.

With `--hydrogen` the frozen browser is observed and its observations are written to `--reference`.
Without it the candidate, started by the caller on `start`, must reproduce them.
"""

import argparse
from collections.abc import Callable
from contextlib import closing
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import socket
import sqlite3
import ssl
import sys
from tempfile import TemporaryDirectory
import threading
import time
from typing import Any
from urllib.parse import urlsplit

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'launch'))
from cdp import Cdp, CdpError
from document_cache_restart import browser_session, fixture
from document_sniffing_cases import LANES, Case
from document_referrer import stop
import tls_fixture
from witness_signals import run_interruptible

BASE = 'http://localhost'
# Compressed cases also run over verified TLS, once per negotiated protocol.
SECURE_PROTOCOLS = ('h1', 'h2')
H2_PREFACE = b'PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n'
HELD_WAIT = 0.7
QUIET = 1.5


class Origin(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self, cases: dict[str, Case]) -> None:
        super().__init__(('127.0.0.1', 0), Handler)
        self.cases = cases
        self.hosts: dict[str, Case] = {}
        self.requests: dict[str, int] = {}
        self.release: dict[str, threading.Event] = {}
        contexts = {'h1': tls_fixture.server_context('http/1.1'), 'h2': tls_fixture.server_context('h2')}
        self.tls = tls_fixture.server_context()

        def choose(stream: ssl.SSLSocket, name: str, _context: ssl.SSLContext) -> None:
            stream.hostname = name
            stream.context = contexts[name.split('-')[0]]

        self.tls.sni_callback = choose

    def finish_request(self, request: socket.socket, client_address: object) -> None:
        """Serves plaintext and TLS on one port, so one relay target reaches every case."""
        if request.recv(1, socket.MSG_PEEK) != b'\x16':
            super().finish_request(request, client_address)
            return
        with self.tls.wrap_socket(request, server_side=True) as stream:
            if stream.selected_alpn_protocol() == 'h2':
                serve_h2(stream, self.hosts[stream.hostname])
            else:
                super().finish_request(stream, client_address)

    def handle_error(self, request: object, client_address: object) -> None:
        if not isinstance(sys.exception(), (ConnectionError, ssl.SSLError)):
            super().handle_error(request, client_address)


def h2_frame(kind: int, flags: int, stream: int, payload: bytes) -> bytes:
    return len(payload).to_bytes(3, 'big') + bytes((kind, flags)) + stream.to_bytes(4, 'big') + payload


def h2_string(value: bytes) -> bytes:
    """An HPACK string literal without Huffman coding."""
    length = len(value)
    if length < 127:
        return bytes((length,)) + value
    prefix, length = bytearray((127,)), length - 127
    while length >= 128:
        prefix.append(length % 128 + 128)
        length //= 128
    return bytes((*prefix, length)) + value


def serve_h2(stream: ssl.SSLSocket, case: Case) -> None:
    """Answers every request on the connection with its host's case, so no request header is decoded."""
    with stream.makefile('rb') as reader:
        if reader.read(len(H2_PREFACE)) != H2_PREFACE:
            return
        stream.sendall(h2_frame(4, 0, 0, b''))
        while len(header := reader.read(9)) == 9:
            payload = reader.read(int.from_bytes(header[:3], 'big'))
            kind, flags, number = header[3], header[4], int.from_bytes(header[5:], 'big') & 0x7fffffff
            if kind == 4 and not flags & 1:
                stream.sendall(h2_frame(4, 1, 0, b''))
            elif kind == 6 and not flags & 1:
                stream.sendall(h2_frame(6, 1, 0, payload))
            elif kind == 7:
                return
            elif kind == 1:
                fields = [(b':status', str(case.status).encode()), *((b'content-type', value.encode()) for value in case.types),
                          *((name.lower().encode(), value.encode()) for name, value in case.headers),
                          (b'cache-control', b'no-store'), (b'content-length', str(len(case.body)).encode())]
                block = b''.join(b'\x00' + h2_string(name) + h2_string(value) for name, value in fields)
                chunks = [case.body[at:at + 16_384] for at in range(0, len(case.body), 16_384)]
                stream.sendall(h2_frame(1, 4 if chunks else 5, number, block) + b''.join(
                    h2_frame(0, int(index == len(chunks) - 1), number, chunk) for index, chunk in enumerate(chunks)))


class Relay(fixture.Socks):
    """Sends every destination to the case origin."""

    target = ('127.0.0.1', 0)

    def handle(self) -> None:
        try:
            _, count = self.exact(2)
            self.exact(count)
            self.request.sendall(b'\x05\x00')
            _, _, _, kind = self.exact(4)
            self.exact(self.exact(1)[0] if kind == 3 else 4)
            self.exact(2)
            with socket.create_connection(self.target, timeout=5) as upstream:
                # A browser may hold a preconnected socket idle long before it sends a request.
                upstream.settimeout(None)
                self.request.sendall(b'\x05\x00\x00\x01\x7f\x00\x00\x01\x00\x00')
                back = threading.Thread(target=pump, args=(upstream, self.request))
                back.start()
                pump(self.request, upstream)
                back.join()
        except OSError:
            return


def pump(source: socket.socket, destination: socket.socket) -> None:
    try:
        while chunk := source.recv(65536):
            destination.sendall(chunk)
        destination.shutdown(socket.SHUT_WR)
    except OSError:
        return


class Handler(BaseHTTPRequestHandler):
    server: Origin

    def do_GET(self) -> None:
        key = self.path
        case = self.server.cases.get(key)
        if case is None:
            self.send_error(404)
            return
        self.server.requests[key] = self.server.requests.get(key, 0) + 1
        revalidated = self.headers.get('If-None-Match') is not None
        status = 304 if revalidated else case.status
        self.send_response(status)
        if not revalidated:
            for value in case.types:
                self.send_header('Content-Type', value)
        for name, value in (*case.headers, *(case.later if revalidated else ())):
            if not (revalidated and name == 'Content-Encoding'):
                self.send_header(name, value)
        if not any(name == 'Cache-Control' for name, _ in case.headers):
            self.send_header('Cache-Control', 'no-store')
        if status not in (204, 304):
            self.send_header('Content-Length', str(len(case.body)))
        self.end_headers()
        if status in (204, 304):
            return
        if case.held_after is None:
            self.wfile.write(case.body)
            return
        self.wfile.write(case.body[:case.held_after])
        self.wfile.flush()
        self.server.release[key].wait(10)
        self.wfile.write(case.body[case.held_after:])

    def log_message(self, *_args: object) -> None:
        pass


def observe(client: Cdp, origin: Origin, url: str, case: Case, download_events: bool) -> dict[str, Any]:
    """One navigation of a fresh page, reduced to what a debugger learns about its response."""
    path = urlsplit(url).path
    page = client.page()
    target = client.send('Target.getTargetInfo', session=page)['targetInfo']['targetId']
    client.send('Network.enable', session=page)
    client.events.clear()
    if case.held_after is not None:
        origin.release[path] = threading.Event()
    client.next_id += 1
    navigation = client.next_id
    client.socket.send_text(json.dumps({'id': navigation, 'method': 'Page.navigate',
                                        'params': {'url': url}, 'sessionId': page}))
    seen: dict[str, Any] = {}
    downloads: set[str] = set()

    def record(message: dict[str, Any]) -> None:
        params = message.get('params', {})
        method = message.get('method')
        if message.get('id') == navigation:
            result = message.get('result', {})
            seen['reply'] = {'error': result.get('errorText'), 'isDownload': result.get('isDownload', False)}
        elif method == 'Network.responseReceived' and params.get('type') == 'Document':
            response = params['response']
            seen['response'] = {key: response.get(key) for key in ('status', 'mimeType', 'fromDiskCache', 'protocol')}
        elif method in ('Network.loadingFinished', 'Network.loadingFailed') and message.get('sessionId') == page:
            seen['terminal'] = params.get('errorText', 'finished')
        elif method == 'Browser.downloadWillBegin' and params.get('url') == url:
            seen['filename'] = params['suggestedFilename']
            downloads.add(params['guid'])
        elif method == 'Browser.downloadProgress' and params.get('guid') in downloads and params['state'] != 'inProgress':
            seen['download'] = params['state']

    def collect(seconds: float, done: Callable[[], bool] = lambda: False) -> None:
        deadline = time.monotonic() + seconds
        while not done() and time.monotonic() < deadline:
            try:
                record(client.next_message(deadline))
            except TimeoutError:
                return

    def settled() -> bool:
        expects_download = download_events and seen.get('reply', {}).get('error') == 'net::ERR_ABORTED' \
            and seen['reply']['isDownload']
        return 'reply' in seen and 'terminal' in seen and (not expects_download or 'download' in seen)

    try:
        if case.held_after is not None:
            collect(HELD_WAIT)
            seen['answered_while_held'] = 'response' in seen or 'reply' in seen
            origin.release[path].set()
        collect(20, lambda: 'reply' in seen)
        if 'reply' not in seen:
            raise TimeoutError(f'{path}: Page.navigate was not answered')
        deadline = time.monotonic() + QUIET
        while not settled() and time.monotonic() < deadline:
            collect(0.05, settled)
    finally:
        if path in origin.release:
            origin.release[path].set()
        try:
            client.send('Target.closeTarget', {'targetId': target})
        except CdpError as error:
            if error.error.get('code') != -32602:
                raise
    seen.pop('download', None)
    return seen


def history(profile: Path) -> dict[str, list[list[str]]]:
    """The MIME types recorded for downloads, whether or not a policy kept the file."""
    with closing(sqlite3.connect((profile / 'Default/History').absolute().as_uri() + '?mode=ro', uri=True)) as database:
        rows = database.execute('SELECT url, mime_type, original_mime_type FROM downloads '
                                'JOIN downloads_url_chains USING(id) WHERE chain_index = 0')
        found: dict[str, list[list[str]]] = {}
        for url, mime, original in rows:
            found.setdefault(urlsplit(url).path, []).append([mime, original])
    return {path: sorted(values) for path, values in sorted(found.items())}


def paths(prefix: str, cases: list[Case]) -> dict[str, Case]:
    return {f'/{prefix}/{index}/{case.leaf}': case for index, case in enumerate(cases)}


def secure(origin: Origin, phase: str, protocol: str, cases: list[Case]) -> dict[str, Case]:
    """The cases at TLS URLs whose host names select the protocol and, over HTTP/2, the case."""
    urls = {}
    for index, case in enumerate(cases):
        host, path = f'{protocol}-{index}.example.io', f'/{protocol}-{phase}/{index}/{case.leaf}'
        origin.hosts[host] = origin.cases[path] = case
        urls[f'https://{host}{path}'] = case
    return urls


def exercise(lane: str, profile: Path, disk: Path, hydrogen: Path | None,
             relay: str, origin: Origin) -> dict[str, Any]:
    live, cached = LANES[lane]
    ordinary, policy, stored = paths('sniff', live), paths('policy', live), paths('stored', cached)
    origin.cases = ordinary | policy | stored
    compressed = [case for case in live if any(name == 'Content-Encoding' for name, _ in case.headers)]
    seen: dict[str, Any] = {}

    def session() -> Any:
        return browser_session(hydrogen, profile, disk, relay, disable_features=('HttpsUpgrades',),
                               extra_switches=(tls_fixture.TRUST_SWITCH,))

    def visit(client: Cdp, label: str, cases: dict[str, Case], download_events: bool = True) -> None:
        for address, case in cases.items():
            url = address if address.startswith('https://') else BASE + address
            try:
                seen[f'{label}: {case.name}'] = observe(client, origin, url, case, download_events)
            except (TimeoutError, CdpError) as error:
                seen[f'{label}: {case.name}'] = {'failed': str(error)}

    with session() as client:
        visit(client, 'ordinary', ordinary, download_events=False)
        for protocol in SECURE_PROTOCOLS:
            visit(client, f'ordinary over {protocol}', secure(origin, 'sniff', protocol, compressed), download_events=False)
        client.send('Browser.setDownloadBehavior', {'behavior': 'deny', 'eventsEnabled': True})
        visit(client, 'download policy', policy)
        for protocol in SECURE_PROTOCOLS:
            visit(client, f'download policy over {protocol}', secure(origin, 'policy', protocol, compressed))
        visit(client, 'first visit', stored)
        visit(client, 'same session', stored)
    with session() as client:
        client.send('Browser.setDownloadBehavior', {'behavior': 'deny', 'eventsEnabled': True})
        visit(client, 'reopened', stored)
    seen['origin requests for stored responses'] = {case.name: origin.requests.get(path, 0)
                                                    for path, case in stored.items()}
    return seen


def differences(expected: dict[str, Any], actual: dict[str, Any]) -> list[str]:
    return [f'DIFF {name}: reference={expected.get(name)} candidate={actual.get(name)}'
            for name in sorted(expected.keys() | actual.keys()) if expected.get(name) != actual.get(name)]


def report(expected: dict[str, Any], actual: dict[str, Any], what: str) -> None:
    if found := differences(expected, actual):
        print('\n'.join(found), file=sys.stderr)
        raise SystemExit(f'{len(found)} of {len(expected)} {what} differ from the frozen browser')
    print(f'{len(expected)} of {len(expected)} {what} match the frozen browser', file=sys.stderr)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('lane', choices=tuple(LANES), help='the case set to compare')
    parser.add_argument('--reference', type=Path, required=True,
                        help="the frozen browser's observations, written with --hydrogen and read with --profile")
    parser.add_argument('--hydrogen', type=Path, help='the frozen browser executable to observe')
    parser.add_argument('--profile', type=Path, help='the candidate profile, read after its browser exits')
    args = parser.parse_args()
    if (args.hydrogen is None) == (args.profile is None):
        parser.error('give either the frozen browser or the candidate profile')

    with Origin({}) as origin, TemporaryDirectory(prefix='sniffing-') as scratch:
        worker = threading.Thread(target=origin.serve_forever)
        worker.start()
        try:
            if args.hydrogen:
                directory = Path(scratch)
                fixture.LOG = directory / 'relay.jsonl'
                fixture.READY = directory / 'unused-readiness'
                Relay.target = origin.server_address
                with fixture.Server(('127.0.0.1', 0), Relay) as relay:
                    relay_worker = threading.Thread(target=relay.serve_forever)
                    relay_worker.start()
                    try:
                        seen = exercise(args.lane, directory / 'profile', directory / 'disk',
                                        args.hydrogen.resolve(strict=True), f'127.0.0.1:{relay.server_address[1]}', origin)
                    finally:
                        stop(relay, relay_worker)
                seen['download History MIME types'] = history(directory / 'profile')
                args.reference.write_text(json.dumps(seen, indent=1, sort_keys=True))
                failed = [name for name, value in seen.items() if 'failed' in value]
                if failed:
                    raise SystemExit(f'the frozen browser could not be observed: {failed}')
                print(f'observed {len(seen)} entries from the frozen browser', file=sys.stderr)
            else:
                print(f'127.0.0.1:{origin.server_port}', flush=True)
                seen = exercise(args.lane, args.profile, args.profile, None, '', origin)
                if input() != 'stopped':
                    raise ValueError('the candidate did not report that it stopped')
                seen['download History MIME types'] = history(args.profile)
                report(json.loads(args.reference.read_text()), json.loads(json.dumps(seen)),
                       f'{args.lane} sniffing observations')
        finally:
            for release in origin.release.values():
                release.set()
            origin.shutdown()
            worker.join()


if __name__ == '__main__':
    run_interruptible(main)
