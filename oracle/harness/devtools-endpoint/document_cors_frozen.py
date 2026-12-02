"""Run cross-origin Fetch policy cases in the native frozen Hydrogen browser."""

from __future__ import annotations

import json
import sys
from contextlib import ExitStack
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread

from document_cache_restart import browser_session, fixture
from document_referrer import stop

ORIGIN = 'http://forms.test'


def probe(browser: Path | None, scratch: Path) -> None:
    with TemporaryDirectory(prefix='cors-frozen-', dir=scratch) as directory, ExitStack() as cleanup:
        root = Path(directory)
        fixture.LOG = root / 'relays.jsonl'
        fixture.READY = root / 'unused-readiness'
        routed: list[tuple[str, str, str | None, str | None, str | None]] = []

        class Origin(fixture.HTTP):
            def send_fixture(self, status: int, body: bytes) -> None:
                if self.path.startswith('/cors/'):
                    routed.append((self.command, self.path, self.headers.get('Origin'),
                                   self.headers.get('Access-Control-Request-Method'),
                                   self.headers.get('Access-Control-Request-Headers')))
                self.send_response(status)
                if self.path.startswith('/cors/simple') or self.path == '/cors/authorization':
                    self.send_header('Access-Control-Allow-Origin', '*')
                elif self.path.startswith('/cors/'):
                    self.send_header('Access-Control-Allow-Origin', ORIGIN)
                self.send_header('Access-Control-Allow-Credentials', 'true')
                if self.command == 'OPTIONS':
                    self.send_header('Access-Control-Allow-Methods', 'PATCH')
                    if self.path == '/cors/authorization':
                        self.send_header('Access-Control-Allow-Headers', '*')
                    else:
                        self.send_header('Access-Control-Allow-Headers', 'X-Allowed' if self.path == '/cors/allow' else 'X-Unrelated')
                self.send_header('Content-Type', 'text/plain')
                self.send_header('Content-Length', str(len(body)))
                self.send_header('Cache-Control', 'no-store')
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self) -> None:
                self.send_fixture(200, b'fixture')

            def do_PATCH(self) -> None:
                self.send_fixture(200, b'fixture')

            def do_OPTIONS(self) -> None:
                self.send_fixture(204, b'')

        origin = cleanup.enter_context(fixture.Server(('127.0.0.1', 0), Origin))
        relay = cleanup.enter_context(fixture.Server(('127.0.0.1', 0), fixture.Socks))
        fixture.Socks.http_address = origin.server_address
        for server in (origin, relay):
            worker = Thread(target=server.serve_forever)
            worker.start()
            cleanup.callback(stop, server, worker)
        address = f'127.0.0.1:{relay.server_address[1]}'
        if browser is None:
            print(address, flush=True)
            if input() != 'done':
                raise ValueError('the candidate did not complete the CORS cases')
        else:
            with browser_session(browser, root / 'profile', root / 'disk', address) as client:
                page = client.page()
                client.send('Page.enable', session=page, timeout=5)
                client.send('Page.navigate', {'url': ORIGIN + '/'}, session=page, timeout=5)
                client.wait_event('Page.loadEventFired', session=page, timeout=5)
                cases = [
                    ('simple-omit', {'credentials': 'omit'}, True),
                    ('simple-include', {'credentials': 'include'}, False),
                    ('allow', {'method': 'PATCH', 'headers': {'X-Allowed': 'fixture'}}, True),
                    ('deny', {'method': 'PATCH', 'headers': {'X-Allowed': 'fixture'}}, False),
                    ('authorization', {'method': 'PATCH', 'headers': {'Authorization': 'Bearer fixture'}}, True),
                ]
                for path, init, fetch_succeeds in cases:
                    url = f'http://frame.test/cors/{path}'
                    expression = f'fetch({json.dumps(url)}, {json.dumps(init)}).then(r => r.text()).catch(e => e.name)'
                    result = client.evaluate(page, expression, timeout=5)
                    if result != ('fixture' if fetch_succeeds else 'TypeError'):
                        raise ValueError(f'{path}: unexpected Fetch result {result}, requests {routed}')
        expected = [
            ('GET', '/cors/simple-omit', ORIGIN, None, None),
            ('GET', '/cors/simple-include', ORIGIN, None, None),
            ('OPTIONS', '/cors/allow', ORIGIN, 'PATCH', 'x-allowed'),
            ('PATCH', '/cors/allow', ORIGIN, None, None),
            ('OPTIONS', '/cors/deny', ORIGIN, 'PATCH', 'x-allowed'),
            ('OPTIONS', '/cors/authorization', ORIGIN, 'PATCH', 'authorization'),
            ('PATCH', '/cors/authorization', ORIGIN, None, None),
        ]
        if routed != expected:
            raise ValueError(f'expected {expected}, received {routed}')


if __name__ == '__main__':
    if len(sys.argv) != 3:
        raise SystemExit('usage: document_cors_frozen.py HYDROGEN_CHROME|--candidate SCRATCH_DIRECTORY')
    browser = None if sys.argv[1] == '--candidate' else Path(sys.argv[1]).resolve(strict=True)
    probe(browser, Path(sys.argv[2]).resolve(strict=True))
