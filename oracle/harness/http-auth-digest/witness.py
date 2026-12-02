import argparse
import contextlib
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

CASES = [
    ('md5', ['Digest realm="witness", nonce="testnonce", qop="auth", algorithm=MD5']),
    ('sha256', ['Digest realm="witness", nonce="testnonce", qop="auth", algorithm=SHA-256']),
    ('select', ['Basic realm="basic"', 'Digest realm="witness", nonce="testnonce", qop="auth", algorithm=MD5']),
    ('unsupported', ['Digest realm="witness", nonce="testnonce", qop="auth-int", algorithm=MD5']),
]

class Origin(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == '/favicon.ico':
            self.send_response(404)
            self.end_headers()
            return
        authorization = self.headers.get('Authorization')
        self.server.requests.append(authorization)
        self.send_response(200 if authorization else 401)
        if not authorization:
            for value in self.server.challenges:
                self.send_header('WWW-Authenticate', value)
        self.send_header('Content-Length', '0')
        self.end_headers()

    def log_message(self, *_args):
        pass

def verify(value, algorithm):
    assert value.startswith('Digest '), value
    parts = dict((k.lower(), quoted or bare) for k, quoted, bare in
                 re.findall(r'(\w+)=(?:"([^"\\]*)"|([^, ]+))', value))
    hash_name = {'md5': 'md5', 'sha256': 'sha256', 'legacy': 'md5'}[algorithm]
    h = lambda text: hashlib.new(hash_name, text.encode()).hexdigest()
    assert parts['username'] == 'user' and parts['realm'] == 'witness'
    assert parts['nonce'] == 'testnonce' and parts['uri'] == '/protected?x=1'
    if algorithm == 'legacy':
        assert not ({'qop', 'nc', 'cnonce'} & parts.keys())
        expected = h(f"{h('user:witness:pass')}:testnonce:{h('GET:/protected?x=1')}")
    else:
        assert parts['qop'] == 'auth' and parts['nc'] == '00000001' and parts['cnonce']
        expected = h(f"{h('user:witness:pass')}:testnonce:{parts['nc']}:{parts['cnonce']}:auth:{h('GET:/protected?x=1')}")
    assert parts['response'] == expected, (parts, expected)
    return parts

def main():
    parser = argparse.ArgumentParser(description='Verify Digest authentication with a pinned browser.',
        epilog='Example: LD_LIBRARY_PATH="$BROWSER/lib" python3 -B oracle/harness/http-auth-digest/witness.py "$BROWSER/chrome"')
    parser.add_argument('chrome', help='path to the pinned browser executable')
    args = parser.parse_args()
    with contextlib.ExitStack() as cleanup:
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
            session = client.page()
            client.send('Page.enable', {}, session)
            client.send('Fetch.enable', {'handleAuthRequests': True}, session)
            for name, challenges in CASES:
                origin = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Origin)
                origin.requests, origin.challenges = [], challenges
                thread = threading.Thread(target=origin.serve_forever)
                thread.start()
                try:
                    url = f'http://127.0.0.1:{origin.server_port}/protected?x=1'
                    client.next_id += 1
                    client.socket.send_text(json.dumps({'id': client.next_id, 'method': 'Page.navigate',
                                                        'params': {'url': url}, 'sessionId': session}))
                    while True:
                        paused = client.wait_event('Fetch.requestPaused', session)
                        client.send('Fetch.continueRequest', {'requestId': paused['requestId']}, session)
                        if paused['request']['url'] == url:
                            break
                    challenge = client.wait_event('Fetch.authRequired', session, timeout=10)
                    details = challenge['authChallenge']
                    assert details == {'source': 'Server', 'origin': f'http://127.0.0.1:{origin.server_port}',
                                       'scheme': 'digest', 'realm': 'witness'}, details
                    assert challenge['requestId'] == paused['requestId']
                    client.send('Fetch.continueWithAuth', {'requestId': challenge['requestId'],
                        'authChallengeResponse': {'response': 'ProvideCredentials', 'username': 'user', 'password': 'pass'}}, session)
                    client.wait_event('Page.loadEventFired', session, timeout=10)
                    assert len(origin.requests) == 2 and origin.requests[0] is None, origin.requests
                    parts = verify(origin.requests[1], {'select': 'md5', 'unsupported': 'legacy'}.get(name, name))
                    print(json.dumps({'case': name, 'challenge': details, 'authorization': parts}), flush=True)
                finally:
                    origin.shutdown()
                    thread.join()
                    origin.server_close()
            client.send('Browser.close')
            client.close()
        finally:
            if browser.poll() is None:
                os.killpg(browser.pid, signal.SIGTERM)
            browser.wait(timeout=10)

class Interrupted(BaseException):
    def __init__(self, signum):
        self.signum = signum

def interrupt(signum, _frame):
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
