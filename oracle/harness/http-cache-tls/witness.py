"""Capture trusted HTTPS disk-cache metadata across frozen browser restarts."""

import argparse
import base64
import json
from pathlib import Path
import sys
from time import monotonic, sleep

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
sys.path.insert(0, str(ROOT / 'oracle/harness/https'))
import fixture
import launch
from witness_signals import run_interruptible


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog='Ctrl-C removes the disposable session and exits by SIGINT.')
    parser.add_argument('browser_root', type=Path, help='verified extracted Hydrogen browser root')
    parser.add_argument('--candidate', type=Path, help='document-service executable for one session')
    parser.add_argument('--candidate-first', action='store_true', help='use the candidate as the writer')
    parser.add_argument('--http2', action='store_true', help='use an HTTP/2 origin')
    args = parser.parse_args()
    if args.candidate_first and args.candidate is None:
        parser.error('--candidate-first requires --candidate')
    browser_root = args.browser_root.resolve(strict=True)
    if browser_root.parent.name != '0103d7fded225b8c03883cb82fd15887939facafaba33d75d7831dcb2fa926e7' or not (browser_root.parent / 'verified').is_file():
        raise ValueError('browser root is not the pinned verified Hydrogen extraction')
    cases, policy, _trust, _moment = fixture.sample()
    run_dir = launch.new_run_dir('http-cache-tls', 'headless')
    files = run_dir / 'fixture'
    files.mkdir()
    case = cases[0]
    (files / 'chain.pem').write_text(''.join(fixture.pem(cert.der) for cert in case['chain']))
    (files / 'key.pem').write_bytes(case['key'].path.read_bytes())
    (files / 'root.der').write_bytes(base64.b64decode(policy['CACertificates'][0]))
    launch.ensure_probe_image()
    name = f'manganese-cache-tls-{run_dir.name}'
    session = None
    browser = None
    try:
        session = launch.Session(run_dir, browser_root, name)
        encoded = base64.b64encode(json.dumps(policy).encode()).decode('ascii')
        session.root(f'mkdir -p {fixture.POLICY_DIR} && echo {encoded} | base64 -d > {fixture.POLICY_DIR}/{fixture.POLICY_FILE} && chmod 644 {fixture.POLICY_DIR}/{fixture.POLICY_FILE}')
        mounts = {ROOT / 'oracle/harness/http-cache-tls': '/witness:ro', files: '/fixture'}
        if args.candidate:
            cache = session.profile / 'cache'
            cache.mkdir()
            mounts.update({args.candidate.resolve(strict=True): '/document-service:ro', session.profile: '/profile', cache: '/tmp/cache'})
        session.sidecar(['python3', '-B', '/witness/peer.py', 'serve-h2' if args.http2 else 'serve'], mounts, detach=True)
        deadline = monotonic() + 15
        while not (files / 'ready').exists():
            if monotonic() >= deadline:
                raise TimeoutError('TLS peer did not become ready')
            sleep(0.05)
        observations = []
        first_connections = None
        expected_chain = [base64.b64encode(cert.der).decode('ascii') for cert in case['chain']]
        expected_chain.append(policy['CACertificates'][0])
        for index in range(2):
            use_candidate = args.candidate is not None and (index == 0) == args.candidate_first
            if not use_candidate:
                _, browser = session.start_browser('headless', extra=('--disk-cache-dir=/profile/cache',))
            output = session.sidecar(['python3', '-B', '/witness/peer.py', 'candidate' if use_candidate else 'observe'], mounts, timeout=90)
            observation = json.loads(output)
            observations.append(observation)
            (files / f'observation-{index}.json').write_text(json.dumps(observation, indent=2, sort_keys=True))
            if browser is not None and browser.wait(timeout=15) != 0:
                raise RuntimeError('browser did not exit cleanly')
            browser = None
            connections = (files / 'connections.jsonl').read_text().splitlines()
            requests = (files / 'requests.jsonl').read_text().splitlines()
            response = observation['response']
            if (response['status'], response['statusText'], response['fromDiskCache'], response['protocol'], observation['body']) != (
                200, '' if args.http2 else 'Fine', bool(index), 'h2' if args.http2 else 'http/1.1',
                {'body': 'cached TLS document', 'base64Encoded': False}
            ):
                raise ValueError(f'unexpected response: {observation}')
            if index == 0:
                first_connections = connections
                if not connections or len(requests) != 1:
                    raise ValueError(f'expected one origin GET, got {requests}')
                if not response.get('securityDetails') or not observation['certificates']['tableNames']:
                    raise ValueError(f'missing verified TLS details: {observation}')
            elif connections != first_connections or len(requests) != 1:
                raise ValueError(f'cache hit reached origin: connections={connections}, requests={requests}')
            if observation['certificates']['tableNames'] != expected_chain:
                raise ValueError('verified certificate chain differs')
            details = response.get('securityDetails', {})
            actual_tls = (response.get('securityState'), details.get('protocol'), details.get('cipher'),
                          details.get('keyExchange'), details.get('certificateTransparencyCompliance'))
            expected_tls = ('secure', 'TLS 1.3', 'AES_256_GCM', '', 'unknown' if index else 'not-compliant')
            if actual_tls != expected_tls or (index == 1 and response.get('encodedDataLength') != 0):
                raise ValueError(f'unexpected TLS metadata: {actual_tls}, encodedDataLength={response.get("encodedDataLength")}')
        print(json.dumps({'run_dir': str(run_dir), 'network': observations[0], 'cached': observations[1]}, indent=2))
    finally:
        if browser is not None and browser.poll() is None:
            browser.kill()
            browser.wait()
        if session is not None:
            session.close()
        else:
            launch.run(['docker', 'rm', '-f', name])


if __name__ == '__main__':
    run_interruptible(main)
