"""Check navigation referrers at the origin through the appliance SOCKS fixture."""

from __future__ import annotations

import sys
from contextlib import ExitStack
from pathlib import Path
from threading import Thread

from document_cache_restart import Cdp, browser_session, fixture
from cdp import CdpError

SOURCE = 'http://user:password@forms.test/source?q=1#fragment'
PATH_REFERRER = 'http://forms.test/source?q=1'
ORIGIN_REFERRER = 'http://forms.test/'
HEADER_ORDER = ['Host', 'Connection', 'Upgrade-Insecure-Requests', 'User-Agent', 'Accept']


def check(browser: Cdp) -> list[tuple[str, str, str | None]]:
    page = browser.page()
    cases = [
        ('forms.test', 'absent', {}, None),
        ('forms.test', 'same', {'referrer': SOURCE}, PATH_REFERRER),
        ('frame.test', 'cross', {'referrer': SOURCE}, ORIGIN_REFERRER),
        ('frame.test', 'unsafe', {'referrer': SOURCE, 'referrerPolicy': 'unsafeUrl'}, PATH_REFERRER),
        ('frame.test', 'same-policy', {'referrer': SOURCE, 'referrerPolicy': 'sameOrigin'}, None),
        ('forms.test', 'file', {'referrer': 'file:///private', 'referrerPolicy': 'unsafeUrl'}, None),
        ('forms.test', 'downgrade', {'referrer': 'https://forms.test/private'}, None),
        ('forms.test', 'redirect', {'referrer': SOURCE}, PATH_REFERRER),
    ]
    observed: list[tuple[str, str, str | None]] = []
    for host, path, options, referrer in cases:
        result = browser.send('Page.navigate', {'url': f'http://{host}/probe/{path}', **options}, session=page, timeout=5)
        if 'errorText' in result:
            raise ValueError(f'{path}: navigation failed: {result}')
        observed.append((host, '/probe/' + path, referrer))
    observed.extend([('frame.test', '/probe/relay', ORIGIN_REFERRER), ('forms.test', '/probe/end', ORIGIN_REFERRER)])
    try:
        browser.send('Page.navigate', {'url': 'http://forms.test/probe/invalid', 'referrerPolicy': 'unknown'}, session=page, timeout=5)
    except CdpError as error:
        if error.error != {'code': -32602, 'message': 'Invalid referrerPolicy'}:
            raise
    else:
        raise ValueError('an unknown referrer policy was accepted')
    return observed


def stop(server: fixture.Server, worker: Thread) -> None:
    server.shutdown()
    worker.join()


def probe(root: Path, frozen: Path | None) -> None:
    requests: list[tuple[str, str, str | None, list[str]]] = []
    fixture.LOG = root / 'relays.jsonl'
    fixture.READY = root / 'unused-readiness'

    class Origin(fixture.HTTP):
        def do_GET(self) -> None:
            if self.path.startswith('/probe/'):
                requests.append((self.headers['Host'], self.path, self.headers.get('Referer'),
                                 [name for name, _ in self.headers.raw_items()]))
            if self.path == '/probe/redirect':
                self.send_response(302)
                self.send_header('Location', 'http://frame.test/probe/relay')
                self.send_header('Referrer-Policy', 'unknown, same-origin')
                self.send_header('Referrer-Policy', 'origin, unknown')
                body = b''
            elif self.path == '/probe/relay':
                self.send_response(302)
                self.send_header('Location', 'http://forms.test/probe/end')
                self.send_header('Referrer-Policy', 'unsafe-url')
                body = b''
            else:
                self.send_response(200)
                self.send_header('Content-Type', 'text/plain')
                body = b'ok'
            self.send_header('Content-Length', str(len(body)))
            self.send_header('Cache-Control', 'no-store')
            self.end_headers()
            self.wfile.write(body)

    with ExitStack() as cleanup:
        origin = cleanup.enter_context(fixture.Server(('127.0.0.1', 0), Origin))
        relay = cleanup.enter_context(fixture.Server(('127.0.0.1', 0), fixture.Socks))
        fixture.Socks.http_address = origin.server_address
        for server in (origin, relay):
            worker = Thread(target=server.serve_forever)
            worker.start()
            cleanup.callback(stop, server, worker)
        address = f'127.0.0.1:{relay.server_address[1]}'
        if frozen is None:
            print(address, flush=True)
        with browser_session(frozen, root / 'profile', root / 'disk', address) as browser:
            expected = check(browser)
        expected_wire = [(host, path, referrer, HEADER_ORDER + (['Referer'] if referrer else []) + ['Accept-Encoding', 'Accept-Language'])
                         for host, path, referrer in expected]
        if requests != expected_wire:
            raise ValueError(f'wrong request headers\nexpected {expected_wire}\nreceived {requests}')


if __name__ == '__main__':
    if len(sys.argv) not in (2, 3):
        raise SystemExit('usage: document_referrer.py SCRATCH_DIRECTORY [HYDROGEN_CHROME]')
    probe(Path(sys.argv[1]).resolve(strict=True), Path(sys.argv[2]).resolve(strict=True) if len(sys.argv) == 3 else None)
