"""Compare combined HTTP authentication challenges and authorization retries."""

import argparse
import contextlib
import json
import os
import pathlib
import signal
import subprocess
import sys
import tempfile
import threading
import time
from dataclasses import dataclass

ROOT = pathlib.Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/harness/http-auth-digest'))
from witness import Cdp, Interrupted, Origin, auth_page, chrome_path, finish, interrupt, navigate, verify


@dataclass(frozen=True)
class Case:
    name: str
    field: str | tuple[str, ...]
    scheme: str
    realm: str
    algorithm: str | None = 'MD5'
    qop: str = 'auth'
    userhash: bool = False
    nonce: str = 'testnonce'

    def challenges(self) -> tuple[str, ...]:
        return (self.field,) if isinstance(self.field, str) else self.field


CASES = [
    Case('basic-first', 'Basic realm="basic", Digest realm="witness", nonce="testnonce", qop="auth", algorithm=MD5', 'basic', 'basic'),
    Case('digest-first', 'Digest realm="witness", nonce="testnonce", qop="auth", algorithm=MD5, Basic realm="basic"', 'digest', 'witness'),
    Case('digest-quoted-comma', 'Digest realm="witness", nonce="testnonce", qop="auth,auth-int", algorithm=MD5, Basic realm="basic"', 'digest', 'witness'),
    Case('quoted-comma', 'Basic realm="basic, realm", Digest realm="witness", nonce="testnonce", qop="auth,auth-int", algorithm=MD5', 'basic', 'basic, realm', qop='auth'),
    Case('invalid-digest', 'Digest realm="witness", nonce="", Basic realm="basic"', '', ''),
    Case('separate-invalid-digest', ('Digest realm="witness", nonce=""', 'Basic realm="basic"'), 'basic', 'basic'),
    Case('unsupported-token68', 'Negotiate YWJjZA==, Basic realm="basic"', '', ''),
]


