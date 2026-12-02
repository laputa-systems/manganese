import argparse
import contextlib
import http.server
import json
import os
import pathlib
import signal
import subprocess
import sys
import tempfile
import threading
import time

ROOT = pathlib.Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
from cdp import Cdp

requests = []

class Origin(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == '/favicon.ico':
            self.send_response(404)
            self.end_headers()
            return
        authorization = self.headers.get('Authorization')
        requests.append((self.server.server_port, self.path, authorization))
        public = self.path.startswith(('/outside/', '/private-suffix/'))
        if public or (authorization == 'Basic dXNlcjpwYXNz' and self.path != '/private/revoke'):
            self.send_response(200)
        else:
            self.send_response(401)
            self.send_header('WWW-Authenticate', 'bAsIc realm="witness realm"')
        self.send_header('Content-Length', '0')
        self.send_header('Cache-Control', 'no-store')
        self.end_headers()

    def log_message(self, *_args):
        pass


class Interrupted(BaseException):
    def __init__(self, signum):
        self.signum = signum


def interrupt(signum, _frame):
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP, signal.SIGQUIT):
        signal.signal(sig, signal.SIG_IGN)
    raise Interrupted(signum)


def chrome_path(value):
    path = pathlib.Path(value)
    if not path.is_file() or not os.access(path, os.X_OK):
        raise argparse.ArgumentTypeError(f'{value}: expected an executable browser file')
    return path.resolve()


def protection_space(client: Cdp, session: str, port: int, other_port: int) -> None:
    token = 'Basic dXNlcjpwYXNz'
    cases = [
        (port, '/private/first', 'ProvideCredentials', [None, token]),
        (port, '/private/next', None, [token]),
        (port, '/private/nested/child', None, [token]),
        (port, '/private-suffix/child', None, [None]),
        (port, '/outside/child', None, [None]),
        (other_port, '/private/next', 'CancelAuth', [None]),
        (port, '/private/revoke', 'CancelAuth', [token]),
        (port, '/private/after-rejection', 'CancelAuth', [None]),
    ]
    for port, path, action, expected in cases:
        start = len(requests)
        url = f'http://127.0.0.1:{port}{path}'
        client.next_id += 1
        client.socket.send_text(json.dumps({'id': client.next_id, 'method': 'Page.navigate',
                                            'params': {'url': url}, 'sessionId': session}))
        while True:
            paused = client.wait_event('Fetch.requestPaused', session)
            client.send('Fetch.continueRequest', {'requestId': paused['requestId']}, session)
            if paused['request']['url'] == url:
                break
        paused_authorization = any(name.lower() == 'authorization' for name in paused['request']['headers'])
        if action is not None:
            challenge = client.wait_event('Fetch.authRequired', session, timeout=5)
            assert challenge['requestId'] == paused['requestId'], challenge
            response = {'response': action}
            if action == 'ProvideCredentials':
                response.update(username='user', password='pass')
            client.send('Fetch.continueWithAuth', {'requestId': paused['requestId'], 'authChallengeResponse': response}, session)
        while True:
            finished = client.wait_event('Network.loadingFinished', session, timeout=5)
            if finished['requestId'] == paused['networkId']:
                break
        actual = [value for observed_port, observed_path, value in requests[start:] if observed_port == port and observed_path == path]
        print(json.dumps({'path': path, 'authorization': [value is not None for value in actual],
                          'visible_at_pause': paused_authorization}), flush=True)
        if actual != expected or paused_authorization:
            raise ValueError(f'unexpected Basic credential reuse for {path}')


def auth_page(client: Cdp) -> str:
    session = client.page()
    client.send('Network.enable', {}, session)
    client.send('Page.enable', {}, session)
    client.send('Fetch.enable', {'handleAuthRequests': True}, session)
    return session


