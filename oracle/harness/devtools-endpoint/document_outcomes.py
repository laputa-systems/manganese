"""Compare empty, failed and stopped document navigations with the pinned Hydrogen browser.

Every scenario drives one page over a scripted SOCKS peer. A trace holds the Network and Fetch events of
the navigation, its command replies, and the history entry and body it leaves behind.
"""

from __future__ import annotations

import argparse
import base64
from collections.abc import Callable
from dataclasses import dataclass, field
import gzip
import json
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
from threading import Event, Lock, Thread
from time import monotonic
from typing import Any

from document_cache_restart import Cdp, browser_session, fixture, run_interruptible
from cdp import CdpError

PAGE = b'<!doctype html><link rel="icon" href="data:,"><title>home</title><p>home</p>'
HOLD_SECONDS = 8
LATE_SECONDS = 1.0
ICON = '/favicon.ico'


@dataclass(frozen=True)
class Reply:
    status: int = 200
    headers: tuple[tuple[str, str], ...] = ()
    body: bytes = b''
    framing: str = 'length'


def html(status: int = 200, body: bytes = b'') -> Reply:
    return Reply(status, (('Content-Type', 'text/html'),), body)


EMPTY_BODIES = {
    'empty-untyped': Reply(),
    'empty-html': html(),
    'empty-plain': Reply(headers=(('Content-Type', 'text/plain'),)),
    'empty-png': Reply(headers=(('Content-Type', 'image/png'),)),
    'empty-json': Reply(headers=(('Content-Type', 'application/json'),)),
    'empty-octet': Reply(headers=(('Content-Type', 'application/octet-stream'),)),
    'empty-unknown': Reply(headers=(('Content-Type', 'foo/bar'),)),
    'empty-nosniff': Reply(headers=(('X-Content-Type-Options', 'nosniff'),)),
    'empty-encoded': Reply(headers=(('Content-Encoding', 'gzip'),), body=gzip.compress(b'', mtime=0)),
    'empty-encoded-nothing': Reply(headers=(('Content-Encoding', 'gzip'),)),
    'empty-chunked': Reply(framing='chunked'),
    'empty-close': Reply(framing='close'),
    'empty-201': Reply(201),
    'empty-redirect-without-location': Reply(302),
    'empty-600': Reply(600),
}

ERRORS = {
    'bare-400': Reply(400),
    'bare-401': Reply(401),
    'bare-404': Reply(404),
    'bare-500': Reply(500),
    'bare-599': Reply(599),
    'typed-404': html(404),
    'encoded-404': Reply(404, (('Content-Encoding', 'gzip'),), gzip.compress(b'', mtime=0)),
    'encoded-nothing-404': Reply(404, (('Content-Encoding', 'gzip'),)),
    'chunked-404': Reply(404, framing='chunked'),
    'close-404': Reply(404, framing='close'),
    'truncated-404': Reply(404, (('Content-Length', '10'),), framing='raw'),
    'late-empty-404': html(404),
    'late-404': html(404, b'<title>late</title>late'),
    'attachment-404': Reply(404, (('Content-Disposition', 'attachment'),)),
    'blank-404': Reply(404, body=b' '),
    'page-404': html(404, b'<title>nf</title>nf'),
    'bare-204': Reply(204),
    'basic-401': Reply(401, (('WWW-Authenticate', 'Basic realm="x"'), ('Content-Type', 'text/html'))),
}

LATE = ('late-empty-404', 'late-404')


class Origin:
    def __init__(self) -> None:
        self.lock = Lock()
        self.requests: list[str] = []
        self.release = Event()

    def seen(self, path: str) -> None:
        with self.lock:
            self.requests.append(path)

    def drain(self) -> list[str]:
        with self.lock:
            requests, self.requests = self.requests, []
        # The frozen browser asks for an icon whenever its renderer shows a page that names none.
        return [path for path in requests if path != ICON]


