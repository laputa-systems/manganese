"""Compare Digest credentials sent to controlled origins by Hydrogen and Manganese."""

import argparse
import contextlib
from dataclasses import dataclass, replace
import hashlib
import http.server
import json
import os
import pathlib
import re
import signal
import subprocess
import sys
import tempfile
import threading
import time

ROOT = pathlib.Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
from cdp import Cdp


@dataclass(frozen=True)
class Case:
    name: str
    algorithm: str | None
    qop: str = 'auth'
    userhash: bool = False
    basic: bool = False
    nonce: str = 'testnonce'

    def challenges(self) -> tuple[str, ...]:
        value = f'Digest realm="witness", nonce="{self.nonce}", qop="{self.qop}"'
        if self.algorithm is not None:
            value += ', algorithm=' + self.algorithm
        if self.userhash:
            value += ', userhash=true'
        return ('Basic realm="basic"', value) if self.basic else (value,)


CASES = [
    Case('md5', 'MD5'),
    Case('sha256', 'SHA-256'),
    Case('select-digest', 'MD5', basic=True),
    Case('legacy-qop', 'MD5', qop='auth-int'),
    Case('default-algorithm', None),
    Case('md5-sess', 'MD5-sess'),
    Case('sha256-sess', 'SHA-256-sess'),
    Case('userhash', 'SHA-256', userhash=True),
    Case('empty-nonce', 'SHA-256', nonce=''),
]


class Origin(http.server.ThreadingHTTPServer):
    def __init__(self, case: Case, body: bytes = b'', response_headers: tuple[tuple[str, str], ...] = ()) -> None:
        super().__init__(('127.0.0.1', 0), Request)
        self.body = body
        self.response_headers = response_headers
        self.authorizations: list[str | None] = []
        self.case = case

    def response(self, _path: str, authorization: str | None) -> tuple[int, tuple[str, ...]]:
        return (200, ()) if authorization else (401, self.case.challenges())


class ReuseOrigin(Origin):
    def __init__(self, case: Case) -> None:
        super().__init__(case)
        self.renewed = threading.Event()

    def response(self, path: str, authorization: str | None) -> tuple[int, tuple[str, ...]]:
        if path.startswith('/outside/'):
            return 200, ()
        if path == '/private/stale' and (authorization is None or 'nonce="testnonce"' in authorization):
            return 401, tuple(challenge + ', stale=true' for challenge in replace(self.case, nonce='renewed').challenges())
        if path == '/private/stale':
            self.renewed.set()
        return super().response(path, authorization)


class Request(http.server.BaseHTTPRequestHandler):
    def do_GET(self) -> None:
        if self.path == '/favicon.ico':
            self.send_response(404)
            self.end_headers()
            return
        origin = self.server
        if not isinstance(origin, Origin):
            raise RuntimeError('a Digest fixture requires a Digest origin')
        authorization = self.headers.get('Authorization')
        origin.authorizations.append(authorization)
        status, challenges = origin.response(self.path, authorization)
        holding_stale = isinstance(origin, ReuseOrigin) and self.path == '/private/stale' and status == 401
        self.send_response(status)
        for value in challenges:
            self.send_header('WWW-Authenticate', value)
        body = origin.body if status == 200 else b''
        if body:
            self.send_header('Content-Type', 'text/html; charset=utf-8')
            for name, value in origin.response_headers:
                self.send_header(name, value)
        self.send_header('Content-Length', '4096' if holding_stale else str(len(body)))
        self.send_header('Cache-Control', 'no-store')
        self.end_headers()
        if body:
            self.wfile.write(body)
        if holding_stale and isinstance(origin, ReuseOrigin):
            origin.renewed.wait(10)

    def log_message(self, *_args: object) -> None:
        pass


