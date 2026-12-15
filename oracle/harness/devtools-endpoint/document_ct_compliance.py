"""Compare real-time Certificate Transparency compliance with the pinned Hydrogen browser."""

from __future__ import annotations

import argparse
from pathlib import Path
import socket
import sys
from tempfile import TemporaryDirectory
from threading import Thread

from document_cache_restart import Cdp, browser_session, fixture
import tls_fixture

BODY = b'<!doctype html><link rel="icon" href="data:,"><title>ct</title>\n'


class CtSocks(fixture.Socks):
    def handle(self) -> None:
        try:
            self.request.settimeout(8)
            version, count = self.exact(2)
            if version != 5 or 0 not in self.exact(count):
                return
            self.request.sendall(b'\x05\x00')
            version, command, _, kind = self.exact(4)
            if (version, command) != (5, 1):
                return
            if kind == 3:
                host = self.exact(self.exact(1)[0]).decode('ascii')
            elif kind == 1:
                host = socket.inet_ntop(socket.AF_INET, self.exact(4))
            else:
                host = socket.inet_ntop(socket.AF_INET6, self.exact(16))
            port = int.from_bytes(self.exact(2), 'big')
            if host != 'ct.example.io' or port != 443:
                self.request.sendall(b'\x05\x02\x00\x01\x00\x00\x00\x00\x00\x00')
                return
            self.request.sendall(b'\x05\x00\x00\x01\x7f\x00\x00\x01\x00\x00')
            context = tls_fixture.server_context('http/1.1')
            with context.wrap_socket(self.request, server_side=True) as peer:
                peer.recv(8192)
                peer.sendall(
                    b'HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: %d\r\n'
                    b'Connection: close\r\n\r\n%s' % (len(BODY), BODY)
                )
        except (OSError, ValueError):
            return


def observe(client: Cdp) -> tuple[object, object]:
    page = client.page()
    client.send('Network.enable', session=page)
    client.send('Page.navigate', {'url': 'https://ct.example.io/'}, session=page)
    while True:
        event = client.wait_event('Network.responseReceived', session=page)
        response = event['response']
        if response['url'] == 'https://ct.example.io/':
            details = response.get('securityDetails', {})
            return response.get('securityState'), details.get('certificateTransparencyCompliance')


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('scratch', type=Path)
    parser.add_argument('--frozen-browser', type=Path, required=True)
    args = parser.parse_args()
    source = args.frozen_browser.resolve(strict=True)
    with TemporaryDirectory(prefix='ct-compliance-', dir=args.scratch.absolute()) as scratch:
        root = Path(scratch)
        print(scratch, flush=True)
        seen: dict[str, tuple[object, object]] = {}
        with fixture.Server(('127.0.0.1', 0), CtSocks) as relay:
            address = f'127.0.0.1:{relay.server_address[1]}'
            print(address, flush=True)
            worker = Thread(target=relay.serve_forever)
            worker.start()
            try:
                for directory, browser in (('native', source), ('candidate', None)):
                    with browser_session(browser, root / directory, root / f'disk-{directory}', address,
                                         extra_switches=(tls_fixture.TRUST_SWITCH,)) as client:
                        seen[directory] = observe(client)
            finally:
                relay.shutdown()
                worker.join()
    native, candidate = seen['native'], seen['candidate']
    if native[0] != 'secure' or native[1] not in ('compliant', 'not-compliant', 'unknown'):
        raise SystemExit(f'unexpected frozen browser CT observation: {native!r}')
    if candidate != native:
        raise SystemExit(f'candidate CT observation {candidate!r} differs from frozen browser {native!r}')
    print(f'live CT compliance matches frozen browser: {native!r}', file=sys.stderr)


if __name__ == '__main__':
    main()