class OutcomeSocks(fixture.Socks):
    origin: Origin

    def handle(self) -> None:
        try:
            self.request.settimeout(HOLD_SECONDS + 4)
            version, count = self.exact(2)
            if version != 5 or 0 not in self.exact(count):
                return
            self.request.sendall(b'\x05\x00')
            version, command, _, kind = self.exact(4)
            if (version, command) != (5, 1):
                return
            self.exact(self.exact(1)[0] if kind == 3 else 4)
            self.exact(2)
            self.request.sendall(b'\x05\x00\x00\x01\x7f\x00\x00\x01\x00\x00')
            with self.request.makefile('rb') as reader:
                line = reader.readline()
                if not line:
                    return
                path = line.split()[1].decode('ascii')
                while reader.readline() not in (b'\r\n', b''):
                    pass
            self.origin.seen(path)
            self.serve(path.split('?')[0].split('/')[1])
        except (OSError, ValueError):
            return

    def serve(self, name: str) -> None:
        if name.startswith('held-head'):
            self.origin.release.wait(HOLD_SECONDS)
            self.send(html(body=b'<title>late</title>late'))
        elif name.startswith(('held-body', 'held-error', 'held-attachment')):
            status = '404 Not Found' if name.startswith('held-error') else '200 OK'
            disposition = 'Content-Disposition: attachment\r\n' if name.startswith('held-attachment') else ''
            start = b'' if name.startswith('held-error') else b'<title>half</title><p>first'
            head = f'HTTP/1.1 {status}\r\nContent-Type: text/html\r\n{disposition}Content-Length: 4000\r\n'
            self.request.sendall(head.encode() + b'Cache-Control: no-store\r\nConnection: close\r\n\r\n' + start)
            self.origin.release.wait(HOLD_SECONDS)
        elif name == 'redirect-held':
            self.send(Reply(302, (('Location', '/held-head-redirected'),)))
        elif name == 'redirect-untyped':
            self.send(Reply(302, (('Location', '/empty-untyped'),)))
        elif name == 'redirect-empty-404':
            self.send(Reply(302, (('Location', '/bare-404'),)))
        elif reply := (EMPTY_BODIES | ERRORS).get(name):
            if name in LATE:
                self.send(reply, pause=LATE_SECONDS)
            else:
                self.send(reply)
        else:
            self.send(html(body=PAGE))

    def send(self, reply: Reply, *, pause: float = 0) -> None:
        head = f'HTTP/1.1 {reply.status} Fixture\r\n'
        head += ''.join(f'{name}: {value}\r\n' for name, value in reply.headers)
        head += 'Cache-Control: no-store\r\nConnection: close\r\n'
        body = reply.body
        if reply.framing == 'length' and reply.status != 204:
            head += f'Content-Length: {len(body)}\r\n'
        elif reply.framing == 'chunked':
            head += 'Transfer-Encoding: chunked\r\n'
            body = (f'{len(body):x}\r\n'.encode() + body + b'\r\n' if body else b'') + b'0\r\n\r\n'
        self.request.sendall(head.encode('latin-1') + b'\r\n')
        if pause:
            self.origin.release.wait(pause)
        self.request.sendall(body)


