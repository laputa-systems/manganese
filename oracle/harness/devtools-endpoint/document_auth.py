"""Compare document HTTP authentication with the pinned Hydrogen browser over a scripted SOCKS peer."""

from __future__ import annotations

import argparse
import base64
import json
from pathlib import Path
import re
import socket
from tempfile import TemporaryDirectory
from threading import Lock, Thread
from time import monotonic

from document_cache_restart import Cdp, browser_session, fixture, run_interruptible
from cdp import CdpError

PASSWORDS = {'main': 'user:pass', 'other': 'other:word', 'moved': 'user:pass', 'empty': ':', 'unicode': 'usér:päss'}


class Origin:
    """The requests the origin saw since the last drain, and the password each realm currently accepts."""

    def __init__(self) -> None:
        self.lock = Lock()
        self.requests: list[tuple[object, ...]] = []
        self.passwords = dict(PASSWORDS)

    def drain(self) -> list[tuple[object, ...]]:
        with self.lock:
            requests, self.requests = self.requests, []
        return requests


def page(text: str) -> bytes:
    return f'<!doctype html><link rel="icon" href="data:,"><title>{text}</title><p>{text}</p>'.encode()


def authorization_summary(value: str | None) -> str | None:
    if value is None or value.startswith('Basic '):
        return value
    fields = dict(re.findall(r'(\w+)="?([^",]*)"?', value))
    return f"Digest {fields.get('username')} {fields.get('uri')} {fields.get('nc')}"


def accepts(value: str | None, password: str) -> bool:
    if value is None or not value.startswith('Basic '):
        return False
    return base64.b64decode(value[len('Basic '):]).decode('utf-8', errors='replace') == password


def respond(origin: Origin, host: str, path: str, authorization: str | None) -> tuple[int, list[tuple[str, str]], bytes]:
    """Paths are /<kind>/<realm>/... where kind selects the challenge and realm the accepted password.

    An authorized /bounce/<realm>/...?<target> redirects to the target.
    """
    parts = path.split('/')
    kind = parts[1] if len(parts) > 1 else ''
    realm = parts[2] if len(parts) > 2 else ''
    html = [('Content-Type', 'text/html'), ('Cache-Control', 'no-store')]
    if kind == 'public':
        return 200, html, page('public')
    if kind == 'redirect':
        return 302, [('Location', '/' + '/'.join(parts[2:]))], b''
    if kind == 'bearer':
        return 401, [*html, ('WWW-Authenticate', 'Bearer realm="token"')], page('bearer denied')
    if kind == 'proxy':
        return 407, [*html, ('Proxy-Authenticate', 'Basic realm="proxy realm"')], page('proxy denied')
    challenge = [('WWW-Authenticate', f'Basic realm="{realm}"')]
    if kind == 'digest':
        challenge = [('WWW-Authenticate', f'Digest realm="{realm}", nonce="fixed", qop="auth", algorithm=MD5')]
        fields = dict(re.findall(r'(\w+)="?([^",]*)"?', authorization or ''))
        if fields.get('username') == 'user':
            return 200, html, page('digest ok')
        return 401, [*html, *challenge], page('digest denied')
    if not accepts(authorization, origin.passwords.get(realm, '')):
        if kind == 'silent':
            return 401, [*html, *challenge], b''
        return 401, [*html, *challenge], page(f'denied {realm}')
    if kind == 'bounce' and '?' in path:
        return 302, [('Location', path.partition('?')[2]), ('Cache-Control', 'no-store')], b''
    return 200, html, page(f'granted {path}')


class AuthSocks(fixture.Socks):
    origin: Origin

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
            if not host.endswith('.test') or port not in (80, 8080):
                self.request.sendall(b'\x05\x02\x00\x01\x00\x00\x00\x00\x00\x00')
                return
            self.request.sendall(b'\x05\x00\x00\x01\x7f\x00\x00\x01\x00\x00')
            with self.request.makefile('rb') as reader:
                while line := reader.readline():
                    method, path, _ = line.decode('ascii').split(' ', 2)
                    authorization = None
                    while (header := reader.readline()) not in (b'\r\n', b''):
                        name, _, value = header.decode('latin-1').partition(':')
                        if name.lower() == 'authorization':
                            authorization = value.strip()
                    with self.origin.lock:
                        self.origin.requests.append((host, port, method, path, authorization_summary(authorization)))
                    status, headers, body = respond(self.origin, host, path, authorization)
                    head = f'HTTP/1.1 {status} Fixture\r\n' + ''.join(f'{name}: {value}\r\n' for name, value in headers)
                    head += f'Content-Length: {len(body)}\r\nConnection: close\r\n\r\n'
                    self.request.sendall(head.encode('latin-1') + body)
                    return
        except (OSError, ValueError):
            return


