"""Compare the History rows of downloads no policy keeps, and reopen each browser's History in the other."""

import argparse
from contextlib import closing
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import gzip
import json
from pathlib import Path
import shutil
import socket
import sqlite3
import sys
from tempfile import TemporaryDirectory
from threading import Thread
from time import monotonic, sleep

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'launch'))
from cdp import Cdp, CdpError
from document_cache_restart import browser_session, fixture
from document_referrer import stop
from witness_signals import run_interruptible

BASE = 'http://localhost'
# How long the origin waits for a browser to abandon a body it will never finish.
ABANDONMENT_DEADLINE = 3
LARGE = b'x' * 200_000
SNIFF_PREFIX = b'x' * 2048
ATTACHMENT = (('Content-Type', 'application/octet-stream'), ('Content-Disposition', 'attachment; filename="f.bin"'))
VALIDATORS = (('ETag', '"e1"'), ('Last-Modified', 'Mon, 01 Dec 2025 00:00:00 GMT'))
# Chromium counts a length-less or encoded body only when it ends, and an end that is already there
# races its refusal. These responses therefore never end: a browser has to abandon them.
UNFINISHED = ('chunked', 'closed', 'encoded')
# Status, headers and body of each download; the framing follows from the headers.
DOWNLOADS = {
    'small': (200, ATTACHMENT + VALIDATORS, b'small'),
    'large': (200, ATTACHMENT, LARGE),
    'chunked': (200, ATTACHMENT + (('Transfer-Encoding', 'chunked'),), SNIFF_PREFIX),
    'closed': (200, ATTACHMENT + (('Connection', 'close'),), SNIFF_PREFIX),
    'encoded': (200, ATTACHMENT + (('Content-Encoding', 'gzip'),), gzip.compress(SNIFF_PREFIX, compresslevel=0, mtime=0)),
    'empty': (200, ATTACHMENT, b''),
    'untyped': (200, (('Content-Disposition', 'attachment'),), b'hello'),
    'sniffed': (200, (('Content-Type', 'text/plain'), ('Content-Disposition', 'attachment; filename="a.png"')),
                b'\x89PNG\r\n\x1a\nrest'),
    'refused': (404, ATTACHMENT, b'nope'),
}
UNKNOWN_GUID = {'code': -32602, 'message': 'No download item found for the given GUID'}


