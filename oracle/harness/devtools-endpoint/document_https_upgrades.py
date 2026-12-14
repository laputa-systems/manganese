"""Compare automatic HTTPS navigation and fallback over a scripted SOCKS peer."""

from __future__ import annotations

import argparse
import base64
import json
from pathlib import Path
import socket
import ssl
import sys
from tempfile import TemporaryDirectory
from threading import Thread
from time import monotonic

from document_cache_restart import Cdp, browser_session, fixture
from document_outcomes import ICON, Trace

FALLBACK_BODY = b'<!doctype html><link rel="icon" href="data:,"><title>Fallback OK</title>\n'
UNTRUSTED = Path(fixture.__file__).parent
TRUSTED = Path(__file__).parent
# The SHA-256 of the trusted leaf's public key, which the frozen browser accepts without its issuer.
TRUSTED_KEY = 'geeF/c03lwKaJoM6I41Vmhphmtx7YWKQFNEAvG6wr7c='
CHALLENGE = ('WWW-Authenticate', 'Basic realm="r"')
CREDENTIALS = 'Basic ' + base64.b64encode(b'user:pass').decode()
# What the HTTPS origin answers on each host; the HTTP origin behind it always serves a document.
REFUSALS = {
    'challenge': (401, (CHALLENGE,), b'denied'),
    'empty-challenge': (401, (CHALLENGE,), b''),
    'bare-401': (401, (), b''),
    'negotiate': (401, (('WWW-Authenticate', 'Negotiate'),), b'denied'),
    'proxy-407': (407, (('Proxy-Authenticate', 'Basic realm="p"'),), b'denied'),
    'empty-404': (404, (), b''),
    'empty-500': (500, (), b''),
    'attachment-404': (404, (('Content-Disposition', 'attachment'),), b'x'),
}
# Each case is a host's refusal and the debugger's answers to its challenges; `None` leaves Fetch off.
AUTHENTICATION = (
    *((name, None) for name in REFUSALS),
    ('challenge', ('Default',)), ('challenge', ('CancelAuth',)), ('challenge', ('wrong', 'CancelAuth')),
    ('challenge', ('right',)), ('challenge', ('disable',)), ('empty-challenge', ('CancelAuth',)),
    ('empty-challenge', ('Default',)), ('empty-404', ()),
)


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


class RefusingSocks(fixture.Socks):
    """An origin reached over trusted TLS that refuses, beside an HTTP origin that would not."""

    requests: list[str] = []

    def handle(self) -> None:
        try:
            self.request.settimeout(8)
            version, count = self.exact(2)
            if version != 5 or 0 not in self.exact(count):
                return
            self.request.sendall(b'\x05\x00')
            version, command, _, kind = self.exact(4)
            if (version, command, kind) != (5, 1, 3):
                return
            host = self.exact(self.exact(1)[0]).decode('ascii')
            port = int.from_bytes(self.exact(2), 'big')
            self.request.sendall(b'\x05\x00\x00\x01\x7f\x00\x00\x01\x00\x00')
            if port == 443:
                context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
                context.load_cert_chain(TRUSTED / 'upgrade-fixture-leaf.pem', TRUSTED / 'upgrade-fixture-leaf.key')
                with context.wrap_socket(self.request, server_side=True) as peer:
                    self.serve(peer, host.split('.')[0].rsplit('--', 1)[0])
            else:
                self.serve(self.request, None)
        except (OSError, ValueError):
            return

    def serve(self, peer: socket.socket, refusal: str | None) -> None:
        with peer.makefile('rb') as reader:
            line = reader.readline()
            if not line:
                return
            path = line.split()[1].decode('ascii')
            authorization = None
            while (header := reader.readline()) not in (b'\r\n', b''):
                name, _, value = header.decode('latin-1').partition(':')
                if name.lower() == 'authorization':
                    authorization = value.strip()
        if path != ICON:
            answer = {None: '', CREDENTIALS: ' right'}.get(authorization, ' wrong')
            type(self).requests.append(f'{"http" if refusal is None else "https"} {path}{answer}')
        if refusal is None or authorization == CREDENTIALS:
            status, headers, body = 200, (), b'<title>served</title>served'
        else:
            status, headers, body = REFUSALS[refusal]
        head = f'HTTP/1.1 {status} Fixture\r\n' + ''.join(f'{name}: {value}\r\n' for name, value in headers)
        head += f'Content-Type: text/html\r\nContent-Length: {len(body)}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n'
        peer.sendall(head.encode('latin-1') + body)


