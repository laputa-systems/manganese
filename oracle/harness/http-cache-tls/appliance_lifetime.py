"""Compare cache reuse across browser and appliance restarts."""

import argparse
import base64
import hashlib
import json
from pathlib import Path
import subprocess
import sys
from time import monotonic, sleep

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
sys.path.insert(0, str(ROOT / 'oracle/harness/https'))
import appliance
import fixture
import launch
from witness_signals import run_interruptible


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog='Example: python3 -B oracle/harness/http-cache-tls/appliance_lifetime.py /path/to/verified/browser /path/to/document_service. Ctrl-C removes the session and exits by SIGINT; further interrupts are ignored during cleanup.')
    parser.add_argument('browser_root', type=Path, help='verified extracted Hydrogen browser root')
    parser.add_argument('candidate', type=Path, help='adapted document-service executable')
    args = parser.parse_args()
    browser_root = args.browser_root.resolve(strict=True)
    candidate = args.candidate.resolve(strict=True)
    with candidate.open('rb') as binary:
        candidate_hash = hashlib.file_digest(binary, 'sha256').hexdigest()
    if browser_root.parent.name != '0103d7fded225b8c03883cb82fd15887939facafaba33d75d7831dcb2fa926e7' or not (browser_root.parent / 'verified').is_file():
        raise ValueError('browser root is not the pinned verified Hydrogen extraction')
    cases, policy, _, _ = fixture.sample()
    run_dir = launch.new_run_dir('http-cache-appliance-lifetime', 'headless')
    files = run_dir / 'fixture'
    files.mkdir()
    (files / 'chain.pem').write_text(''.join(fixture.pem(cert.der) for cert in cases[0]['chain']))
    (files / 'key.pem').write_bytes(cases[0]['key'].path.read_bytes())
    (files / 'root.der').write_bytes(base64.b64decode(policy['CACertificates'][0]))
    launch.ensure_probe_image()
    result = {}
    for writer, reader in [('frozen', 'frozen'), ('candidate', 'candidate'), ('frozen', 'candidate'), ('candidate', 'frozen')]:
        case = run_dir / f'{writer}-{reader}'
        case.mkdir()
        observations = []
        for generation in range(2):
            name = f'manganese-cache-lifetime-{run_dir.name}-{writer}-{reader}-{generation}'
            session = None
            browser = None
            try:
                session = launch.Session(case, browser_root, name)
                session.root('test "$(stat -f -c %T /tmp)" = tmpfs && test ! -e /tmp/cache')
                encoded = base64.b64encode(json.dumps(policy).encode()).decode('ascii')
                session.root(f'mkdir -p {fixture.POLICY_DIR} && echo {encoded} | base64 -d > {fixture.POLICY_DIR}/{fixture.POLICY_FILE} && chmod 644 {fixture.POLICY_DIR}/{fixture.POLICY_FILE}')
                launch.checked(['docker', 'cp', str(candidate), f'{name}:/tmp/document-service'])
                launch.checked(['docker', 'cp', str(files / 'root.der'), f'{name}:/tmp/root.der'])
                if session.root('sha256sum /tmp/document-service').split()[0] != candidate_hash:
                    raise ValueError('copied candidate differs from the selected executable')
                (files / 'ready').unlink(missing_ok=True)
                mounts = {ROOT / 'oracle/harness/http-cache-tls': '/witness:ro', files: '/fixture'}
                session.sidecar(['python3', '-B', '/witness/peer.py', 'serve'], mounts, detach=True, timeout=15)
                deadline = monotonic() + 15
                while not (files / 'ready').exists():
                    if monotonic() >= deadline:
                        raise TimeoutError('cache peer did not start')
                    sleep(0.05)
                for implementation in ([writer, reader] if generation == 0 else [reader]):
                    if implementation == 'frozen':
                        _, browser = session.start_browser('headless')
                    else:
                        browser = subprocess.Popen(session.as_browser(['/tmp/document-service', '/tmp/root.der'], appliance.ENVIRONMENT),
                                                   stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
                    observe = ['/witness/peer.py', 'observe'] if implementation == 'frozen' else ['/witness/appliance_client.py']
                    observation = json.loads(session.sidecar(['python3', '-B', *observe], mounts, timeout=60))
                    if browser.wait(timeout=15) != 0:
                        raise RuntimeError(f'{implementation} did not exit cleanly')
                    browser = None
                    requests = [json.loads(line) for line in (files / 'requests.jsonl').read_text().splitlines()]
                    response = observation['response']
                    cached = generation == 0 and len(observations) == 1
                    expected_requests = 1 if generation == 0 else 2
                    if (response['status'], response['fromDiskCache'], observation['body'], len(requests)) != (
                        200, cached, {'body': 'cached TLS document', 'base64Encoded': False}, expected_requests
                    ):
                        raise ValueError(f'unexpected {implementation} cache result: {observation}, {requests}')
                    observations.append({'implementation': implementation, 'cached': cached, 'requests': len(requests)})
                    session.root('test -d /tmp/cache && test -n "$(ls -A /tmp/cache)" && test ! -d /profile/Default/Cache && '
                                 'test "$(stat -c %d /tmp/cache)" != "$(stat -c %d /profile)"')
                result[f'{writer}-{reader}'] = observations
            finally:
                if browser is not None and browser.poll() is None:
                    browser.kill()
                    browser.wait()
                if session is not None:
                    session.close()
                else:
                    launch.run(['docker', 'rm', '-f', name], timeout=15)
        (files / 'requests.jsonl').unlink(missing_ok=True)
        (files / 'connections.jsonl').unlink(missing_ok=True)
    print(json.dumps(result, indent=2))


if __name__ == '__main__':
    run_interruptible(main)
