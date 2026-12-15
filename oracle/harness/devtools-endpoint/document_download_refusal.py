"""Compare what each browser reads, caches and reports of an attachment it refuses.

Every response is either complete in the write that carries its head, or never completes. Nothing
waits for a delay: a browser either takes the whole body or has to abandon the rest.
"""

import argparse
import gzip
from http.server import BaseHTTPRequestHandler
from itertools import groupby
import json
from pathlib import Path
from queue import Queue
import random
from select import select
import socket
import ssl
import sys
from tempfile import TemporaryDirectory
from threading import Semaphore, Thread
from time import monotonic, sleep

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'launch'))
from cdp import Cdp
from document_cache_restart import browser_session, fixture
from document_download_rows import ABANDONMENT_DEADLINE, Origin, rows
from document_referrer import stop
from document_sniffing import H2_PREFACE, Relay, h2_frame, h2_string
import tls_fixture
from witness_signals import run_interruptible

BASE = 'http://localhost'
H2_BASE = 'https://h2-refusal.example.io'
CACHEABLE = (('Cache-Control', 'max-age=3600'), ('ETag', '"e1"'), ('Last-Modified', 'Mon, 01 Dec 2025 00:00:00 GMT'),
             ('Accept-Ranges', 'bytes'))
ENCODED = gzip.compress(random.Random(1).randbytes(100_000), mtime=0)


def attachment(kind: str, *framing: tuple[str, str], cacheable: bool = True) -> tuple[tuple[str, str], ...]:
    cache = CACHEABLE if cacheable else (('Cache-Control', 'no-store'),)
    return (('Content-Type', kind), ('Content-Disposition', 'attachment; filename="f.bin"'), *framing, *cache)


def declared(length: int) -> tuple[str, str]:
    return ('Content-Length', str(length))


def send_unfinished(connection: socket.socket, response: bytes) -> str:
    """Observe the peer closing even when it has stopped reading a large socket write."""
    remaining = memoryview(response)
    deadline = monotonic() + ABANDONMENT_DEADLINE
    connection.setblocking(False)
    while (timeout := deadline - monotonic()) > 0:
        readable, writable, _ = select((connection,), (connection,) if remaining else (), (), timeout)
        if readable:
            return 'sent another request' if connection.recv(1) else 'abandoned'
        if writable:
            remaining = remaining[connection.send(remaining):]
    return 'still being read'


# How the origin answers a request for a range of a response it left unfinished; others ignore ranges.
RANGED = {'partial': 'whole', 'sniffed-partial': 'stalls', 'replaced': 'replaced', 'saved': 'whole'}
# Cases visited a third time, to read what the resumed one left in the cache.
REVISITED = ('partial', 'replaced')
# Status, headers and the bytes written with the head. A response that states more than it writes,
# or ends neither by its last chunk nor by closing, is left unfinished.
RESPONSES = {
    'complete': (200, attachment('application/zip', declared(5)), b'whole', True),
    'long-complete': (200, attachment('application/zip', declared(60_000)), b'x' * 60_000, True),
    'chunked-complete': (200, attachment('application/zip', ('Transfer-Encoding', 'chunked')), b'5\r\nwhole\r\n0\r\n\r\n', True),
    'unsent': (200, attachment('application/zip', declared(5000)), b'', False),
    'partial': (200, attachment('application/zip', declared(100_000)), b'x' * 1000, False),
    'sniffed-partial': (200, attachment('application/octet-stream', declared(100_000)), b'x' * 2000, False),
    # Cache-prefix length races cancellation. Disable caching and keep-alive draining for this case.
    'large-partial': (200, attachment('application/zip', declared(3_900_000), ('Connection', 'close'), cacheable=False),
                      b'x' * 3_800_000, False),
    'chunked-partial': (200, attachment('application/zip', ('Transfer-Encoding', 'chunked')), b'64\r\n' + b'x' * 100 + b'\r\n', False),
    'closing-partial': (200, attachment('application/zip', ('Connection', 'close')), b'x' * 100, False),
    'encoded-partial': (200, attachment('application/zip', declared(len(ENCODED)), ('Content-Encoding', 'gzip')), ENCODED[:5000], False),
    'replaced': (200, attachment('application/zip', declared(100_000)), b'x' * 1000, False),
    'missing-partial': (404, attachment('application/zip', declared(100_000)), b'x' * 1000, False),
}
# Downloaded under a policy that keeps it, after a refusal left part of it in the cache.
SAVED = (200, attachment('application/zip', declared(100_000)), b'x' * 1000, False)