@dataclass
class Trace:
    """What one page reported, reduced to the parts both browsers must share."""

    client: Cdp
    session: str
    entries: list[Any] = field(default_factory=list)
    calls: dict[int, str] = field(default_factory=dict)
    replies: dict[str, dict[str, Any]] = field(default_factory=dict)
    loader: str | None = None
    terminal: bool = False
    error_page: bool = False
    interception: str | None = None
    page_events: bool = False

    def start(self, label: str, method: str, params: dict[str, Any]) -> None:
        self.client.next_id += 1
        self.calls[self.client.next_id] = label
        self.client.socket.send_text(json.dumps({'id': self.client.next_id, 'method': method, 'params': params,
                                                 'sessionId': self.session}))

    def record(self, message: dict[str, Any]) -> None:
        if label := self.calls.get(message.get('id')):
            result = message.get('result')
            self.replies[label] = result if isinstance(result, dict) else {}
            if result is None:
                self.entries.append(('refused', label, message['error'].get('code'), message['error'].get('message')))
            else:
                self.entries.append(('reply', label, result.get('errorText'), result.get('isDownload')))
            return
        if message.get('sessionId') != self.session:
            return
        method, params = message.get('method'), message.get('params', {})
        if method == 'Network.requestWillBeSent' and params['type'] == 'Document':
            self.loader, self.terminal = params['loaderId'], False
            redirect = params.get('redirectResponse')
            self.entries.append(('sent', params['request']['url'],
                                 redirect and (redirect['status'], redirect['mimeType'])))
        elif method == 'Network.responseReceived' and params['requestId'] == self.loader and not self.terminal:
            response = params['response']
            self.entries.append(('response', response['status'], response['mimeType'], response.get('fromDiskCache')))
        elif method in ('Network.loadingFinished', 'Network.loadingFailed') and params['requestId'] == self.loader:
            if not self.terminal:
                self.terminal = True
                self.error_page = params.get('errorText') == 'net::ERR_HTTP_RESPONSE_CODE_FAILURE'
                self.entries.append(('finished',) if method == 'Network.loadingFinished'
                                    else ('failed', params['errorText'], params['canceled']))
            elif self.error_page and method == 'Network.loadingFinished':
                self.error_page = False
                self.entries.append(('error page finished',))
        elif method == 'Fetch.requestPaused' and params['request']['url'].endswith(ICON):
            self.start('icon', 'Fetch.continueRequest', {'requestId': params['requestId']})
            del self.calls[self.client.next_id]
        elif method == 'Fetch.requestPaused':
            self.interception = params['requestId']
            self.entries.append(('paused', params['request']['url']))
        elif method == 'Fetch.authRequired':
            self.entries.append(('challenge', params['request']['url']))
        elif self.page_events and method in ('Page.frameStartedNavigating', 'Page.frameStartedLoading',
                                             'Page.frameStoppedLoading'):
            self.entries.append((method, params.get('url')))

    def until(self, done: Callable[[], bool], seconds: float = 10) -> None:
        deadline = monotonic() + seconds
        while not done():
            if monotonic() >= deadline:
                self.entries.append('timed out')
                return
            try:
                self.record(self.client.next_message(min(deadline, monotonic() + 0.1)))
            except TimeoutError:
                continue

    def settle(self, seconds: float = 0.6) -> None:
        deadline = monotonic() + seconds
        while monotonic() < deadline:
            try:
                self.record(self.client.next_message(deadline))
            except TimeoutError:
                return

    def aftermath(self) -> None:
        history = self.command('Page.getNavigationHistory', {})
        if history:
            self.entries.append(('history', history['currentIndex'], [entry['url'] for entry in history['entries']]))
        info = self.command('Target.getTargetInfo', None)
        if info:
            self.entries.append(('target', info['targetInfo']['url']))
        if self.loader is not None:
            content = self.command('Network.getResponseBody', {'requestId': self.loader})
            if content:
                body = base64.b64decode(content['body']) if content['base64Encoded'] else content['body'].encode()
                self.entries.append(('body', body.decode('latin-1')))

    def command(self, method: str, params: dict[str, Any] | None) -> dict[str, Any] | None:
        try:
            return self.client.send(method, params, self.session, timeout=5)
        except CdpError as error:
            self.entries.append((method, error.error.get('code'), error.error.get('message')))
            return None


class Browser:
    def __init__(self, client: Cdp, origin: Origin) -> None:
        self.client = client
        self.origin = origin

    def open(self) -> Trace:
        session = self.client.page()
        self.client.send('Network.enable', session=session, timeout=5)
        self.client.send('Page.enable', session=session, timeout=5)
        self.client.events.clear()
        self.origin.drain()
        return Trace(self.client, session)

    def navigate(self, trace: Trace, url: str) -> None:
        trace.replies.pop('navigate', None)
        trace.loader, trace.terminal, trace.error_page = None, False, False
        trace.start('navigate', 'Page.navigate', {'url': url})

    def complete(self, trace: Trace) -> None:
        trace.until(lambda: 'navigate' in trace.replies and (trace.terminal or trace.loader is None) and not trace.error_page)

    def outcome(self, url: str) -> list[Any]:
        """A navigation followed to its end. The history entry of a failed one belongs to the error page
        that replaces the document, so only its body is left out when the navigation was refused a commit."""
        trace = self.open()
        self.navigate(trace, url)
        self.complete(trace)
        if trace.replies.get('navigate', {}).get('errorText') not in ('net::ERR_HTTP_RESPONSE_CODE_FAILURE',
                                                                      'net::ERR_INVALID_RESPONSE',
                                                                      'net::ERR_INVALID_AUTH_CREDENTIALS'):
            trace.settle(0.3)
            trace.aftermath()
        trace.entries.append(('origin', self.origin.drain()))
        return trace.entries