def exercise(client: Cdp, origins: list[Origin], address_override: str | None = None, path: str = '/protected?x=1') -> None:
    session = auth_page(client)
    for origin in origins:
        case = origin.case
        address = address_override or f'http://127.0.0.1:{origin.server_port}'
        request, network = navigate(client, session, address + path)
        if not case.scheme:
            finish(client, session, network)
            if any(event.get('method') == 'Fetch.authRequired' and event.get('sessionId') == session for event in client.events):
                raise ValueError(f'{case.name}: unexpected authentication prompt')
            if origin.authorizations != [None]:
                raise ValueError(f'{case.name}: unexpected retry: {origin.authorizations}')
            print(json.dumps({'case': case.name, 'authenticated': False}), flush=True)
            continue
        challenge = client.wait_event('Fetch.authRequired', session, timeout=5)
        details = challenge['authChallenge']
        print(json.dumps({'case': case.name, 'challenge': details}), flush=True)
        expected = {'source': 'Server', 'origin': address, 'scheme': case.scheme, 'realm': case.realm}
        if details != expected or challenge['requestId'] != request:
            raise ValueError(f'{case.name}: unexpected challenge: {details}')
        client.send('Fetch.continueWithAuth', {'requestId': request,
            'authChallengeResponse': {'response': 'ProvideCredentials', 'username': 'user', 'password': 'pass'}}, session)
        if origin.response_headers:
            while (event := client.wait_event('Network.responseReceived', session, timeout=5))['requestId'] != network:
                pass
            response = event['response']
            headers = {name.lower(): value for name, value in response['headers'].items()}
            if response['status'] != 200 or headers.get('x-document-head') != dict(origin.response_headers)['X-Document-Head']:
                raise ValueError('document CDP response lost the authenticated origin header')
            if visible := {'set-cookie', 'set-cookie2', 'clear-site-data'} & headers.keys():
                raise ValueError(f'document CDP response included filtered headers {sorted(visible)}')
        finish(client, session, network)
        if origin.body:
            receipt = client.send('Network.getResponseBody', {'requestId': network}, session)
            if receipt != {'base64Encoded': False, 'body': origin.body.decode('ascii')}:
                raise ValueError('document bytes differ from the authenticated origin response')
            print(json.dumps({'case': case.name, 'documentBytes': len(origin.body)}), flush=True)
        if len(origin.authorizations) != 2 or origin.authorizations[0] is not None:
            raise ValueError(f'{case.name}: expected one authorized retry: {origin.authorizations}')
        value = origin.authorizations[1]
        if value is None:
            raise ValueError(f'{case.name}: missing authorization')
        if case.scheme == 'basic':
            if value != 'Basic dXNlcjpwYXNz':
                raise ValueError(f'{case.name}: unexpected authorization: {value}')
        else:
            verify(value, case, path)
        print(json.dumps({'case': case.name, 'authorization': case.scheme}), flush=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog='Example: python3 -B oracle/harness/http-auth-combined/witness.py "$BROWSER/chrome"')
    parser.add_argument('chrome', nargs='?', type=chrome_path, help='path to the pinned browser executable')
    parser.add_argument('--candidate', action='store_true', help='read the candidate CDP endpoint from stdin')
    parser.add_argument('--managed', choices=('basic', 'digest'), help='exercise the running managed Hydrogen session')
    parser.add_argument('--document-service', type=pathlib.Path, help='launch the candidate for the managed policy comparison')
    parser.add_argument('--document-path', default='/protected?x=1', help='request target for the managed navigation')
    parser.add_argument('--inline-response-head', action='store_true', help='return a document header larger than the primary IPC block')
    parser.add_argument('--probe-and-close', action='store_true', help='run the appliance shutdown probe after the managed Hydrogen comparison')
    args = parser.parse_args()
    if args.probe_and_close and (not args.managed or args.document_service):
        parser.error('--probe-and-close requires a running managed Hydrogen session')
    if args.inline_response_head and args.managed != 'digest':
        parser.error('--inline-response-head requires the managed Digest document')
    if args.document_service and not args.managed:
        parser.error('--document-service requires --managed')
    if sum((args.candidate, args.chrome is not None, args.managed is not None)) != 1:
        parser.error('choose a Hydrogen executable, --candidate, or --managed')
    with contextlib.ExitStack() as cleanup:
        origins = []
        cases = CASES
        if args.managed:
            cases = [Case('managed-schemes', ('Basic realm="basic"', 'Digest realm="witness", nonce="testnonce", qop="auth", algorithm=MD5'),
                          args.managed, 'witness' if args.managed == 'digest' else 'basic')]
        response_headers = (('X-Document-Head', 'r' * 8192), ('sEt-CoOkIe', 'witness=1; Path=/'),
                            ('Set-Cookie2', 'legacy=2'), ('Clear-Site-Data', '"unknown-witness-type"')) if args.inline_response_head else ()
        for case in cases:
            origin = Origin(case, b'<!--' + os.urandom(4096).hex().encode() + b'-->' if args.managed else b'', response_headers)
            cleanup.callback(origin.server_close)
            thread = threading.Thread(target=origin.serve_forever)
            thread.start()
            cleanup.callback(thread.join)
            cleanup.callback(origin.shutdown)
            origins.append(origin)
        if args.managed:
            from contract import fixture
            evidence = cleanup.enter_context(tempfile.TemporaryDirectory())
            fixture.LOG = pathlib.Path(evidence) / 'connects.jsonl'
            class AuthRelay(fixture.Socks):
                http_address = origins[0].server_address
            relay = cleanup.enter_context(fixture.Server(('127.0.0.1', 1080), AuthRelay))
            worker = threading.Thread(target=relay.serve_forever)
            worker.start()
            cleanup.callback(worker.join)
            cleanup.callback(relay.shutdown)
            service = None
            if args.document_service:
                service = subprocess.Popen([args.document_service, '/root.der'])
                def stop_service() -> None:
                    if service.poll() is None:
                        service.kill()
                    service.wait()
                cleanup.callback(stop_service)
            client = Cdp.connect_when_ready()
            cleanup.callback(client.close)
            if service:
                owner = pathlib.Path(f'/proc/{service.pid}')
                child_pid, = (owner / f'task/{service.pid}/children').read_text().split()
                child = pathlib.Path('/proc') / child_pid
                if not os.path.samefile(owner / 'exe', child / 'exe'):
                    raise ValueError('document launcher did not exec its own network role')
            exercise(client, origins, 'http://localhost', args.document_path)
            tunnels = [json.loads(line) for line in fixture.LOG.read_text().splitlines()]
            if sum(row['host'] == 'localhost' and row['port'] == 80 for row in tunnels) < 2:
                raise ValueError('expected separate SOCKS tunnels for the challenge and retry')
            if args.probe_and_close:
                subprocess.run([sys.executable, '-B', '/launch/probe.py', '--close'], check=True, timeout=70)
            if service:
                client.send('Browser.close')
                if service.wait(timeout=8) or child.exists():
                    raise ValueError('document launcher failed to shut down and reap the network role')
            return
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


if __name__ == '__main__':
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP, signal.SIGQUIT):
        signal.signal(sig, interrupt)
    try:
        main()
    except Interrupted as error:
        signal.signal(error.signum, signal.SIG_DFL)
        os.kill(os.getpid(), error.signum)