def main():
    parser = argparse.ArgumentParser(
        description='Compare HTTP Basic authentication with a pinned Hydrogen browser.',
        epilog='Example: LD_LIBRARY_PATH="$BROWSER/lib" python3 -B oracle/harness/http-auth/witness.py "$BROWSER/chrome"')
    parser.add_argument('chrome', nargs='?', type=chrome_path, help='path to the executable Hydrogen browser')
    parser.add_argument('--protection-space', action='store_true', help='check credential reuse across paths and origins')
    parser.add_argument('--candidate', action='store_true', help='read the candidate CDP endpoint from stdin')
    args = parser.parse_args()
    if args.candidate and (args.chrome or not args.protection_space):
        parser.error('--candidate requires --protection-space and no browser executable')
    if not args.candidate and not args.chrome:
        parser.error('supply an executable Hydrogen browser or --candidate')
    with contextlib.ExitStack() as cleanup:
        origins = []
        for _ in range(2 if args.protection_space else 4):
            origin = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Origin)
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
            protection_space(client, auth_page(client), origins[0].server_port, origins[1].server_port)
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
            observed = []
            receive = client._receive
            def record(deadline):
                message = receive(deadline)
                if message.get('method', '').startswith(('Fetch.', 'Network.')):
                    observed.append(message)
                return message
            client._receive = record
            session = auth_page(client)
            if args.protection_space:
                protection_space(client, session, origins[0].server_port, origins[1].server_port)
                client.send('Browser.close')
                client.close()
                return
            for index, origin in enumerate(origins):
                url = f'http://127.0.0.1:{origin.server_port}/protected'
                client.next_id += 1
                client.socket.send_text(json.dumps({'id': client.next_id, 'method': 'Page.navigate',
                                                    'params': {'url': url}, 'sessionId': session}))
                while True:
                    paused = client.wait_event('Fetch.requestPaused', session)
                    client.send('Fetch.continueRequest', {'requestId': paused['requestId']}, session)
                    if paused['request']['url'] == url:
                        break
                challenge = client.wait_event('Fetch.authRequired', session)
                details = challenge['authChallenge']
                assert details == {'source': 'Server', 'origin': f'http://127.0.0.1:{origin.server_port}',
                                   'scheme': 'basic', 'realm': 'witness realm'}, details
                assert requests[-1] == (origin.server_port, '/protected', None), requests
                assert paused['resourceType'] == 'Document'
                assert challenge['requestId'] == paused['requestId']
                assert challenge['request'] == paused['request']
                assert challenge['frameId'] == paused['frameId']
                assert challenge['resourceType'] == 'Document'
                assert paused.get('networkId')
                assert 'networkId' not in challenge
                response = ['ProvideCredentials', 'ProvideCredentials', 'CancelAuth', 'Default'][index]
                auth = {'response': response}
                if response == 'ProvideCredentials':
                    auth.update(username='user', password='pass')
                client.send('Fetch.continueWithAuth', {'requestId': challenge['requestId'],
                            'authChallengeResponse': auth}, session)
                client.wait_event('Page.loadEventFired', session, timeout=10)
                relevant = [event for event in observed if event['params'].get('requestId') == paused['requestId']]
                assert [event['method'] for event in relevant] == ['Fetch.requestPaused', 'Fetch.authRequired'], relevant
                matching = [entry for entry in requests if entry[0] == origin.server_port]
                expected = [(origin.server_port, '/protected', None)]
                if response == 'ProvideCredentials':
                    expected.append((origin.server_port, '/protected', 'Basic dXNlcjpwYXNz'))
                assert matching == expected, matching
                network = [event for event in observed if event.get('params', {}).get('requestId') == paused['networkId']]
                assert sum(event['method'] == 'Network.requestWillBeSent' for event in network) == 1
                status = 200 if response == 'ProvideCredentials' else 401
                assert [event['params']['statusCode'] for event in network if event['method'] == 'Network.responseReceivedExtraInfo'] == [status]
                print(json.dumps({'origin': index, 'response': response, 'challenge': details,
                                  'order': [event['method'] for event in observed if event.get('params', {}).get('requestId') in (paused['networkId'], paused['requestId'])],
                                  'network': [(event['method'], event['params'].get('statusCode'), event['params'].get('response', {}).get('status')) for event in network],
                                  'requests': matching, 'fetch_order': [event['method'] for event in relevant],
                                  'paused_ids': {key: paused[key] for key in ('requestId', 'networkId') if key in paused},
                                  'challenge_ids': {key: challenge[key] for key in ('requestId', 'networkId') if key in challenge}}))
                observed.clear()
            client.send('Browser.close')
            client.close()
        finally:
            if browser.poll() is None:
                os.killpg(browser.pid, signal.SIGTERM)
            browser.wait(timeout=10)

if __name__ == '__main__':
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP, signal.SIGQUIT):
        signal.signal(sig, interrupt)
    try:
        main()
    except Interrupted as error:
        signal.signal(error.signum, signal.SIG_DFL)
        os.kill(os.getpid(), error.signum)
