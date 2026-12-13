"""Compare automatic HTTPS navigation and fallback over a scripted SOCKS peer."""

from __future__ import annotations

import argparse
import base64
import json
from pathlib import Path
import socket
import ssl
from tempfile import TemporaryDirectory
from threading import Thread

from document_cache_restart import Cdp, browser_session, fixture

FALLBACK_BODY = b'<!doctype html><link rel="icon" href="data:,"><title>Fallback OK</title>\n'
UNTRUSTED = Path(fixture.__file__).parent


class ProbeSocks(fixture.Socks):
    closed_tls_peers = 0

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
            with fixture.LOG.open('a') as log:
                log.write(json.dumps({'host': host, 'port': port}) + '\n')
            if (host, port) == ('example.edu', 443):
                self.request.sendall(b'\x05\x00\x00\x01\x7f\x00\x00\x01\x00\x00')
                while self.request.recv(8192):
                    pass
                type(self).closed_tls_peers += 1
            elif host in ('example.io', 'example.nl') and port in (80, 443):
                self.request.sendall(b'\x05\x00\x00\x01\x7f\x00\x00\x01\x00\x00')
                if port == 80:
                    self.serve_fallback()
                elif host == 'example.io':
                    self.request.recv(8192)
                    self.request.sendall(b'HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n')
                else:
                    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
                    context.load_cert_chain(UNTRUSTED / 'fixture-cert.pem', UNTRUSTED / 'fixture-key.pem')
                    with context.wrap_socket(self.request, server_side=True) as peer:
                        peer.recv(8192)
            else:
                self.request.sendall(b'\x05\x02\x00\x01\x00\x00\x00\x00\x00\x00')
        except (OSError, ValueError):
            return

    def serve_fallback(self) -> None:
        with self.request.makefile('rb') as request:
            if request.readline() != b'GET /works HTTP/1.1\r\n':
                return
            for line in request:
                if line == b'\r\n':
                    break
        self.request.sendall(b'HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: %d\r\n'
                             b'Connection: close\r\n\r\n%s' % (len(FALLBACK_BODY), FALLBACK_BODY))


def navigation(client: Cdp, urls: tuple[str, ...], *, success: bool = False) -> None:
    page = client.page()
    client.send('Network.enable', session=page, timeout=5)
    result = client.send('Page.navigate', {'url': urls[0]}, session=page, timeout=8)
    loader = result['loaderId']
    if success:
        response = client.wait_event('Network.responseReceived', session=page, timeout=5)
        terminal = client.wait_event('Network.loadingFinished', session=page, timeout=5)
        body = client.send('Network.getResponseBody', {'requestId': loader}, session=page, timeout=5)
        content = base64.b64decode(body['body']) if body['base64Encoded'] else body['body'].encode()
        if ('errorText' in result or response['response']['status'] != 200
                or response['response']['url'] != urls[-1] or content != FALLBACK_BODY):
            raise ValueError(f'fallback did not serve the HTTP document: {result}, {response}, {body}')
    else:
        terminal = client.wait_event('Network.loadingFailed', session=page, timeout=5)
        if result.get('errorText') != 'net::ERR_SOCKS_CONNECTION_FAILED' or terminal.get('errorText') != result['errorText']:
            raise ValueError(f'unexpected final network failure: {result}, {terminal}')
    events = [event['params'] for event in client.events
              if event.get('method') == 'Network.requestWillBeSent' and event.get('sessionId') == page
              and event['params']['type'] == 'Document']
    actual = tuple(event['request']['url'] for event in events)
    if actual != urls:
        raise ValueError(f'expected {urls}, got {actual}')
    if any(event['loaderId'] != loader for event in events) or terminal.get('requestId') != loader:
        raise ValueError('the upgrade and fallback must retain the document loader')
    for index, event in enumerate(events[1:], start=1):
        head = event.get('redirectResponse', {})
        expected = {'Location': urls[index], 'Non-Authoritative-Reason': 'HttpsUpgrades'}
        if head.get('status') != 307 or head.get('statusText') != 'Temporary Redirect' or head.get('headers') != expected:
            raise ValueError(f'wrong HTTPS navigation redirect: {head}')


