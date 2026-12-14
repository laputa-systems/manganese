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
import sqlite3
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
from witness_signals import run_interruptible

BASE = 'http://localhost'
HELD_WAIT = 0.7
QUIET = 1.5


class Origin(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self, cases: dict[str, Case]) -> None:
        super().__init__(('127.0.0.1', 0), Handler)
        self.cases = cases
        self.requests: dict[str, int] = {}
        self.release: dict[str, threading.Event] = {}

    def handle_error(self, request: object, client_address: object) -> None:
        if not isinstance(sys.exception(), ConnectionError):
            super().handle_error(request, client_address)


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


def observe(client: Cdp, origin: Origin, path: str, download_events: bool) -> dict[str, Any]:
    """One navigation of a fresh page, reduced to what a debugger learns about its response."""
    case = origin.cases[path]
    page = client.page()
    target = client.send('Target.getTargetInfo', session=page)['targetInfo']['targetId']
    client.send('Network.enable', session=page)
    client.events.clear()
    if case.held_after is not None:
        origin.release[path] = threading.Event()
    client.next_id += 1
    navigation = client.next_id
    client.socket.send_text(json.dumps({'id': navigation, 'method': 'Page.navigate',
                                        'params': {'url': BASE + path}, 'sessionId': page}))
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
            seen['response'] = {key: response.get(key) for key in ('status', 'mimeType', 'fromDiskCache')}
        elif method in ('Network.loadingFinished', 'Network.loadingFailed') and message.get('sessionId') == page:
            seen['terminal'] = params.get('errorText', 'finished')
        elif method == 'Browser.downloadWillBegin' and params.get('url') == BASE + path:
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
    """The MIME types recorded for downloads made under a download policy. The frozen browser also
    records downloads made before a debugger sets one, which the candidate does not."""
    with closing(sqlite3.connect((profile / 'Default/History').absolute().as_uri() + '?mode=ro', uri=True)) as database:
        rows = database.execute('SELECT url, mime_type, original_mime_type FROM downloads '
                                'JOIN downloads_url_chains USING(id) WHERE chain_index = 0')
        found: dict[str, list[list[str]]] = {}
        for url, mime, original in rows:
            if not (path := urlsplit(url).path).startswith('/sniff/'):
                found.setdefault(path, []).append([mime, original])
    return {path: sorted(values) for path, values in sorted(found.items())}


def paths(prefix: str, cases: list[Case]) -> dict[str, Case]:
    return {f'/{prefix}/{index}/{case.leaf}': case for index, case in enumerate(cases)}


def exercise(lane: str, profile: Path, disk: Path, hydrogen: Path | None,
             relay: str, origin: Origin) -> dict[str, Any]:
    live, cached = LANES[lane]
    ordinary, policy, stored = paths('sniff', live), paths('policy', live), paths('stored', cached)
    origin.cases = ordinary | policy | stored
    seen: dict[str, Any] = {}

    def session() -> Any:
        return browser_session(hydrogen, profile, disk, relay, disable_features=('HttpsUpgrades',))

    def visit(client: Cdp, label: str, cases: dict[str, Case], download_events: bool = True) -> None:
        for path, case in cases.items():
            try:
                seen[f'{label}: {case.name}'] = observe(client, origin, path, download_events)
            except (TimeoutError, CdpError) as error:
                seen[f'{label}: {case.name}'] = {'failed': str(error)}

    with session() as client:
        visit(client, 'ordinary', ordinary, download_events=False)
        client.send('Browser.setDownloadBehavior', {'behavior': 'deny', 'eventsEnabled': True})
        visit(client, 'download policy', policy)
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
                fixture.Socks.http_address = origin.server_address
                with fixture.Server(('127.0.0.1', 0), fixture.Socks) as relay:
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
