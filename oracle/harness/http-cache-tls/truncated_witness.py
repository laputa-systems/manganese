"""Observe recovery of a truncated trusted HTTPS response across browser restarts."""

import argparse
import base64
import hashlib
import json
from pathlib import Path
import struct
import sys
from time import monotonic, sleep

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
sys.path.insert(0, str(ROOT / 'oracle/harness/https'))
import fixture
import launch
from witness_signals import run_interruptible

ENTITY = ''.join(chr(33 + ((index * 37 + index // 251) % 90)) for index in range(262144)).encode('ascii')


def inspect(cache: Path, chain: list[str], *, candidate: bool) -> dict:
    paths = [path for path in cache.rglob('*_0') if b'HTTP/1.1 200' in path.read_bytes()]
    if len(paths) != 1:
        raise ValueError(f'expected one metadata stream: {paths}')
    raw = paths[0].read_bytes()
    position = raw.index(b'HTTP/1.1 200') - 40
    payload_size, flags, extra = struct.unpack_from('<III', raw, position)
    length = struct.unpack_from('<I', raw, position + 36)[0]
    headers = raw[position + 40:position + 40 + length]
    position += 40 + ((length + 3) & ~3)
    count = struct.unpack_from('<I', raw, position)[0]
    position += 4
    certs = []
    for _ in range(count):
        length = struct.unpack_from('<I', raw, position)[0]
        position += 4
        certs.append(base64.b64encode(raw[position:position + length]).decode('ascii'))
        position += (length + 3) & ~3
    cert_status, connection_status = struct.unpack_from('<II', raw, position)
    expected_flags = (0x80051503, 4) if candidate else (0x82475503, 6)
    if (flags, extra) != expected_flags or (cert_status, connection_status) != (0, 0x00601302):
        raise ValueError(f'truncated TLS metadata differs: {flags:#x}, {extra}, {cert_status}, {connection_status:#x}')
    if certs != chain:
        raise ValueError('certificate chain differs')
    files = []
    for path in sorted(cache.rglob('*')):
        if path.is_file():
            data = path.read_bytes()
            files.append({'path': str(path.relative_to(cache)), 'size': len(data),
                          'prefix_offset': data.find(ENTITY[:65536]),
                          'sha256': hashlib.sha256(data).hexdigest()})
    if sum(file['prefix_offset'] >= 0 for file in files) != 1:
        raise ValueError(f'expected exact prefix on disk: {files}')
    return {'payload_size': payload_size, 'flags': flags, 'extra_flags': extra, 'headers': headers.decode('latin-1'),
            'certificates': len(certs), 'cert_status': cert_status, 'connection_status': connection_status,
            'files': files}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog='Example: python3 -B oracle/harness/http-cache-tls/truncated_witness.py /path/to/verified/browser. Ctrl-C stops the session and exits by SIGINT; a second Ctrl-C forces exit.')
    parser.add_argument('browser_root', type=Path, help='verified extracted Hydrogen browser root')
    parser.add_argument('--candidate', type=Path, help='document-service executable for a writer or reader session')
    parser.add_argument('--candidate-first', action='store_true', help='use the candidate to write the truncated response')
    parser.add_argument('--changed', action='store_true', help='replace the entity and ETag on recovery')
    args = parser.parse_args()
    if args.candidate_first and args.candidate is None:
        parser.error('--candidate-first requires --candidate')
    browser_root = args.browser_root.resolve(strict=True)
    if browser_root.parent.name != '0103d7fded225b8c03883cb82fd15887939facafaba33d75d7831dcb2fa926e7' or not (browser_root.parent / 'verified').is_file():
        raise ValueError('browser root is not the pinned verified Hydrogen extraction')
    cases, policy, _trust, _moment = fixture.sample()
    run_dir = launch.new_run_dir('http-cache-tls-truncated', 'headless')
    files = run_dir / 'fixture'
    files.mkdir()
    case = cases[0]
    (files / 'chain.pem').write_text(''.join(fixture.pem(cert.der) for cert in case['chain']))
    (files / 'key.pem').write_bytes(case['key'].path.read_bytes())
    (files / 'root.der').write_bytes(base64.b64decode(policy['CACertificates'][0]))
    if args.changed:
        (files / 'changed').touch()
    launch.ensure_probe_image()
    name = f'manganese-cache-truncated-{run_dir.name}'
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
        session.sidecar(['python3', '-B', '/witness/peer.py', 'serve-truncated'], mounts, detach=True)
        deadline = monotonic() + 15
        while not (files / 'ready').exists():
            if monotonic() >= deadline:
                raise TimeoutError('TLS peer did not become ready')
            sleep(0.05)
        chain = [base64.b64encode(cert.der).decode('ascii') for cert in case['chain']] + [policy['CACertificates'][0]]
        observations = []
        for index in range(3):
            use_candidate = args.candidate is not None and (index == 0) == args.candidate_first
            observer = 'candidate' if use_candidate else 'observe'
            if index == 0:
                observer += '-truncated'
            if not use_candidate:
                _, browser = session.start_browser('headless', extra=('--disk-cache-dir=/profile/cache',))
            output = session.sidecar(['python3', '-B', '/witness/peer.py', observer], mounts, timeout=90)
            observation = json.loads(output)
            if browser is not None and browser.wait(timeout=15) != 0:
                raise RuntimeError('browser did not exit cleanly')
            browser = None
            observations.append(observation)
            if index == 0:
                layout = inspect(session.profile / 'cache', chain, candidate=use_candidate)
            else:
                if observation['certificates'].get('tableNames') != chain:
                    raise ValueError('served certificate chain differs')
                body = observation.pop('body')
                expected = ENTITY[::-1] if args.changed else ENTITY
                if body != {'body': expected.decode('ascii'), 'base64Encoded': False}:
                    raise ValueError('recovered entity differs')
                observation['body_length'] = len(body['body'])
                observation['body_sha256'] = hashlib.sha256(body['body'].encode('ascii')).hexdigest()
        requests = [json.loads(line) for line in (files / 'requests.jsonl').read_text().splitlines()]
        served = [json.loads(line) for line in (files / 'served.jsonl').read_text().splitlines()]
        fields = []
        for request in requests:
            headers = dict(line.split(':', 1) for line in request.split('\r\n')[1:] if ':' in line)
            headers = {key.lower(): value.strip() for key, value in headers.items()}
            fields.append((headers.get('range'), headers.get('if-range')))
        expected_fields = [(None, None), ('bytes=65536-65536', '"https-sparse-entity"')]
        if not args.changed:
            expected_fields.append(('bytes=65536-262143', '"https-sparse-entity"'))
        if fields != expected_fields or [item['length'] for item in served] != ([65536, 262144] if args.changed else [65536, 1, 196608]):
            raise ValueError(f'unexpected origin exchange: {fields}, {served}')
        if observations[0]['failed']['errorText'] != 'net::ERR_CONTENT_LENGTH_MISMATCH':
            raise ValueError('unexpected truncation error')
        if [item['response']['fromDiskCache'] for item in observations] != [False, False, True]:
            raise ValueError('unexpected disk cache flags')
        hydrogen_step = 1 if (args.candidate is not None and args.candidate_first) else 0
        expected_network_ct = observations[hydrogen_step]['response']['securityDetails'].get('certificateTransparencyCompliance')
        if expected_network_ct not in ('not-compliant', 'unknown'):
            raise ValueError(f'unexpected Hydrogen network CT compliance: {expected_network_ct!r}')
        for index, observation in enumerate(observations):
            response = observation['response']
            details = response['securityDetails']
            expected_ct = 'unknown' if index == 2 else expected_network_ct
            actual = (response['status'], response['protocol'], response['securityState'], details['protocol'],
                      details['cipher'], details.get('certificateTransparencyCompliance'))
            if actual != (200, 'http/1.1', 'secure', 'TLS 1.3', 'AES_256_GCM', expected_ct):
                raise ValueError(f'unexpected HTTPS response identity at step {index}: {actual}')
        result = {'run_dir': str(run_dir), 'changed': args.changed, 'layout': layout,
                  'requests': requests, 'served': served, 'observations': observations}
        (files / 'result.json').write_text(json.dumps(result, indent=2))
        print(json.dumps(result, indent=2))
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
