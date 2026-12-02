"""Compare Fetch redirects and credential fields at a loopback origin."""

from __future__ import annotations

import json
import sys
from contextlib import ExitStack
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Event, Lock, Thread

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
        extra_requests: list[str] = []
        releases = {name: Event() for name in ('follow', 'manual', 'error', 'missing', 'missing-manual')}
        held = {name: False for name in releases}
        finished = {name: Event() for name in releases}
        next_before_release = {name: False for name in releases}
        lock = Lock()

        class Origin(fixture.HTTP):
            def request(self) -> None:
                body = self.rfile.read(int(self.headers.get('Content-Length', '0')))
                host = self.headers['Host']
                origin = self.headers.get('Origin')
                if self.path.startswith('/body-probe/'):
                    path = self.path.removeprefix('/body-probe/')
                    with lock:
                        extra_requests.append(path)
                    if path.startswith('release/'):
                        mode = path.removeprefix('release/')
                        with lock:
                            next_before_release[mode] = mode != 'follow' or 'held-final' in extra_requests
                        releases[mode].set()
                        self.send_response(204)
                        self.send_header('Content-Length', '0')
                        self.end_headers()
                        return
                    if path.startswith(('held-', 'truncated-')) and path not in ('held-final', 'truncated-final'):
                        mode = path.split('-', 1)[1]
                        self.send_response(302)
                        if not mode.startswith('missing'):
                            self.send_header('Location', '/body-probe/' + ('held-final' if path.startswith('held-') else 'truncated-final'))
                        self.send_header('Content-Length', '64')
                        self.send_header('Content-Type', 'text/plain')
                        self.send_header('Cache-Control', 'no-store')
                        self.send_header('Connection', 'close')
                        self.end_headers()
                        self.wfile.write(b'old')
                        self.wfile.flush()
                        if path.startswith('held-'):
                            try:
                                held[mode] = releases[mode].wait(8)
                                if held[mode]:
                                    try:
                                        self.wfile.write(b'x' * 61)
                                        self.wfile.flush()
                                    except (BrokenPipeError, ConnectionResetError):
                                        pass
                            finally:
                                finished[mode].set()
                        self.close_connection = True
                        return
                    if path.startswith('empty-location-'):
                        with lock:
                            first = extra_requests.count(path) == 1
                        self.send_response(302 if first else 200)
                        if first:
                            self.send_header('Location', '')
                        response = b'original' if first else b'resource'
                    elif path in ('missing-location', 'malformed-location', 'duplicate-location'):
                        self.send_response(302)
                        if path == 'malformed-location':
                            self.send_header('Location', 'http://[::1')
                        elif path == 'duplicate-location':
                            self.send_header('Location', '/body-probe/duplicate-one')
                            self.send_header('Location', '/body-probe/duplicate-two')
                        response = b'original'
                    else:
                        self.send_response(200)
                        response = b'resource'
                    self.send_header('Content-Type', 'text/plain')
                    self.send_header('Content-Length', str(len(response)))
                    self.send_header('Cache-Control', 'no-store')
                    self.end_headers()
                    self.wfile.write(response)
                    return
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
                for disposition in ('held', 'truncated'):
                    for mode in ('follow', 'manual', 'error'):
                        target = f'{SITE}/body-probe/{disposition}-{mode}'
                        source = (f'(async () => {{const value = await fetch({json.dumps(target)}, {{redirect:{json.dumps(mode)}}})'
                                  '.then(async r => [r.type,r.status,await r.text()]).catch(e => e.name);'
                                  + (f'await fetch({json.dumps(SITE + "/body-probe/release/" + mode)});' if disposition == 'held' else '')
                                  + 'return value;})()')
                        result = client.evaluate(page, source, timeout=12)
                        expected = {'follow': ['basic', 200, 'resource'], 'manual': ['opaqueredirect', 0, ''], 'error': 'TypeError'}[mode]
                        if result != expected:
                            raise ValueError(f'{disposition}-{mode}: expected {expected}, got {result}')
                for disposition in ('held', 'truncated'):
                    target = f'{SITE}/body-probe/{disposition}-missing'
                    source = (f'(async () => {{const response = await fetch({json.dumps(target)});'
                              + (f'await fetch({json.dumps(SITE + "/body-probe/release/missing")});' if disposition == 'held' else '')
                              + 'return [response.type,response.status,await response.text().catch(e => e.name)];})()')
                    result = client.evaluate(page, source, timeout=12)
                    expected = ['basic', 302, 'old' + 'x' * 61] if disposition == 'held' else ['basic', 302, 'TypeError']
                    if result != expected:
                        raise ValueError(f'{disposition}-missing: expected {expected}, got {result}')
                for disposition in ('held', 'truncated'):
                    target = f'{SITE}/body-probe/{disposition}-missing-manual'
                    source = (f'(async () => {{const value = await fetch({json.dumps(target)}, {{redirect:"manual"}})'
                              '.then(async r => [r.type,r.status,await r.text()]).catch(e => e.name);'
                              + (f'await fetch({json.dumps(SITE + "/body-probe/release/missing-manual")});' if disposition == 'held' else '')
                              + 'return value;})()')
                    result = client.evaluate(page, source, timeout=12)
                    if result != ['opaqueredirect', 0, '']:
                        raise ValueError(f'{disposition}-missing-manual: {result!r}')
                for mode in ('follow', 'manual', 'error'):
                    target = f'{SITE}/body-probe/empty-location-{mode}'
                    source = (f'fetch({json.dumps(target)}, {{redirect:{json.dumps(mode)}}})'
                              '.then(async r => [r.type,r.status,await r.text()]).catch(e => e.name)')
                    result = client.evaluate(page, source, timeout=5)
                    expected = ['opaqueredirect', 0, ''] if mode == 'manual' else ['basic', 302, 'original']
                    if result != expected:
                        raise ValueError(f'empty-location/{mode}: expected {expected}, got {result}')
                for name in ('missing-location', 'malformed-location', 'duplicate-location'):
                    for mode in ('follow', 'manual', 'error'):
                        target = f'{SITE}/body-probe/{name}'
                        source = (f'fetch({json.dumps(target)}, {{redirect:{json.dumps(mode)}}})'
                                  '.then(async r => [r.type,r.status,await r.text()]).catch(e => e.name)')
                        result = client.evaluate(page, source, timeout=5)
                        if name == 'missing-location':
                            expected = ['opaqueredirect', 0, ''] if mode == 'manual' else ['basic', 302, 'original']
                        else:
                            expected = 'TypeError'
                        if result != expected:
                            raise ValueError(f'{name}/{mode}: expected {expected}, got {result}')
                if not all(event.wait(2) for event in finished.values()):
                    raise TimeoutError('held response handlers did not finish')
                if not all(held.values()) or not all(next_before_release.values()):
                    raise ValueError(f'held redirect completed only after release: held={held!r}, order={next_before_release!r}')
                expected_extra = [
                    'held-follow', 'held-final', 'release/follow', 'held-manual', 'release/manual', 'held-error', 'release/error',
                    'truncated-follow', 'truncated-final', 'truncated-manual', 'truncated-error',
                    'held-missing', 'release/missing', 'truncated-missing',
                    'held-missing-manual', 'release/missing-manual', 'truncated-missing-manual',
                    'empty-location-follow', 'empty-location-manual', 'empty-location-error',
                    *(['missing-location'] * 3), *(['malformed-location'] * 3), *(['duplicate-location'] * 3),
                ]
                if extra_requests != expected_extra:
                    raise ValueError(f'expected body probe requests {expected_extra!r}, got {extra_requests!r}')
                print('matched held and truncated 302 bodies across redirect modes and location errors', flush=True)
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
