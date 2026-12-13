"""Verify document cache reuse and clearing across browser restarts."""

from __future__ import annotations

import argparse
from collections.abc import Iterator
from contextlib import ExitStack, contextmanager, nullcontext
import gzip
from pathlib import Path
import os
from random import Random
import signal
from string import ascii_letters, digits
import subprocess
import sys
from threading import Thread
from time import monotonic, sleep
import zlib

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'launch'))
import appliance
from cdp import Cdp
from contract import fixture
from witness_signals import run_interruptible


@contextmanager
def frozen_browser(browser: Path, profile: Path, disk: Path, relay: str, *, disable_features: tuple[str, ...] = (),
                   disk_size: int | None = None, net_log: Path | None = None) -> Iterator[Cdp]:
    switches = [switch for switch in appliance.HEADLESS_SWITCHES if not switch.startswith('--disk-cache-dir=')]
    if disable_features:
        switches = [f'{switch},{",".join(disable_features)}' if switch.startswith('--disable-features=') else switch
                    for switch in switches]
    if disk_size is not None:
        switches = [switch for switch in switches if not switch.startswith('--disk-cache-size=')]
        switches.append(f'--disk-cache-size={disk_size}')
    args = [
        browser, *switches, '--no-sandbox', '--no-first-run', '--no-default-browser-check',
        '--remote-debugging-port=0', f'--user-data-dir={profile}', f'--disk-cache-dir={disk}',
        f'--proxy-server=socks5://{relay}', '--proxy-bypass-list=<-loopback>',
    ]
    if net_log is not None:
        args.extend((f'--log-net-log={net_log}', '--net-log-capture-mode=IncludeSensitive'))
    args.append('about:blank')
    active_port = profile / 'DevToolsActivePort'
    active_port.unlink(missing_ok=True)
    with subprocess.Popen(args, stdout=subprocess.DEVNULL, start_new_session=True,
                          env={**os.environ, 'LD_LIBRARY_PATH': str(browser.parent / 'lib')}) as process:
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
                os.killpg(process.pid, signal.SIGKILL)


@contextmanager
def browser_session(browser: Path | None, profile: Path, disk: Path, relay: str, *, disable_features: tuple[str, ...] = (),
                    disk_size: int | None = None, net_log: Path | None = None, displace_cache: bool = False) -> Iterator[Cdp]:
    if browser is None:
        print('start-displaced-cache' if displace_cache else 'start', flush=True)
        launch = nullcontext(Cdp.connect(input()))
    else:
        launch = frozen_browser(browser, profile, disk, relay, disable_features=disable_features, disk_size=disk_size, net_log=net_log)
    with launch as client:
        try:
            yield client
            client.send('Browser.close')
        finally:
            client.close()
    if browser is None:
        print('closed', flush=True)


