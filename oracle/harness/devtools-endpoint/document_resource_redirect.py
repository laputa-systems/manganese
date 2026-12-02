"""Compare Fetch redirects and credential fields at a loopback origin."""

from __future__ import annotations

import json
import sys
from contextlib import ExitStack
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread

from document_cache_restart import browser_session, fixture
from document_referrer import stop

DOCUMENT = 'http://forms.test/document?source=1'
SITE = 'http://forms.test'


def probe(browser: Path | None, scratch: Path) -> None:
    with TemporaryDirectory(prefix='resource-redirect-', dir=scratch) as directory, ExitStack() as cleanup:
        root = Path(directory)
        fixture.LOG = root / 'relays.jsonl'
        fixture.READY = root / 'unused-readiness'
        requests: list[tuple[str, str, str, str | None, str | None, str | None, str | None, bytes]] = []

        class Origin(fixture.HTTP):
            def request(self) -> None:
                body = self.rfile.read(int(self.headers.get('Content-Length', '0')))
                host = self.headers['Host']
                origin = self.headers.get('Origin')
                if self.path.startswith('/redirect/'):
                    requests.append((host, self.command, self.path, origin, self.headers.get('Referer'),
                                     self.headers.get('Authorization'), self.headers.get('Content-Type'), body))
                redirects = {
                    '/redirect/follow': (302, 'http://frame.test/redirect/middle'),
                    '/redirect/middle': (302, SITE + '/redirect/final'),
                    '/redirect/manual': (302, 'http://frame.test/redirect/unexpected'),
                    '/redirect/error': (302, 'http://frame.test/redirect/unexpected'),
                    '/redirect/same-origin': (302, 'http://frame.test/redirect/unexpected'),
                    '/redirect/no-cors': (302, 'http://frame.test/redirect/opaque-middle'),
                    '/redirect/opaque-middle': (302, SITE + '/redirect/opaque-final'),
                    '/redirect/preserve': (307, '/redirect/preserved'),
                }
                response = b'resource'
                if redirect := redirects.get(self.path):
                    self.send_response(redirect[0])
                    self.send_header('Location', redirect[1])
                    response = b''
                    if self.path == '/redirect/follow':
                        self.send_header('Referrer-Policy', 'origin')
                else:
                    self.send_response(200)
                if origin is not None:
                    self.send_header('Access-Control-Allow-Origin', origin)
                self.send_header('Content-Type', 'text/plain')
                self.send_header('Content-Length', str(len(response)))
                self.send_header('Cache-Control', 'no-store')
                self.end_headers()
                self.wfile.write(response)

            do_GET = request
            do_POST = request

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
                raise ValueError('the candidate did not complete the resource redirects')
        else:
            with browser_session(browser, root / 'profile', root / 'disk', address) as client:
                page = client.page()
                client.send('Page.enable', session=page, timeout=5)
                client.send('Page.navigate', {'url': DOCUMENT}, session=page, timeout=5)
                client.wait_event('Page.loadEventFired', session=page, timeout=5)
                cases = [
                    ('follow', {'method': 'POST', 'headers': {'Content-Type': 'text/plain', 'Authorization': 'Bearer fixture'},
                                'body': 'discarded'}, ['cors', 200, 'resource']),
                    ('manual', {'redirect': 'manual'}, ['opaqueredirect', 0, '']),
                    ('error', {'redirect': 'error'}, 'TypeError'),
                    ('same-origin', {'mode': 'same-origin'}, 'TypeError'),
                    ('no-cors', {'mode': 'no-cors'}, ['opaque', 0, '']),
                    ('preserve', {'method': 'POST', 'headers': {'Content-Type': 'text/plain'}, 'body': 'kept'}, ['basic', 200, 'resource']),
                ]
                for path, init, expected in cases:
                    target = f'{SITE}/redirect/{path}'
                    source = (f'fetch({json.dumps(target)}, {json.dumps(init)})'
                              '.then(async r => [r.type,r.status,await r.text()]).catch(e => e.name)')
                    result = client.evaluate(page, source, timeout=5)
                    if result != expected:
                        raise ValueError(f'{path}: expected {expected}, got {result}')
        expected_requests = [
            ('forms.test', 'POST', '/redirect/follow', SITE, DOCUMENT, 'Bearer fixture', 'text/plain', b'discarded'),
            ('frame.test', 'GET', '/redirect/middle', SITE, SITE + '/', None, None, b''),
            ('forms.test', 'GET', '/redirect/final', 'null', SITE + '/', None, None, b''),
            ('forms.test', 'GET', '/redirect/manual', None, DOCUMENT, None, None, b''),
            ('forms.test', 'GET', '/redirect/error', None, DOCUMENT, None, None, b''),
            ('forms.test', 'GET', '/redirect/same-origin', None, DOCUMENT, None, None, b''),
            ('forms.test', 'GET', '/redirect/no-cors', None, DOCUMENT, None, None, b''),
            ('frame.test', 'GET', '/redirect/opaque-middle', None, SITE + '/', None, None, b''),
            ('forms.test', 'GET', '/redirect/opaque-final', None, SITE + '/', None, None, b''),
            ('forms.test', 'POST', '/redirect/preserve', SITE, DOCUMENT, None, 'text/plain', b'kept'),
            ('forms.test', 'POST', '/redirect/preserved', SITE, DOCUMENT, None, 'text/plain', b'kept'),
        ]
        if requests != expected_requests:
            raise ValueError(f'expected {expected_requests}, received {requests}')


if __name__ == '__main__':
    if len(sys.argv) != 3:
        raise SystemExit('usage: document_resource_redirect.py HYDROGEN_CHROME|--candidate SCRATCH_DIRECTORY')
    browser = None if sys.argv[1] == '--candidate' else Path(sys.argv[1]).resolve(strict=True)
    probe(browser, Path(sys.argv[2]).resolve(strict=True))
