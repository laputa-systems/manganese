"""Compare Digest credentials sent to controlled origins by Hydrogen and Manganese."""

import argparse
import contextlib
from dataclasses import dataclass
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
    def __init__(self, case: Case) -> None:
        super().__init__(('127.0.0.1', 0), Request)
        self.authorizations: list[str | None] = []
        self.case = case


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
        self.send_response(200 if authorization else 401)
        if not authorization:
            for value in origin.case.challenges():
                self.send_header('WWW-Authenticate', value)
        self.send_header('Content-Length', '0')
        self.send_header('Cache-Control', 'no-store')
        self.end_headers()

    def log_message(self, *_args: object) -> None:
        pass


def verify(value: str, case: Case) -> str | None:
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
    if parts['nonce'] != case.nonce or parts['uri'] != '/protected?x=1':
        raise ValueError(f'{case.name}: wrong server nonce or request target')
    ha1 = digest('user:witness:pass')
    ha2 = digest('GET:/protected?x=1')
    if (case.algorithm or '').endswith('-sess'):
        ha1 = digest(f"{ha1}:{case.nonce}:{parts['cnonce']}")
    if case.qop == 'auth':
        nonce = parts['cnonce']
        if parts['qop'] != 'auth' or parts['nc'] != '00000001' or not re.fullmatch('[0-9a-f]{16}', nonce):
            raise ValueError(f'{case.name}: wrong qop, nonce count or client nonce')
        expected = digest(f"{ha1}:{case.nonce}:{parts['nc']}:{nonce}:auth:{ha2}")
    else:
        if {'qop', 'nc', 'cnonce'} & parts.keys():
            raise ValueError(f'{case.name}: expected the legacy Digest response')
        expected = digest(f'{ha1}:{case.nonce}:{ha2}')
    if parts['response'] != expected:
        raise ValueError(f'{case.name}: Digest response did not authenticate the request')
    return parts.get('cnonce')


def exercise(client: Cdp, origins: list[Origin]) -> None:
    session = client.page()
    client.send('Network.enable', {}, session)
    client.send('Fetch.enable', {'handleAuthRequests': True}, session)
    nonces: set[str] = set()
    for origin in origins:
        case = origin.case
        url = f'http://127.0.0.1:{origin.server_port}/protected?x=1'
        client.next_id += 1
        client.socket.send_text(json.dumps({'id': client.next_id, 'method': 'Page.navigate',
                                            'params': {'url': url}, 'sessionId': session}))
        while True:
            paused = client.wait_event('Fetch.requestPaused', session)
            client.send('Fetch.continueRequest', {'requestId': paused['requestId']}, session)
            if paused['request']['url'] == url:
                break
        if case.nonce:
            challenge = client.wait_event('Fetch.authRequired', session, timeout=5)
            details = {'source': 'Server', 'origin': f'http://127.0.0.1:{origin.server_port}',
                       'scheme': 'digest', 'realm': 'witness'}
            if challenge['authChallenge'] != details or challenge['requestId'] != paused['requestId']:
                raise ValueError(f'{case.name}: the challenge changed the request identity')
            client.send('Fetch.continueWithAuth', {'requestId': challenge['requestId'],
                'authChallengeResponse': {'response': 'ProvideCredentials', 'username': 'user', 'password': 'pass'}}, session)
        while True:
            finished = client.wait_event('Network.loadingFinished', session, timeout=5)
            if finished['requestId'] == paused['networkId']:
                break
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
    args = parser.parse_args()
    if args.candidate == (args.chrome is not None):
        parser.error('supply either an executable Hydrogen browser or --candidate')
    with contextlib.ExitStack() as cleanup:
        origins = []
        for case in CASES:
            origin = Origin(case)
            cleanup.callback(origin.server_close)
            thread = threading.Thread(target=origin.serve_forever)
            thread.start()
            cleanup.callback(thread.join)
            cleanup.callback(origin.shutdown)
            origins.append(origin)
        if args.candidate:
            print(*(origin.server_port for origin in origins), flush=True)
            client = Cdp.connect(sys.stdin.readline().strip())
            cleanup.callback(client.close)
            exercise(client, origins)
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
            exercise(client, origins)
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