def verify(value: str, case: Case, uri: str = '/protected?x=1', nonce_count: int = 1) -> str | None:
    if not value.startswith('Digest '):
        raise ValueError('expected an HTTP Digest field')
    parts = {key.lower(): quoted or bare for key, quoted, bare in
             re.findall(r'(\w+)=(?:"([^"\\]*)"|([^, ]+))', value)}
    hash_name = 'sha256' if (case.algorithm or '').startswith('SHA-256') else 'md5'

    def digest(text: str) -> str:
        return hashlib.new(hash_name, text.encode()).hexdigest()

    if parts.get('algorithm') != case.algorithm:
        raise ValueError(f'{case.name}: unexpected algorithm')
    if (parts['username'], parts['realm']) != (digest('user:witness') if case.userhash else 'user', 'witness'):
        raise ValueError(f'{case.name}: wrong username or realm')
    if parts.get('userhash') != ('true' if case.userhash else None):
        raise ValueError(f'{case.name}: wrong userhash parameter')
    if parts['nonce'] != case.nonce or parts['uri'] != uri:
        raise ValueError(f'{case.name}: wrong server nonce or request target')
    ha1 = digest('user:witness:pass')
    ha2 = digest('GET:' + uri)
    if (case.algorithm or '').endswith('-sess'):
        ha1 = digest(f"{ha1}:{case.nonce}:{parts['cnonce']}")
    if case.qop == 'auth':
        nonce = parts['cnonce']
        if parts['qop'] != 'auth' or parts['nc'] != f'{nonce_count:08x}' or not re.fullmatch('[0-9a-f]{16}', nonce):
            raise ValueError(f'{case.name}: wrong qop, nonce count or client nonce')
        expected = digest(f"{ha1}:{case.nonce}:{parts['nc']}:{nonce}:auth:{ha2}")
    else:
        if {'qop', 'nc', 'cnonce'} & parts.keys():
            raise ValueError(f'{case.name}: expected the legacy Digest response')
        expected = digest(f'{ha1}:{case.nonce}:{ha2}')
    if parts['response'] != expected:
        raise ValueError(f'{case.name}: Digest response did not authenticate the request')
    return parts.get('cnonce')


def auth_page(client: Cdp) -> str:
    session = client.page()
    client.send('Network.enable', {}, session)
    client.send('Fetch.enable', {'handleAuthRequests': True}, session)
    return session


def pause(client: Cdp, session: str, url: str) -> tuple[str, str]:
    client.next_id += 1
    client.socket.send_text(json.dumps({'id': client.next_id, 'method': 'Page.navigate',
                                        'params': {'url': url}, 'sessionId': session}))
    while True:
        paused = client.wait_event('Fetch.requestPaused', session)
        if paused['request']['url'] == url:
            return paused['requestId'], paused['networkId']
        client.send('Fetch.continueRequest', {'requestId': paused['requestId']}, session)


def navigate(client: Cdp, session: str, url: str) -> tuple[str, str]:
    request, network = pause(client, session, url)
    client.send('Fetch.continueRequest', {'requestId': request}, session)
    return request, network


def supply(client: Cdp, session: str, request: str, origin: str) -> None:
    challenge = client.wait_event('Fetch.authRequired', session, timeout=5)
    details = {'source': 'Server', 'origin': origin, 'scheme': 'digest', 'realm': 'witness'}
    if challenge['authChallenge'] != details or challenge['requestId'] != request:
        raise ValueError('the Digest challenge changed the request identity')
    client.send('Fetch.continueWithAuth', {'requestId': challenge['requestId'],
        'authChallengeResponse': {'response': 'ProvideCredentials', 'username': 'user', 'password': 'pass'}}, session)


def finish(client: Cdp, session: str, request: str) -> None:
    while True:
        finished = client.wait_event('Network.loadingFinished', session, timeout=5)
        if finished['requestId'] == request:
            return


def exercise(client: Cdp, origins: list[Origin]) -> None:
    session = auth_page(client)
    nonces: set[str] = set()
    for origin in origins:
        case = origin.case
        address = f'http://127.0.0.1:{origin.server_port}'
        request, network = navigate(client, session, address + '/protected?x=1')
        if case.nonce:
            supply(client, session, request, address)
        finish(client, session, network)
        if case.nonce:
            if len(origin.authorizations) != 2:
                raise ValueError(f'{case.name}: expected an unauthenticated request and one authorized retry')
            initial, authorized = origin.authorizations
            if initial is not None or authorized is None:
                raise ValueError(f'{case.name}: expected authorization on the retry')
            nonce = verify(authorized, case)
            if nonce is not None:
                if nonce in nonces:
                    raise ValueError(f'{case.name}: client nonce was reused')
                nonces.add(nonce)
        elif origin.authorizations != [None]:
            raise ValueError(f'{case.name}: a malformed nonce triggered an authorized request')
        print(json.dumps({'case': case.name, 'authenticated': bool(case.nonce)}), flush=True)