def empty_and_error_outcomes(browser: Browser) -> dict[str, list[Any]]:
    observed = {name: browser.outcome(f'http://{name}.test/{name}') for name in (EMPTY_BODIES | ERRORS)}
    observed['redirect to an empty response'] = browser.outcome('http://redirected.test/redirect-untyped')
    observed['redirect to an empty 404'] = browser.outcome('http://refused.test/redirect-empty-404')
    return observed


def fulfilled_and_cancelled(browser: Browser) -> dict[str, list[Any]]:
    observed = {}
    for name, response in (('fulfilled empty 404', {'responseCode': 404}),
                           ('fulfilled empty 200', {'responseCode': 200}),
                           ('fulfilled 404 with a body', {'responseCode': 404, 'body': base64.b64encode(b'x').decode()})):
        trace = browser.open()
        trace.command('Fetch.enable', {})
        browser.navigate(trace, 'http://fulfilled.test/page')
        trace.until(lambda: trace.interception is not None)
        trace.start('fulfill', 'Fetch.fulfillRequest', {'requestId': trace.interception, **response})
        browser.complete(trace)
        trace.settle(0.3)
        observed[name] = trace.entries

    trace = browser.open()
    trace.command('Fetch.enable', {'handleAuthRequests': True})
    browser.navigate(trace, 'http://cancelled.test/basic-401')
    trace.until(lambda: trace.interception is not None)
    trace.start('continue', 'Fetch.continueRequest', {'requestId': trace.interception})
    trace.until(lambda: any(entry[0] == 'challenge' for entry in trace.entries))
    trace.start('cancel', 'Fetch.continueWithAuth',
                {'requestId': trace.interception, 'authChallengeResponse': {'response': 'CancelAuth'}})
    browser.complete(trace)
    observed['cancelled challenge with an empty body'] = trace.entries
    return observed


def stop(trace: Trace, label: str = 'stop') -> None:
    trace.page_events = True
    trace.start(label, 'Page.stopLoading', {})


def after_stop(browser: Browser, trace: Trace) -> None:
    trace.until(lambda: 'stop' in trace.replies)
    trace.settle()
    trace.page_events = False
    trace.aftermath()
    browser.navigate(trace, 'http://after.test/after')
    browser.complete(trace)
    trace.aftermath()