class Handler(BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'

    def do_GET(self) -> None:
        name = self.path.rsplit('/', 1)[-1]
        if name == 'moved':
            status, headers, body = 302, (('Location', f'{BASE}/again/small'),), b''
        else:
            status, headers, body = DOWNLOADS.get(name, (200, (('Content-Type', 'text/html'),), b'<title>home</title>'))
        names = {header for header, _ in headers}
        self.send_response(status)
        for header, value in headers:
            self.send_header(header, value)
        if 'Transfer-Encoding' in names:
            body = f'{len(body):x}\r\n'.encode() + body + b'\r\n' + (b'' if name in UNFINISHED else b'0\r\n\r\n')
        elif 'Connection' not in names:
            self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        try:
            # The gzip trailer is what an unfinished encoded body lacks.
            self.wfile.write(body[:-8] if name == 'encoded' else body)
        except ConnectionError:
            self.close_connection = True
            return
        if name in UNFINISHED:
            self.close_connection = True
            self.server.endings.append([name, ending(self.connection)])

    def log_message(self, *_args: object) -> None:
        pass


def ending(connection: socket.socket) -> str:
    """What a browser does with a response that will not finish."""
    connection.settimeout(ABANDONMENT_DEADLINE)
    try:
        return 'abandoned' if not connection.recv(1) else 'sent another request'
    except ConnectionError:
        return 'abandoned'
    except TimeoutError:
        return 'still being read'


class Origin(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self, address: tuple[str, int], handler: type[BaseHTTPRequestHandler]) -> None:
        super().__init__(address, handler)
        self.endings: list[list[str]] = []

    def handle_error(self, request: object, client_address: object) -> None:
        if not isinstance(sys.exception(), ConnectionError):
            super().handle_error(request, client_address)


def download(client: Cdp, url: str, *, after_page: bool) -> list[object]:
    session = client.page()
    # A new tab has no page until its initial blank document commits.
    sleep(0.5)
    if after_page:
        client.send('Page.navigate', {'url': f'{BASE}/home'}, session=session, timeout=5)
        sleep(0.5)
    reply = client.send('Page.navigate', {'url': url}, session=session, timeout=10)
    sleep(0.3)
    client.events.clear()
    return [reply.get('errorText'), reply.get('isDownload')]


def exercise(client: Cdp) -> dict[str, list[object]]:
    replies = {}
    for name in (*DOWNLOADS, 'moved'):
        replies[f'no policy, {name}'] = download(client, f'{BASE}/unset/{name}', after_page=False)
    replies['no policy, after a page'] = download(client, f'{BASE}/later/small', after_page=True)
    for behavior in ('default', 'deny'):
        client.send('Browser.setDownloadBehavior', {'behavior': behavior})
        replies[f'{behavior}, after a page'] = download(client, f'{BASE}/{behavior}-page/small', after_page=True)
        replies[f'{behavior}, new tab'] = download(client, f'{BASE}/{behavior}-tab/large', after_page=False)
    return replies


def connect_history(profile: Path) -> sqlite3.Connection:
    return sqlite3.connect((profile / 'Default/History').absolute().as_uri() + '?mode=ro', uri=True, timeout=10)


def rows(profile: Path) -> dict[str, dict[str, object]]:
    """Every download row, keyed by its requested URL, without its identifiers and clock reading."""
    with closing(connect_history(profile)) as database:
        database.row_factory = sqlite3.Row
        found = {}
        for row in database.execute('SELECT * FROM downloads ORDER BY id'):
            record = {name: value.hex() if isinstance(value, bytes) else value for name, value in dict(row).items()
                      if name not in ('id', 'guid', 'start_time')}
            record['urls'] = [url for (url,) in database.execute(
                'SELECT url FROM downloads_url_chains WHERE id=? ORDER BY chain_index', (row['id'],))]
            found[record['urls'][0]] = record
        return found


def guids(profile: Path) -> list[str]:
    with closing(connect_history(profile)) as database:
        return [guid for (guid,) in database.execute('SELECT guid FROM downloads ORDER BY id')]


def recognize(client: Cdp, known: list[str]) -> None:
    """A browser knows every stored download once it has loaded its History."""
    for guid in known:
        deadline = monotonic() + 10
        while True:
            try:
                client.send('Browser.cancelDownload', {'guid': guid})
                break
            except CdpError as error:
                if error.error != UNKNOWN_GUID or monotonic() >= deadline:
                    raise ValueError(f'the reopened browser does not know {guid}: {error.error}') from error
                sleep(0.1)
    try:
        client.send('Browser.cancelDownload', {'guid': 'missing'})
    except CdpError as error:
        if error.error != UNKNOWN_GUID:
            raise
    else:
        raise ValueError('the reopened browser accepted an unknown download GUID')


def hand_over(source: Path, destination: Path) -> None:
    (destination / 'Default').mkdir(parents=True)
    shutil.copy(source / 'Default/History', destination / 'Default/History')


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('scratch', type=Path, help='directory for temporary browser profiles')
    parser.add_argument('--frozen-browser', type=Path, required=True, help='pinned Hydrogen chrome executable')
    args = parser.parse_args()
    chrome = args.frozen_browser.resolve(strict=True)
    with Origin(('127.0.0.1', 0), Handler) as origin, TemporaryDirectory(prefix='rows-', dir=args.scratch.absolute()) as scratch:
        root = Path(scratch)
        print(root, flush=True)
        fixture.LOG = root / 'relay.jsonl'
        fixture.READY = root / 'unused-readiness'
        fixture.Socks.http_address = origin.server_address
        worker = Thread(target=origin.serve_forever)
        worker.start()
        try:
            with fixture.Server(('127.0.0.1', 0), fixture.Socks) as relay:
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


def compare(chrome: Path, root: Path, address: str, origin: Origin) -> None:
    seen = {}
    for browser, name in ((chrome, 'native'), (None, 'candidate')):
        origin.endings.clear()
        with browser_session(browser, root / name, root / 'disk', address) as client:
            seen[name] = exercise(client)
        seen[name]['unfinished responses'] = sorted(origin.endings)
    native_rows, candidate_rows = rows(root / 'native'), rows(root / 'candidate')

    # The candidate opens the frozen browser's History, then the frozen browser opens the candidate's.
    hand_over(root / 'native', root / 'reopen')
    with browser_session(None, root / 'reopen', root / 'disk', address) as client:
        recognize(client, guids(root / 'native'))
    hand_over(root / 'candidate', root / 'handoff')
    with browser_session(chrome, root / 'handoff', root / 'handoff-disk', address) as client:
        recognize(client, guids(root / 'candidate'))
    if rows(root / 'handoff') != candidate_rows:
        raise SystemExit('the frozen browser changed a download row it reopened')
    if rows(root / 'reopen') != native_rows:
        raise SystemExit('the candidate changed a download row it reopened')

    differences = [f'{name}: replies differ: native {value} candidate {seen["candidate"].get(name)}'
                   for name, value in seen['native'].items() if seen['candidate'].get(name) != value]
    for url in sorted(native_rows.keys() | candidate_rows.keys()):
        native, candidate = native_rows.get(url), candidate_rows.get(url)
        if native is None or candidate is None:
            differences.append(f'{url}: row only in the {"candidate" if native is None else "frozen browser"}')
        elif native != candidate:
            differing = {name: (value, candidate[name]) for name, value in native.items() if candidate[name] != value}
            differences.append(f'{url}: (native, candidate) {json.dumps(differing)}')
    if differences:
        print('\n'.join(differences), file=sys.stderr)
        raise SystemExit(f'{len(differences)} download outcomes differ from the frozen browser')
    print(f'{len(native_rows)} download rows match the frozen browser and reopen in both directions', file=sys.stderr)


if __name__ == '__main__':
    run_interruptible(main)