def exercise_reuse(client: Cdp, origin: Origin) -> None:
    session = auth_page(client)
    address = f'http://127.0.0.1:{origin.server_port}'
    cases = [
        ('/private/initial', [None, ('testnonce', 1)]),
        ('/private/next', [('testnonce', 2)]),
        ('/private/stale', [('testnonce', 3), ('renewed', 1)]),
        ('/private/retained', [('renewed', 2)]),
        ('/outside/child', [None]),
    ]
    for index, (path, expected) in enumerate(cases):
        start = len(origin.authorizations)
        url = address + path
        if index == 0:
            request, network = navigate(client, session, url)
            supply(client, session, request, address)
        else:
            client.send('Page.navigate', {'url': url}, session, timeout=5)
            while True:
                event = client.wait_event('Network.requestWillBeSent', session, timeout=5)
                if event['request']['url'] == url:
                    network = event['requestId']
                    break
        finish(client, session, network)
        if index == 0:
            reached = len(origin.authorizations)
            pause(client, session, address + '/private/abandoned')
            target = client.send('Target.getTargetInfo', session=session)['targetInfo']['targetId']
            client.send('Target.closeTarget', {'targetId': target})
            if len(origin.authorizations) != reached:
                raise ValueError('the abandoned request reached the origin')
            session = client.page()
            client.send('Network.enable', {}, session)
        actual = origin.authorizations[start:]
        if len(actual) != len(expected):
            raise ValueError(f'{path}: wrong number of requests')
        for field, expectation in zip(actual, expected, strict=True):
            if expectation is None:
                if field is not None:
                    raise ValueError(f'{path}: unexpected authorization')
            else:
                nonce, count = expectation
                if field is None:
                    raise ValueError(f'{path}: expected authorization')
                verify(field, replace(origin.case, nonce=nonce), path, count)
        print(json.dumps({'path': path, 'requests': expected}), flush=True)


def chrome_path(value: str) -> pathlib.Path:
    path = pathlib.Path(value)
    if not path.is_file() or not os.access(path, os.X_OK):
        raise argparse.ArgumentTypeError(f'{value}: expected an executable browser file')
    return path.resolve()


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__,
        epilog='Example: LD_LIBRARY_PATH="$BROWSER/lib" python3 -B oracle/harness/http-auth-digest/witness.py "$BROWSER/chrome"')
    parser.add_argument('chrome', nargs='?', type=chrome_path, help='path to the pinned browser executable')
    parser.add_argument('--candidate', action='store_true', help='read the candidate CDP endpoint from stdin')
    parser.add_argument('--reuse', action='store_true', help='check protection-space reuse and stale nonce recovery')
    args = parser.parse_args()
    if args.candidate == (args.chrome is not None):
        parser.error('supply either an executable Hydrogen browser or --candidate')
    with contextlib.ExitStack() as cleanup:
        origins = []
        for origin in [ReuseOrigin(Case('reuse', 'SHA-256'))] if args.reuse else [Origin(case) for case in CASES]:
            cleanup.callback(origin.server_close)
            thread = threading.Thread(target=origin.serve_forever)
            thread.start()
            cleanup.callback(thread.join)
            cleanup.callback(origin.shutdown)
            if isinstance(origin, ReuseOrigin):
                cleanup.callback(origin.renewed.set)
            origins.append(origin)
        def run(client: Cdp) -> None:
            if args.reuse:
                exercise_reuse(client, origins[0])
            else:
                exercise(client, origins)

        if args.candidate:
            print(*(origin.server_port for origin in origins), flush=True)
            client = Cdp.connect(sys.stdin.readline().strip())
            cleanup.callback(client.close)
            run(client)
            client.send('Browser.close')
            return
        profile = cleanup.enter_context(tempfile.TemporaryDirectory(dir=ROOT / '.work/tmp'))
        browser = subprocess.Popen([args.chrome, '--headless', '--no-sandbox', '--disable-gpu', '--no-proxy-server',
                                    '--remote-debugging-port=0', f'--user-data-dir={profile}', 'about:blank'],
                                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
        try:
            active = pathlib.Path(profile) / 'DevToolsActivePort'
            deadline = time.monotonic() + 20
            while not active.exists():
                if browser.poll() is not None or time.monotonic() > deadline:
                    raise RuntimeError('browser did not start')
                time.sleep(.05)
            port, path = active.read_text().splitlines()[:2]
            client = Cdp(f'ws://127.0.0.1:{port}{path}')
            cleanup.callback(client.close)
            run(client)
            client.send('Browser.close')
        finally:
            if browser.poll() is None:
                os.killpg(browser.pid, signal.SIGTERM)
            browser.wait(timeout=10)


class Interrupted(BaseException):
    def __init__(self, signum: int) -> None:
        self.signum = signum


def interrupt(signum: int, _frame: object) -> None:
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP, signal.SIGQUIT):
        signal.signal(sig, signal.SIG_IGN)
    raise Interrupted(signum)


if __name__ == '__main__':
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP, signal.SIGQUIT):
        signal.signal(sig, interrupt)
    try:
        main()
    except Interrupted as error:
        signal.signal(error.signum, signal.SIG_DFL)
        os.kill(os.getpid(), error.signum)