class Handler(BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'

    def do_GET(self) -> None:
        name = self.path.rsplit('/', 1)[-1]
        status, headers, body, complete = SAVED if name == 'saved' else RESPONSES[name]
        if 'Range' in self.headers and name in RANGED:
            status, headers, body, complete = self.ranged(RANGED[name])
        head = f'HTTP/1.1 {status} {self.responses[status][0]}\r\n' + ''.join(f'{key}: {value}\r\n' for key, value in headers)
        seen = {key: self.headers[key] for key in ('Range', 'If-Range', 'If-None-Match') if key in self.headers}
        self.close_connection = True
        # Entered before the response so a browser can never outrun the record of this request.
        record = [name, seen, 'sent' if complete else 'still being read']
        self.server.requests.append(record)
        if not complete:
            self.server.unsettled += 1
        response = f'{head}\r\n'.encode() + body
        try:
            if complete:
                self.connection.sendall(response)
                self.close_connection = False
            else:
                record[2] = send_unfinished(self.connection, response)
        except ConnectionError:
            record[2] = 'abandoned'
        finally:
            if not complete:
                self.server.settled.release()

    def ranged(self, answer: str) -> tuple[int, tuple[tuple[str, str], ...], bytes, bool]:
        if answer == 'replaced':
            return 200, attachment('application/zip', declared(5)), b'fresh', True
        first, last = self.headers['Range'].removeprefix('bytes=').split('-')
        start, end = int(first), int(last) if last else 99_999
        headers = attachment('application/zip', declared(end - start + 1), ('Content-Range', f'bytes {start}-{end}/100000'))
        body = b'x' * (end - start + 1)
        if answer == 'whole' or len(body) == 1:
            return 206, headers, body, True
        return 206, headers, body[:500], False

    def log_message(self, *_args: object) -> None:
        pass


class RefusalOrigin(Origin):
    def __init__(self) -> None:
        super().__init__(('127.0.0.1', 0), Handler)
        self.requests: list[list[object]] = []
        self.unsettled = 0
        self.settled = Semaphore(0)
        self.tls = tls_fixture.server_context('h2')
        self.h2_events: Queue[tuple[str, int, int]] = Queue()

    def wait_until_settled(self, deadline: float) -> None:
        while self.unsettled and self.settled.acquire(timeout=max(0, deadline - monotonic())):
            self.unsettled -= 1

    def finish_request(self, request: socket.socket, client_address: object) -> None:
        if request.recv(1, socket.MSG_PEEK) != b'\x16':
            super().finish_request(request, client_address)
            return
        with self.tls.wrap_socket(request, server_side=True) as stream:
            self.serve_h2(stream)

    def serve_h2(self, stream: ssl.SSLSocket) -> None:
        with stream.makefile('rb') as reader:
            if reader.read(len(H2_PREFACE)) != H2_PREFACE or stream.selected_alpn_protocol() != 'h2':
                return
            stream.sendall(h2_frame(4, 0, 0, b''))
            refused = None
            canceled = False
            while len(header := reader.read(9)) == 9:
                payload = reader.read(int.from_bytes(header[:3], 'big'))
                kind, flags, number = header[3], header[4], int.from_bytes(header[5:], 'big') & 0x7fffffff
                if kind == 4 and not flags & 1:
                    stream.sendall(h2_frame(4, 1, 0, b''))
                elif kind == 6 and not flags & 1:
                    stream.sendall(h2_frame(6, 1, 0, payload))
                elif kind == 7:
                    return
                elif kind == 3 and number == refused:
                    self.h2_events.put(('reset', number, int.from_bytes(payload, 'big')))
                    canceled = True
                elif kind == 1 and refused is None:
                    refused = number
                    fields = ((b':status', b'200'), (b'content-type', b'application/zip'),
                              (b'content-disposition', b'attachment; filename="f.bin"'),
                              (b'cache-control', b'no-store'), (b'content-length', b'5000'))
                    block = b''.join(b'\x00' + h2_string(name) + h2_string(value) for name, value in fields)
                    stream.sendall(h2_frame(1, 4, number, block))
                elif kind == 1:
                    if canceled:
                        self.h2_events.put(('reused', refused, number))
                    # Indexed :status 204. No document commits or launches a favicon fetch.
                    stream.sendall(h2_frame(1, 5, number, b'\x89'))


def observed(event: dict, loader: str) -> list[object] | None:
    method, params = event.get('method'), event.get('params', {})
    # Only the navigation's own request: an error page brings further requests of its own.
    if method.startswith('Network.') and params.get('requestId') != loader:
        return None
    if method == 'Network.requestWillBeSent':
        return ['request', params['type']]
    if method == 'Network.responseReceived':
        return ['response', params['response']['status'], params['response'].get('fromDiskCache')]
    if method == 'Network.loadingFailed':
        return ['failed', params['errorText'], params.get('canceled')]
    if method == 'Network.loadingFinished':
        return ['finished']
    if method == 'Browser.downloadWillBegin':
        return ['download', params['suggestedFilename']]
    if method == 'Browser.downloadProgress':
        return ['progress', params['state'], params['totalBytes'], params['receivedBytes']]
    return None


def visit(client: Cdp, origin: RefusalOrigin, session: str, url: str, *, saved: bool = False) -> list[object]:
    client.events.clear()
    origin.requests.clear()
    reply = client.send('Page.navigate', {'url': url}, session=session, timeout=10)
    origin.wait_until_settled(monotonic() + ABANDONMENT_DEADLINE + 1)
    # Events that follow the response are read with the next replies.
    until = monotonic() + 0.5
    while monotonic() < until:
        client.send('Target.getTargets')
        sleep(0.05)
    events = [entry for event in client.events if (entry := observed(event, reply['loaderId'])) is not None]
    if saved:
        # How often a kept download reports progress depends on how its bytes arrive.
        events = [entry for entry in events if entry[:2] != ['progress', 'inProgress']]
    return [reply.get('errorText'), reply.get('isDownload'), [entry for entry, _ in groupby(events)], list(origin.requests)]


def new_tab(client: Cdp) -> str:
    session = client.page()
    # A new tab has no page until its initial blank document commits.
    sleep(0.5)
    client.send('Network.enable', session=session)
    return session


def exercise(client: Cdp, origin: RefusalOrigin, download_path: str, share: Path) -> dict[str, list[object]]:
    seen = {}
    for policy in ('unset', 'deny'):
        # A tab for each policy: a download's row names the last page its own tab committed.
        session = new_tab(client)
        if policy != 'unset':
            client.send('Browser.setDownloadBehavior', {'behavior': policy, 'eventsEnabled': True})
        for name in RESPONSES:
            for attempt in ('first', 'again', 'later')[:3 if name in REVISITED else 2]:
                seen[f'{policy}, {name}, {attempt}'] = visit(client, origin, session, f'{BASE}/{policy}/{name}')
    session = new_tab(client)
    seen['deny, h2 refused'] = visit(client, origin, session, f'{H2_BASE}/refused')
    reset = origin.h2_events.get(timeout=ABANDONMENT_DEADLINE)
    seen['deny, h2 next stream'] = visit(client, origin, session, f'{H2_BASE}/next')
    reuse = origin.h2_events.get(timeout=ABANDONMENT_DEADLINE)
    if reset[0] != 'reset' or reset[2] != 8 or reuse[0] != 'reused' or not reset[1] == reuse[1] < reuse[2]:
        raise ValueError(f'expected RST_STREAM(CANCEL) followed by session reuse, got {reset}, {reuse}')
    seen['h2 origin'] = [reset, reuse]
    url = f'{BASE}/kept/saved'
    session = new_tab(client)
    seen['deny, saved'] = visit(client, origin, session, url)
    client.send('Browser.setDownloadBehavior', {'behavior': 'allow', 'downloadPath': download_path, 'eventsEnabled': True})
    seen['allow, saved'] = visit(client, origin, session, url, saved=True)
    seen['allow, saved file'] = [file.name for file in share.iterdir()] + [len(file.read_bytes()) for file in share.iterdir()]
    return seen


def refused_rows(profile: Path) -> dict[str, dict[str, object]]:
    """The History rows of refused downloads; a kept download's row is named by its later, completed visit."""
    found = rows(profile)
    del found[f'{BASE}/kept/saved']
    return found


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('scratch', type=Path, help='directory for temporary browser profiles')
    parser.add_argument('--frozen-browser', type=Path, required=True, help='pinned Hydrogen chrome executable')
    args = parser.parse_args()
    chrome = args.frozen_browser.resolve(strict=True)
    with RefusalOrigin() as origin, TemporaryDirectory(prefix='refusal-', dir=args.scratch.absolute()) as scratch:
        root = Path(scratch)
        print(root, flush=True)
        fixture.LOG = root / 'relay.jsonl'
        fixture.READY = root / 'unused-readiness'
        Relay.target = origin.server_address
        worker = Thread(target=origin.serve_forever)
        worker.start()
        try:
            with fixture.Server(('127.0.0.1', 0), Relay) as relay:
                address = f'127.0.0.1:{relay.server_address[1]}'
                print(address, flush=True)
                relay_worker = Thread(target=relay.serve_forever)
                relay_worker.start()
                try:
                    compare(chrome, root, address, origin)
                finally:
                    stop(relay, relay_worker)
        finally:
            origin.shutdown()
            worker.join()


def compare(chrome: Path, root: Path, address: str, origin: RefusalOrigin) -> None:
    seen = {}
    (root / 'native-share').mkdir()
    # The candidate accepts only the appliance's download path; its caller saves those files in `share`.
    for browser, name, download_path, share in ((chrome, 'native', str(root / 'native-share'), root / 'native-share'),
                                                (None, 'candidate', '/home/browser/Downloads', root / 'share')):
        with browser_session(browser, root / name, root / 'disk' / name, address,
                             extra_switches=(tls_fixture.TRUST_SWITCH,)) as client:
            seen[name] = exercise(client, origin, download_path, share)
    native_rows, candidate_rows = refused_rows(root / 'native'), refused_rows(root / 'candidate')
    differences = [f'{case}:\n  native    {json.dumps(value)}\n  candidate {json.dumps(seen["candidate"][case])}'
                   for case, value in seen['native'].items() if seen['candidate'][case] != value]
    differences += [f'{url}: rows differ: native {native_rows.get(url)} candidate {candidate_rows.get(url)}'
                    for url in sorted(native_rows.keys() | candidate_rows.keys()) if native_rows.get(url) != candidate_rows.get(url)]
    if differences:
        print('\n'.join(differences), file=sys.stderr)
        raise SystemExit(f'{len(differences)} refused downloads differ from the frozen browser')
    print(f'{len(seen["native"])} refused navigations and {len(native_rows)} rows match the frozen browser', file=sys.stderr)


if __name__ == '__main__':
    run_interruptible(main)