Step = tuple[str, dict[str, object]] | None


def provide(user: str = 'user', password: str = 'pass') -> Step:
    return 'Fetch.continueWithAuth', {'authChallengeResponse': {'response': 'ProvideCredentials',
                                                                'username': user, 'password': password}}


def answer(response: str, **fields: object) -> Step:
    return 'Fetch.continueWithAuth', {'authChallengeResponse': {'response': response, **fields}}


CANCEL = answer('CancelAuth')
DEFAULT = answer('Default')


def command_error(client: Cdp, method: str, params: dict[str, object], session: str) -> tuple[object, ...]:
    try:
        client.send(method, params, session, timeout=5)
    except CdpError as error:
        return error.error.get('code'), error.error.get('message')
    return 'accepted', method


class Browser:
    def __init__(self, client: Cdp, origin: Origin) -> None:
        self.client = client
        self.origin = origin

    def session(self, handle_auth: bool | None) -> str:
        """A page with Network enabled; `handle_auth` of None leaves the Fetch domain off."""
        session = self.client.page()
        self.client.send('Network.enable', session=session, timeout=5)
        if handle_auth is not None:
            self.client.send('Fetch.enable', {'handleAuthRequests': handle_auth}, session, timeout=5)
        return session

    def navigation(self, session: str, url: str, *answers: Step) -> list[object]:
        """Continues every request pause and answers each challenge with the next scripted step."""
        client = self.client
        self.origin.drain()
        client.next_id += 1
        call = client.next_id
        client.socket.send_text(json.dumps({'id': call, 'method': 'Page.navigate', 'params': {'url': url},
                                            'sessionId': session}))
        pending = list(answers)
        trace: list[object] = []
        loader = reply = terminal = None
        ids: list[str] = []
        deadline = monotonic() + 12
        while reply is None or terminal is None:
            try:
                message = client.next_message(deadline)
            except TimeoutError:
                trace.append('timed out')
                break
            if message.get('id') == call:
                reply = message.get('result', message.get('error'))
                continue
            if message.get('sessionId') != session:
                continue
            method, params = message.get('method'), message.get('params', {})
            if method == 'Network.requestWillBeSent' and params['type'] == 'Document':
                loader = params['loaderId']
                head = params.get('redirectResponse')
                trace.append(('sent', params['request']['url'], head and head['status'],
                              sorted(name for name in params['request']['headers'] if name.lower() == 'authorization')))
            elif method == 'Fetch.requestPaused':
                ids.append(params['requestId'])
                trace.append(('paused', params['request']['url'], params.get('networkId') == loader,
                              sorted(name for name in params['request']['headers'] if name.lower() == 'authorization')))
                client.send('Fetch.continueRequest', {'requestId': params['requestId']}, session, timeout=5)
            elif method == 'Fetch.authRequired':
                trace.append(('challenge', params['request']['url'], params['authChallenge'],
                              params['requestId'] == ids[-1], 'networkId' in params, params['resourceType']))
                request = params['requestId']
                if not pending:
                    trace.append('unscripted challenge')
                    break
                step = pending.pop(0)
                if step is not None:
                    trace.append(('answered', command_error(client, step[0], {'requestId': request, **step[1]}, session)))
            elif method == 'Network.responseReceived' and params['requestId'] == loader:
                head = params['response']
                trace.append(('response', head['url'], head['status'], head['statusText'], head['mimeType']))
            elif method == 'Network.loadingFinished' and params['requestId'] == loader:
                terminal = ('finished',)
            elif method == 'Network.loadingFailed' and params['requestId'] == loader:
                terminal = ('failed', params['errorText'], params['canceled'])
        trace.append(terminal)
        if reply is not None:
            trace.append(('reply', reply.get('errorText')))
        if terminal == ('finished',):
            content = client.send('Network.getResponseBody', {'requestId': loader}, session, timeout=5)
            body = base64.b64decode(content['body']) if content['base64Encoded'] else content['body'].encode()
            trace.append(('body', body.decode('latin-1')))
        if pending:
            trace.append(('unasked', len(pending)))
        trace.append(('origin', self.origin.drain()))
        return trace

    def command_at_pause(self, url: str, command: tuple[str, dict[str, object]], *, challenged: bool) -> tuple[object, ...]:
        """The reply to one command sent at the request pause, or at the challenge that follows it."""
        session = self.session(True)
        request = self.start(session, url)
        if challenged:
            self.client.send('Fetch.continueRequest', {'requestId': request}, session, timeout=5)
            self.client.wait_event('Fetch.authRequired', session, timeout=5)
        return command_error(self.client, command[0], {'requestId': request, **command[1]}, session)

    def start(self, session: str, url: str) -> str:
        """Starts a navigation without waiting for its reply and returns the paused request."""
        self.client.next_id += 1
        self.client.socket.send_text(json.dumps({'id': self.client.next_id, 'method': 'Page.navigate',
                                                 'params': {'url': url}, 'sessionId': session}))
        return self.client.wait_event('Fetch.requestPaused', session, timeout=5)['requestId']

    def outcome(self, session: str) -> object:
        try:
            deadline = monotonic() + 3
            while True:
                message = self.client.next_message(deadline)
                if message.get('sessionId') != session:
                    continue
                if message.get('method') == 'Network.loadingFinished':
                    return 'finished'
                if message.get('method') == 'Network.loadingFailed':
                    return message['params']['errorText']
                if monotonic() > deadline:
                    return 'held'
        except TimeoutError:
            return 'held'