def stopped_navigations(browser: Browser) -> dict[str, list[Any]]:
    observed: dict[str, list[Any]] = {}

    def run(name: str, path: str | None, *, loaded_first: bool = False, wait_for: str | None = None,
            stops: tuple[str, ...] = ('stop',)) -> None:
        trace = browser.open()
        if loaded_first:
            browser.navigate(trace, 'http://first.test/home')
            browser.complete(trace)
            trace.settle()
            trace.entries.clear()
        if path is not None:
            browser.navigate(trace, f'http://{name.replace(" ", "-").replace(",", "")}.test/{path}')
            if wait_for == 'request':
                trace.until(lambda: trace.loader is not None)
                trace.settle(0.5)
            elif wait_for == 'response':
                trace.until(lambda: 'navigate' in trace.replies)
                trace.settle(0.5)
        for label in stops:
            stop(trace, label)
        after_stop(browser, trace)
        trace.entries.append(('origin', browser.origin.drain()))
        observed[name] = trace.entries

    run('stop while idle', None)
    run('stop after a load', None, loaded_first=True)
    run('stop before the head', 'held-head', wait_for='request')
    run('stop before a second head', 'held-head-second', loaded_first=True, wait_for='request')
    run('stop during a body', 'held-body', wait_for='response')
    run('stop during a second body', 'held-body-second', loaded_first=True, wait_for='response')
    run('stop after a redirect', 'redirect-held', wait_for='request')
    run('stop twice', 'held-head-twice', wait_for='request', stops=('stop', 'stop again'))
    run('stop at once', 'held-head-at-once')

    trace = browser.open()
    trace.command('Fetch.enable', {})
    browser.navigate(trace, 'http://paused.test/paused')
    trace.until(lambda: trace.interception is not None)
    stop(trace)
    trace.until(lambda: 'stop' in trace.replies)
    trace.settle()
    trace.start('continue', 'Fetch.continueRequest', {'requestId': trace.interception})
    trace.until(lambda: 'continue' in trace.replies or any(entry[:2] == ('refused', 'continue')
                                                           for entry in trace.entries))
    trace.command('Fetch.disable', {})
    after_stop(browser, trace)
    observed['stop at a paused request'] = trace.entries

    trace = browser.open()
    trace.command('Fetch.enable', {'handleAuthRequests': True})
    browser.navigate(trace, 'http://challenged.test/basic-401')
    trace.until(lambda: trace.interception is not None)
    trace.start('continue', 'Fetch.continueRequest', {'requestId': trace.interception})
    trace.until(lambda: any(entry[0] == 'challenge' for entry in trace.entries))
    stop(trace)
    trace.until(lambda: 'stop' in trace.replies)
    trace.command('Fetch.disable', {})
    after_stop(browser, trace)
    observed['stop at a challenge'] = trace.entries
    return observed


def exercise(client: Cdp, origin: Origin) -> dict[str, list[Any]]:
    browser = Browser(client, origin)
    return empty_and_error_outcomes(browser) | fulfilled_and_cancelled(browser) | stopped_navigations(browser)


def observe(chrome: Path | None, root: Path, address: str) -> dict[str, list[Any]]:
    OutcomeSocks.origin = Origin()
    profile = root / ('native' if chrome is not None else 'candidate')
    try:
        with browser_session(chrome, profile, root / 'disk', address) as client:
            return exercise(client, OutcomeSocks.origin)
    finally:
        OutcomeSocks.origin.release.set()


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('scratch', type=Path, help='directory for temporary browser profiles')
    parser.add_argument('--frozen-browser', type=Path, required=True, help='pinned Hydrogen chrome executable')
    args = parser.parse_args()
    chrome = args.frozen_browser.resolve(strict=True)
    with TemporaryDirectory(prefix='outcomes-', dir=args.scratch.absolute()) as scratch:
        root = Path(scratch)
        print(root, flush=True)
        fixture.LOG = root / 'relay.jsonl'
        fixture.READY = root / 'unused-readiness'
        with fixture.Server(('127.0.0.1', 0), OutcomeSocks) as relay:
            address = f'127.0.0.1:{relay.server_address[1]}'
            print(address, flush=True)
            thread = Thread(target=relay.serve_forever)
            thread.start()
            try:
                native = observe(chrome, root, address)
                (args.scratch.absolute() / 'outcomes-native.json').write_text(json.dumps(native, indent=1))
                candidate = observe(None, root, address)
            finally:
                relay.shutdown()
                thread.join()
    candidate = json.loads(json.dumps(candidate))
    native = json.loads(json.dumps(native))
    (args.scratch.absolute() / 'outcomes-candidate.json').write_text(json.dumps(candidate, indent=1))
    differences = [f'{name}:\n  native    {native[name]}\n  candidate {candidate.get(name)}'
                   for name in native if native[name] != candidate.get(name)]
    if differences:
        print('\n'.join(differences), file=sys.stderr)
        raise SystemExit(f'{len(differences)} of {len(native)} navigation outcomes differ from the frozen browser')
    print(f'{len(native)} of {len(native)} navigation outcomes match the frozen browser', file=sys.stderr)


if __name__ == '__main__':
    run_interruptible(main)