def check(client: Cdp, path: str, from_cache: bool, body: str, *, encoded_length: int | None = None,
          content_encoding: str = 'gzip') -> None:
    page = client.page()
    client.send('Network.enable', session=page)
    navigate = client.send('Page.navigate', {'url': f'http://forms.test/{path}'}, session=page)
    response = client.wait_event('Network.responseReceived', session=page)
    finished = client.wait_event('Network.loadingFinished', session=page)
    loader = navigate.get('loaderId')
    headers = response.get('response')
    if not isinstance(loader, str) or not isinstance(headers, dict):
        raise ValueError(f'{path}: missing CDP loader or response')
    content = client.send('Network.getResponseBody', {'requestId': loader}, session=page)
    actual = (response.get('requestId'), finished.get('requestId'), headers.get('status'), headers.get('statusText'),
              headers.get('fromDiskCache'), content)
    expected = (loader, loader, 200, 'Fine', from_cache, {'body': body, 'base64Encoded': False})
    if actual != expected:
        raise ValueError(f'{path}: expected {expected}, got {actual}')
    if encoded_length is not None:
        response_headers = headers.get('headers')
        if not isinstance(response_headers, dict):
            raise ValueError(f'{path}: missing response headers')
        normalized = {name.lower(): value for name, value in response_headers.items()}
        actual_encoding = (normalized.get('content-encoding'), normalized.get('content-length'))
        expected_encoding = (content_encoding, str(encoded_length))
        if actual_encoding != expected_encoding:
            raise ValueError(f'{path}: expected encoding {expected_encoding}, got {actual_encoding}')


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog='Ctrl-C closes the browser and exits by SIGINT.')
    parser.add_argument('root', type=Path, help='isolated scratch directory for the profile and cache')
    parser.add_argument('--frozen-browser', type=Path, help='extracted Hydrogen chrome executable')
    parser.add_argument('--all-frozen', action='store_true', help='use frozen Chromium for every session')
    variant = parser.add_mutually_exclusive_group()
    variant.add_argument('--gzip', action='store_true', help='serve gzip-encoded documents')
    variant.add_argument('--stacked', action='store_true', help='serve gzip then deflate encoded documents')
    variant.add_argument('--displace-cache', action='store_true', help='probe a displaced cache directory in one candidate session')
    args = parser.parse_args()
    if args.all_frozen and args.frozen_browser is None:
        parser.error('--all-frozen requires --frozen-browser')
    if args.all_frozen and args.displace_cache:
        parser.error('--displace-cache requires a candidate session')
    root = args.root.resolve(strict=True)
    profile, disk = root / 'profile', root / 'disk'
    fixture.LOG = root / 'relays.jsonl'
    requests: list[str] = []
    validation_tag = '"gzip-representation"'
    encoded_mode = args.gzip or args.stacked
    content_encoding = 'gzip, deflate' if args.stacked else 'gzip'

    def encode(body: bytes) -> bytes:
        compressed = gzip.compress(body, mtime=0)
        return zlib.compress(compressed) if args.stacked else compressed

    def body_for(path: str, request_number: int) -> str:
        body = f'{path}-{request_number}'
        if encoded_mode and path == 'second':
            body += ''.join(Random(0).choices(ascii_letters + digits, k=100_000))
        return body

    class Origin(fixture.HTTP):
        protocol_version = 'HTTP/1.1'

        def do_GET(self) -> None:
            validation = encoded_mode and self.path == '/validate'
            if self.path not in ('/first', '/second') and not validation:
                self.send_error(404)
                return
            validator = self.headers.get('If-None-Match') if validation else None
            requests.append(self.path if validator is None else f'{self.path} {validator}')
            if validator == validation_tag:
                self.send_response(304)
                self.send_header('Cache-Control', 'max-age=3600')
                self.send_header('ETag', validation_tag)
                self.send_header('Connection', 'close')
                self.end_headers()
                return
            body = body_for(self.path[1:], len(requests)).encode('ascii')
            if encoded_mode:
                body = encode(body)
            self.send_response(200, 'Fine')
            self.send_header('Cache-Control', 'max-age=0' if validation else 'max-age=3600')
            if validation:
                self.send_header('ETag', validation_tag)
            self.send_header('Content-Type', 'text/plain')
            if encoded_mode:
                self.send_header('Content-Encoding', content_encoding)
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
        def check_request(client: Cdp, path: str, from_cache: bool, body: str, expected_requests: list[str]) -> None:
            encoded = encode(body.encode('ascii')) if encoded_mode else None
            check(client, path, from_cache, body, encoded_length=len(encoded) if encoded is not None else None,
                  content_encoding=content_encoding)
            if requests != expected_requests:
                raise ValueError(f'expected origin requests {expected_requests}, got {requests}')

        def check_stored_encoding(body: bytes) -> None:
            encoded = encode(body)
            if not any(encoded in path.read_bytes() for path in disk.rglob('*') if path.is_file()):
                raise ValueError(f'{body[:32]!r}: {content_encoding} response is missing from the disk cache')

        with browser_session(args.frozen_browser, profile, disk, relay) as client:
            check_request(client, 'first', False, 'first-1', ['/first'])
            if encoded_mode:
                check_request(client, 'validate', False, 'validate-2', ['/first', '/validate'])
        middle = args.frozen_browser if args.all_frozen else None
        expected = ['/first']
        if args.displace_cache:
            expected.append('/first')
            with browser_session(None, profile, disk, relay, displace_cache=True) as client:
                check_request(client, 'first', False, 'first-2', expected)
        if encoded_mode:
            check_stored_encoding(b'first-1')
            expected.append('/validate')
            with browser_session(middle, profile, disk, relay) as client:
                check_request(client, 'first', True, 'first-1', expected)
                expected.append(f'/validate {validation_tag}')
                check_request(client, 'validate', False, 'validate-2', expected)
            check_stored_encoding(b'validate-2')
        with browser_session(middle, profile, disk, relay) as client:
            if encoded_mode:
                check_request(client, 'validate', True, 'validate-2', expected)
            else:
                check_request(client, 'first', True, 'first-1', expected)
            page = client.page()
            client.send('Network.clearBrowserCache', session=page)
            expected.append('/second')
            second = body_for('second', len(expected))
            check_request(client, 'second', False, second, expected)
        if encoded_mode:
            check_stored_encoding(second.encode('ascii'))
        with browser_session(args.frozen_browser, profile, disk, relay) as client:
            check_request(client, 'second', True, second, expected)
            expected.append('/first')
            check_request(client, 'first', False, f'first-{len(expected)}', expected)


if __name__ == '__main__':
    run_interruptible(main)