def exercise(client: Cdp, origin: Origin) -> dict[str, object]:
    observed: dict[str, object] = {}
    browser = Browser(client, origin)

    def run(name: str, host: str, path: str, *answers: Step, handle_auth: bool | None = True) -> None:
        observed[name] = browser.navigation(browser.session(handle_auth), f'http://{host}{path}', *answers)

    run('no debugger', 'none.test', '/basic/main/a', handle_auth=None)
    run('no debugger, empty body', 'silent.test', '/silent/main/a', handle_auth=None)
    run('interception without auth handling', 'plain.test', '/basic/main/a', handle_auth=False)
    run('cancel', 'cancel.test', '/basic/main/a', CANCEL)
    run('default', 'default.test', '/basic/main/a', DEFAULT)

    run('provide', 'one.test', '/basic/main/a/first', provide())
    run('same directory', 'one.test', '/basic/main/a/second')
    run('same realm, other directory', 'one.test', '/basic/main/b/first')
    run('same realm, no debugger', 'one.test', '/basic/main/c/first', handle_auth=None)
    run('same realm, interception without auth handling', 'one.test', '/basic/main/d/first', handle_auth=False)
    run('other realm', 'one.test', '/basic/other/a', provide('other', 'word'))
    run('other port', 'one.test:8080', '/basic/main/a/first', CANCEL)
    run('other host', 'two.test', '/basic/main/a/first', CANCEL)

    run('wrong then right', 'retry.test', '/basic/main/a', provide(password='wrong'), provide())
    run('wrong then cancel', 'refuse.test', '/basic/main/a', provide(password='wrong'), CANCEL)
    run('wrong then default', 'fallback.test', '/basic/main/a', provide(password='wrong'), DEFAULT)
    run('three wrong then right', 'many.test', '/basic/main/a', *(provide(password=str(n)) for n in range(3)), provide())
    run('wrong twice the same', 'same.test', '/basic/main/a', provide(password='wrong'), provide(password='wrong'), CANCEL)

    run('moved: provide', 'moved.test', '/basic/moved/a', provide())
    origin.passwords['moved'] = 'user:changed'
    run('moved: rejected cache in scope', 'moved.test', '/basic/moved/a', provide(password='changed'))
    run('moved: replacement is cached', 'moved.test', '/basic/moved/a')
    origin.passwords['moved'] = 'user:again'
    run('moved: rejected cache out of scope', 'moved.test', '/basic/moved/z/y', CANCEL)
    run('moved: rejected entry is forgotten', 'moved.test', '/basic/moved/a', CANCEL)

    run('redirect to protected', 'from.test', '/redirect/basic/main/a', provide())
    run('redirect within directory after auth', 'within.test', '/bounce/main/a?/bounce/main/next', provide())
    run('redirect to same realm elsewhere', 'out.test', '/bounce/main/a?/basic/main/elsewhere', provide())
    run('redirect to other realm', 'realms.test', '/bounce/main/a?/basic/other/a', provide(), provide('other', 'word'))
    run('redirect to public', 'open.test', '/bounce/main/a?/public/a', provide())
    run('redirect then wrong then right', 'again.test', '/redirect/basic/main/a', provide(password='wrong'), provide())

    run('unexpected proxy challenge', 'proxy.test', '/proxy/x')
    run('unexpected proxy challenge, no debugger', 'proxy.test', '/proxy/x', handle_auth=None)

    run('unsupported scheme', 'bearer.test', '/bearer/x/a')
    run('unsupported scheme, no debugger', 'token.test', '/bearer/x/a', handle_auth=None)
    run('non-ascii credentials', 'unicode.test', '/basic/unicode/a', provide('usér', 'päss'), CANCEL)
    run('credentials omitted', 'empty.test', '/basic/empty/a', answer('ProvideCredentials'), CANCEL)

    run('digest wrong user then right', 'digest.test', '/digest/main/a', provide('nobody'), provide())
    run('digest same directory', 'digest.test', '/digest/main/b')
    run('digest, no debugger', 'hashed.test', '/digest/main/a', handle_auth=None)

    run('realm rejected: provide', 'stale.test', '/basic/moved/a', provide(password='again'))
    origin.passwords['moved'] = 'user:later'
    run('realm rejected: silent retry then challenge', 'stale.test', '/elsewhere/moved/b', provide(password='later'))
    origin.passwords['moved'] = 'user:latest'
    run('realm rejected: without debugger', 'stale.test', '/further/moved/c', handle_auth=None)
    run('realm rejected: entry is gone', 'stale.test', '/further/moved/c', CANCEL)

    run('url credentials', 'user:pass@embedded.test', '/basic/main/a')
    run('url credentials, no debugger', 'user:pass@quiet.test', '/basic/main/a', handle_auth=None)
    run('wrong url credentials', 'user:no@rejected.test', '/basic/main/a', CANCEL)

    answer_default = ('Fetch.continueWithAuth', {'authChallengeResponse': {'response': 'Default'}})
    for name, command in (
            ('continueRequest', ('Fetch.continueRequest', {})),
            ('failRequest', ('Fetch.failRequest', {'errorReason': 'Failed'})),
            ('fulfillRequest', ('Fetch.fulfillRequest', {'responseCode': 200})),
            ('unrecognized response', ('Fetch.continueWithAuth', {'authChallengeResponse': {'response': 'Nope'}})),
            ('empty response', ('Fetch.continueWithAuth', {'authChallengeResponse': {}})),
            ('numeric username', ('Fetch.continueWithAuth',
                                  {'authChallengeResponse': {'response': 'ProvideCredentials', 'username': 7}})),
            ('missing response', ('Fetch.continueWithAuth', {})),
            ('unknown id', ('Fetch.continueWithAuth', {'requestId': 'interception-job-999.0',
                                                       'authChallengeResponse': {'response': 'Default'}}))):
        host = name.replace(' ', '-').lower()
        observed[f'at challenge: {name}'] = browser.command_at_pause(f'http://{host}.test/basic/main/a', command, challenged=True)
    observed['at request: continueWithAuth'] = browser.command_at_pause('http://early.test/basic/main/a', answer_default,
                                                                        challenged=False)

    def abandon_challenge(name: str, release: tuple[str, dict[str, object]]) -> None:
        session = browser.session(True)
        request = browser.start(session, f'http://held-{name}.test/basic/main/a')
        client.send('Fetch.continueRequest', {'requestId': request}, session, timeout=5)
        client.wait_event('Fetch.authRequired', session, timeout=5)
        origin.drain()
        client.next_id += 1
        client.socket.send_text(json.dumps({'id': client.next_id, 'method': release[0], 'params': release[1],
                                            'sessionId': session}))
        observed[f'{name} during challenge'] = (browser.outcome(session), origin.drain())

    abandon_challenge('disable', ('Fetch.disable', {}))
    abandon_challenge('navigate', ('Page.navigate', {'url': 'http://away.test/public/a'}))
    return observed