def answered(client: Cdp, url: str, answers: tuple[str, ...] | None) -> list[object]:
    """One navigation, resuming its pauses and answering its challenges in order."""
    session = client.page()
    client.send('Network.enable', session=session, timeout=5)
    if answers is not None:
        client.send('Fetch.enable', {'handleAuthRequests': True}, session=session, timeout=5)
    client.events.clear()
    RefusingSocks.requests = []
    trace = Trace(client, session)
    trace.start('navigate', 'Page.navigate', {'url': url})
    remaining = list(answers or ())
    deadline = monotonic() + 10
    while not ('navigate' in trace.replies and (trace.terminal or trace.loader is None) and not trace.error_page):
        message = client.next_message(deadline)
        trace.record(message)
        method, params = message.get('method'), message.get('params', {})
        if message.get('sessionId') != session or params.get('request', {}).get('url', '').endswith(ICON):
            continue
        if method == 'Fetch.requestPaused':
            trace.start('continue', 'Fetch.continueRequest', {'requestId': params['requestId']})
        elif method == 'Fetch.authRequired':
            answer = remaining.pop(0)
            if answer == 'disable':
                trace.start('disable', 'Fetch.disable', {})
                continue
            response = ({'response': 'ProvideCredentials', 'username': 'user',
                         'password': 'pass' if answer == 'right' else 'wrong'}
                        if answer in ('right', 'wrong') else {'response': answer})
            trace.start('answer', 'Fetch.continueWithAuth',
                        {'requestId': params['requestId'], 'authChallengeResponse': response})
    trace.settle(0.3)
    if answers is not None:
        trace.command('Fetch.disable', {})
    return [*trace.entries, ('origin', RefusingSocks.requests)]


def authentication(chrome: Path, root: Path) -> None:
    fixture.LOG = root / 'relay.jsonl'
    fixture.READY = root / 'unused-readiness'
    seen = {}
    with fixture.Server(('127.0.0.1', 0), RefusingSocks) as relay:
        address = f'127.0.0.1:{relay.server_address[1]}'
        print(address, flush=True)
        worker = Thread(target=relay.serve_forever)
        worker.start()
        try:
            for browser, directory in ((chrome, 'native'), (None, 'candidate')):
                with browser_session(browser, root / directory, root / 'disk', address,
                                     extra_switches=(f'--ignore-certificate-errors-spki-list={TRUSTED_KEY}',)) as client:
                    # A host of its own keeps one case's fallback allowance and credentials from the next.
                    seen[directory] = {f'{name} {answers}': answered(client, f'http://{name}--{index}.example.io/', answers)
                                       for index, (name, answers) in enumerate(AUTHENTICATION)}
        finally:
            relay.shutdown()
            worker.join()
    seen = json.loads(json.dumps(seen))
    differences = [f'{name}:\n  native    {value}\n  candidate {seen["candidate"][name]}'
                   for name, value in seen['native'].items() if seen['candidate'][name] != value]
    if differences:
        print('\n'.join(differences), file=sys.stderr)
        raise SystemExit(f'{len(differences)} of {len(seen["native"])} refused upgrades differ from the frozen browser')
    print(f'{len(seen["native"])} of {len(seen["native"])} refused upgrades match the frozen browser', file=sys.stderr)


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
    mode.add_argument('--authentication', action='store_true')
    args = parser.parse_args()
    source = args.frozen_browser.resolve(strict=True)
    with TemporaryDirectory(prefix='https-upgrades-', dir=args.scratch.absolute()) as scratch:
        if args.profile_handoff or args.compare or args.authentication:
            print(scratch, flush=True)
        if args.authentication:
            authentication(source, Path(scratch))
        elif args.profile_handoff:
            profile_handoff(source, Path(scratch))
        else:
            probe(source, Path(scratch), compare=args.compare)
