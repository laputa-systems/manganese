"""Verify document cache reuse and clearing across browser restarts."""

from __future__ import annotations

import argparse
from collections.abc import Iterator
from contextlib import ExitStack, contextmanager, nullcontext
from pathlib import Path
import os
import subprocess
import sys
from threading import Thread
from time import monotonic, sleep

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'launch'))
import appliance
from cdp import Cdp
from contract import fixture


@contextmanager
def frozen_browser(browser: Path, profile: Path, disk: Path, relay: str, *, disable_features: tuple[str, ...] = ()) -> Iterator[Cdp]:
    switches = [switch for switch in appliance.HEADLESS_SWITCHES if not switch.startswith('--disk-cache-dir=')]
    if disable_features:
        switches = [f'{switch},{",".join(disable_features)}' if switch.startswith('--disable-features=') else switch
                    for switch in switches]
    args = [
        browser, *switches, '--no-sandbox', '--no-first-run', '--no-default-browser-check',
        '--remote-debugging-port=0', f'--user-data-dir={profile}', f'--disk-cache-dir={disk}',
        f'--proxy-server=socks5://{relay}', '--proxy-bypass-list=<-loopback>', 'about:blank',
    ]
    active_port = profile / 'DevToolsActivePort'
    active_port.unlink(missing_ok=True)
    with subprocess.Popen(args, stdout=subprocess.DEVNULL, env={**os.environ, 'LD_LIBRARY_PATH': str(browser.parent / 'lib')}) as process:
        try:
            until = monotonic() + 10
            while monotonic() < until and process.poll() is None:
                if active_port.is_file() and (ports := active_port.read_text().splitlines()):
                    yield Cdp.connect_when_ready(f'http://127.0.0.1:{ports[0]}', deadline_seconds=5)
                    if process.wait(timeout=8) != 0:
                        raise RuntimeError('frozen Chromium exited unsuccessfully')
                    return
                sleep(0.02)
            raise RuntimeError('frozen Chromium did not publish its DevTools port')
        finally:
            if process.poll() is None:
                process.kill()


@contextmanager
def browser_session(browser: Path | None, profile: Path, disk: Path, relay: str, *, disable_features: tuple[str, ...] = ()) -> Iterator[Cdp]:
    if browser is None:
        print('start', flush=True)
        launch = nullcontext(Cdp.connect(input()))
    else:
        launch = frozen_browser(browser, profile, disk, relay, disable_features=disable_features)
    with launch as client:
        try:
            yield client
        finally:
            try:
                client.send('Browser.close', timeout=3)
            finally:
                client.close()
    if browser is None:
        print('closed', flush=True)


def check(client: Cdp, path: str, from_cache: bool, body: str) -> None:
    page = client.page()
    client.send('Network.enable', session=page, timeout=5)
    navigate = client.send('Page.navigate', {'url': f'http://forms.test/{path}'}, session=page, timeout=5)
    response = client.wait_event('Network.responseReceived', session=page, timeout=5)
    finished = client.wait_event('Network.loadingFinished', session=page, timeout=5)
    loader = navigate.get('loaderId')
    headers = response.get('response')
    if not isinstance(loader, str) or not isinstance(headers, dict):
        raise ValueError(f'{path}: missing CDP loader or response')
    content = client.send('Network.getResponseBody', {'requestId': loader}, session=page, timeout=5)
    actual = (response.get('requestId'), finished.get('requestId'), headers.get('status'), headers.get('statusText'),
              headers.get('fromDiskCache'), content)
    expected = (loader, loader, 200, 'Fine', from_cache, {'body': body, 'base64Encoded': False})
    if actual != expected:
        raise ValueError(f'{path}: expected {expected}, got {actual}')


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('root', type=Path, help='isolated scratch directory for the profile and cache')
    parser.add_argument('--frozen-browser', type=Path, help='extracted Hydrogen chrome executable')
    args = parser.parse_args()
    root = args.root.resolve(strict=True)
    profile, disk = root / 'profile', root / 'disk'
    fixture.LOG = root / 'relays.jsonl'
    requests: list[str] = []

    class Origin(fixture.HTTP):
        protocol_version = 'HTTP/1.1'

        def do_GET(self) -> None:
            if self.path not in ('/first', '/second'):
                self.send_error(404)
                return
            requests.append(self.path)
            body = f'{self.path[1:]}-{len(requests)}'.encode('ascii')
            self.send_response(200, 'Fine')
            self.send_header('Cache-Control', 'max-age=3600')
            self.send_header('Content-Type', 'text/plain')
            self.send_header('Content-Length', str(len(body)))
            self.send_header('Connection', 'close')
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
        with browser_session(args.frozen_browser, profile, disk, relay) as client:
            check(client, 'first', False, 'first-1')
        with browser_session(None, profile, disk, relay) as client:
            check(client, 'first', True, 'first-1')
            page = client.page()
            client.send('Network.clearBrowserCache', session=page, timeout=5)
            check(client, 'second', False, 'second-2')
        with browser_session(args.frozen_browser, profile, disk, relay) as client:
            check(client, 'second', True, 'second-2')
            check(client, 'first', False, 'first-3')
        expected = ['/first', '/second', '/first']
        if requests != expected:
            raise ValueError(f'expected origin requests {expected}, got {requests}')


if __name__ == '__main__':
    main()