def probe(chrome: Path, root: Path, *, compare: bool) -> None:
    cases = (
        ('http://example.com/first', 'https://example.com/first', 'http://example.com/first'),
        ('http://example.com/repeat',),
        ('http://example.org:8080/non-default-port',),
        ('https://example.net/explicit-https',),
        ('http://update.test/non-unique',),
        ('http://intranet/single-label',),
        ('http://127.0.0.1/loopback',),
        ('http://198.51.100.44/reserved',),
        ('http://192.31.196.44/public', 'https://192.31.196.44/public', 'http://192.31.196.44/public'),
        ('http://example.edu/stalled', 'https://example.edu/stalled', 'http://example.edu/stalled'),
    )
    transports = (('example.com', 443), ('example.com', 80), ('example.com', 80),
                  ('example.org', 8080), ('example.net', 443), ('update.test', 80), ('intranet', 80),
                  ('127.0.0.1', 80), ('198.51.100.44', 80), ('192.31.196.44', 443), ('192.31.196.44', 80),
                  ('example.edu', 443), ('example.edu', 80), ('example.io', 443), ('example.io', 443), ('example.io', 80),
                  ('example.nl', 443), ('example.nl', 80))
    fixture.LOG = root / 'relay.jsonl'
    fixture.READY = root / 'unused-readiness'
    with fixture.Server(('127.0.0.1', 0), ProbeSocks) as relay:
        address = f'127.0.0.1:{relay.server_address[1]}'
        if compare:
            print(address, flush=True)
        worker = Thread(target=relay.serve_forever)
        worker.start()
        try:
            browsers = (chrome, None) if compare else (chrome,)
            for browser in browsers:
                profile = root / ('native' if browser is not None else 'candidate')
                with browser_session(browser, profile, root / 'disk', address) as client:
                    for urls in cases:
                        navigation(client, urls)
                    for host in ('example.io', 'example.nl'):
                        navigation(client, (f'http://{host}/works', f'https://{host}/works', f'http://{host}/works'),
                                   success=True)
        finally:
            relay.shutdown()
            worker.join()
    actual = tuple((row['host'], row['port']) for row in map(json.loads, fixture.LOG.read_text().splitlines()))
    expected = transports * len(browsers)
    if actual != expected:
        raise ValueError(f'expected relay targets {expected}, got {actual}')
    if ProbeSocks.closed_tls_peers != len(browsers):
        raise ValueError('the stalled HTTPS sockets must close on automatic fallback')


def profile_handoff(chrome: Path, root: Path) -> None:
    fixture.LOG = root / 'relay.jsonl'
    learned = 'http://example.com/first'
    first = (learned, 'https://example.com/first', learned)
    reopened = ('http://example.com/reopened',)
    with fixture.Server(('127.0.0.1', 0), ProbeSocks) as relay:
        address = f'127.0.0.1:{relay.server_address[1]}'
        print(address, flush=True)
        worker = Thread(target=relay.serve_forever)
        worker.start()
        try:
            for directory, author, reader in (('native', chrome, None), ('candidate', None, chrome)):
                profile = root / directory
                with browser_session(author, profile, root / 'disk', address) as client:
                    navigation(client, first)
                with browser_session(reader, profile, root / 'disk', address) as client:
                    navigation(client, reopened)
        finally:
            relay.shutdown()
            worker.join()
    attempts = tuple((row['host'], row['port']) for row in map(json.loads, fixture.LOG.read_text().splitlines()))
    expected = (('example.com', 443), ('example.com', 80), ('example.com', 80)) * 2
    if attempts != expected:
        raise ValueError(f'expected the persisted allowance to reach {expected}, got {attempts}')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('scratch', type=Path)
    parser.add_argument('--frozen-browser', type=Path, required=True)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--compare', action='store_true')
    mode.add_argument('--profile-handoff', action='store_true')
    args = parser.parse_args()
    source = args.frozen_browser.resolve(strict=True)
    with TemporaryDirectory(prefix='https-upgrades-', dir=args.scratch.absolute()) as scratch:
        if args.profile_handoff or args.compare:
            print(scratch, flush=True)
        if args.profile_handoff:
            profile_handoff(source, Path(scratch))
        else:
            probe(source, Path(scratch), compare=args.compare)