def observe(chrome: Path | None, root: Path, address: str) -> dict[str, object]:
    AuthSocks.origin = Origin()
    profile = root / ('native' if chrome is not None else 'candidate')
    with browser_session(chrome, profile, root / 'disk', address) as client:
        return exercise(client, AuthSocks.origin)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('scratch', type=Path)
    parser.add_argument('--frozen-browser', type=Path, required=True)
    args = parser.parse_args()
    chrome = args.frozen_browser.resolve(strict=True)
    with TemporaryDirectory(prefix='http-auth-', dir=args.scratch.absolute()) as scratch:
        root = Path(scratch)
        print(root, flush=True)
        fixture.LOG = root / 'relay.jsonl'
        fixture.READY = root / 'unused-readiness'
        with fixture.Server(('127.0.0.1', 0), AuthSocks) as relay:
            address = f'127.0.0.1:{relay.server_address[1]}'
            print(address, flush=True)
            thread = Thread(target=relay.serve_forever)
            thread.start()
            try:
                native = observe(chrome, root, address)
                (args.scratch.absolute() / 'auth-native.json').write_text(json.dumps(native, indent=1))
                for key, value in native.items():
                    print(f'NATIVE {key}: {value}', file=__import__('sys').stderr)
                candidate = observe(None, root, address)
            finally:
                relay.shutdown()
                thread.join()
    differences = [f'{name}:\n  native    {native[name]}\n  candidate {candidate.get(name)}'
                   for name in native if native[name] != candidate.get(name)]
    if differences:
        raise ValueError('\n'.join(differences))


if __name__ == '__main__':
    run_interruptible(main)
