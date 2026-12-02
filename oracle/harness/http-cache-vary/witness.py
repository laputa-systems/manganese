"""Verify cookie-varying document cache entries across browser restarts."""

from __future__ import annotations

import argparse
from contextlib import ExitStack
from pathlib import Path
import sys
from threading import Thread

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'devtools-endpoint'))
from document_cache_restart import Cdp, browser_session, check, fixture
from witness_signals import run_interruptible


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog='Ctrl-C closes the browser and exits by SIGINT.')
    parser.add_argument('root', type=Path, help='isolated scratch directory for the profile and cache')
    parser.add_argument('--frozen-browser', type=Path, help='extracted Hydrogen chrome executable')
    parser.add_argument('--all-frozen', action='store_true', help='use frozen Chromium for every session')
    args = parser.parse_args()
    if args.all_frozen and args.frozen_browser is None:
        parser.error('--all-frozen requires --frozen-browser')
    root = args.root.resolve(strict=True)
    profile, disk = root / 'profile', root / 'disk'
    fixture.LOG = root / 'relays.jsonl'
    requests: list[tuple[str, str | None]] = []

    class Origin(fixture.HTTP):
        protocol_version = 'HTTP/1.1'

        def do_GET(self) -> None:
            cookie = self.headers.get('Cookie')
            if self.path not in ('/vary', '/vary/choose/a', '/vary/choose/b'):
                self.send_error(404)
                return
            requests.append((self.path, cookie))
            if self.path == '/vary':
                body = f'body:{cookie}'.encode('ascii')
            else:
                body = b'chosen'
            self.send_response(200, 'Fine')
            self.send_header('Content-Type', 'text/plain')
            self.send_header('Content-Length', str(len(body)))
            self.send_header('Connection', 'close')
            if self.path == '/vary':
                self.send_header('Cache-Control', 'max-age=3600')
                self.send_header('Vary', 'Cookie')
            else:
                self.send_header('Cache-Control', 'no-store')
                self.send_header('Set-Cookie', f'representation={self.path[-1]}; Max-Age=3600; Path=/vary')
            self.end_headers()
            self.wfile.write(body)

    def stop_server(server: fixture.Server, worker: Thread) -> None:
        server.shutdown()
        worker.join()

    with ExitStack() as cleanup:
        origin = cleanup.enter_context(fixture.Server(('127.0.0.1', 0), Origin))
        socks = cleanup.enter_context(fixture.Server(('127.0.0.1', 0), fixture.Socks))
        fixture.Socks.http_address = origin.server_address
        for server in (origin, socks):
            worker = Thread(target=server.serve_forever)
            worker.start()
            cleanup.callback(stop_server, server, worker)
        relay = f'127.0.0.1:{socks.server_address[1]}'
        print(relay, flush=True)

        def visit(client: Cdp, path: str, cached: bool, body: str, expected: list[tuple[str, str | None]]) -> None:
            check(client, path, cached, body)
            if requests != expected:
                raise ValueError(f'expected origin requests {expected}, got {requests}')

        first = [('/vary/choose/a', None), ('/vary', 'representation=a')]
        second = first + [('/vary/choose/b', 'representation=a'), ('/vary', 'representation=b')]
        third = second + [('/vary/choose/a', 'representation=b'), ('/vary', 'representation=a')]
        with browser_session(args.frozen_browser, profile, disk, relay) as client:
            visit(client, 'vary/choose/a', False, 'chosen', first[:1])
            visit(client, 'vary', False, 'body:representation=a', first)
        with browser_session(args.frozen_browser if args.all_frozen else None, profile, disk, relay) as client:
            visit(client, 'vary', True, 'body:representation=a', first)
            visit(client, 'vary/choose/b', False, 'chosen', second[:-1])
            visit(client, 'vary', False, 'body:representation=b', second)
        with browser_session(args.frozen_browser, profile, disk, relay) as client:
            visit(client, 'vary', True, 'body:representation=b', second)
            visit(client, 'vary/choose/a', False, 'chosen', third[:-1])
            visit(client, 'vary', False, 'body:representation=a', third)


if __name__ == '__main__':
    run_interruptible(main)
