"""Compare managed CACertificates through the frozen browser and the ordinary service."""

import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[3]
sys.path[:0] = [str(ROOT / 'oracle/launch'), str(ROOT / 'oracle/harness/https')]
import fixture
import launch
from pki import Key, name_constraints


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('candidate', type=Path)
    args = parser.parse_args()
    binary = args.candidate.resolve(strict=True)
    with binary.open('rb') as f:
        digest = hashlib.file_digest(f, 'sha256').hexdigest()
    now = fixture.now()
    cases, anchors = [], []
    roots = [('first', Key('rsa', 'anchor-root-a')), ('second', Key('ec', 'anchor-root-b', curve='P-384')),
             ('absent', Key('rsa', 'anchor-stranger'))]
    for name, root_key in roots:
        host = f'{name}.managed-ca.test'
        extensions = [name_constraints(permitted=[('dns', host)])] if name == 'first' else []
        root = fixture.issue(f'{name} managed CA', root_key, ca=True,
                             nb=now - 400 * fixture.DAY, na=now + 3650 * fixture.DAY, extensions=extensions)
        key = Key('rsa', 'anchor-leaf')
        leaf = fixture.issue(host, key, root, names=[('dns', host)], nb=now - 30 * fixture.DAY, na=now + 60 * fixture.DAY)
        cases.append({'name': name, 'host': host, 'chain': [leaf], 'key': key})
        if name == 'first':
            denied = 'denied.managed-ca.test'
            leaf = fixture.issue(denied, key, root, names=[('dns', denied)], nb=now - 30 * fixture.DAY, na=now + 60 * fixture.DAY)
            cases.append({'name': 'denied', 'host': denied, 'chain': [leaf], 'key': key})
        anchors.append(root.der)
    policy = {'CACertificates': [fixture.b64(der) for der in anchors[:2]], 'AuthSchemes': 'basic,digest'}
    trust = fixture.trust_entries(anchors[0]) + fixture.trust_entries(anchors[1])
    result = fixture.run(cases, policy, trust, label='managed-ca', pinned_time=now, capture_network=True)
    files = result['run_dir'] / 'fixture'
    (files / 'root.der').write_bytes((ROOT / 'crates/asm-headless-fetch/data/rsa-root.der').read_bytes())
    policy_dir = result['run_dir'] / 'managed'
    policy_dir.mkdir()
    (policy_dir / 'managed.json').write_text(json.dumps(policy))
    command = ['docker', 'run', '--rm', '--network', 'none', '-e', f'MANGANESE_LAUNCHER_SHA256={digest}',
               '-v', f'{binary}:/document-service:ro', '-v', f'{files}:/fixture:ro',
               '-v', f'{policy_dir}:/etc/chromium/policies/managed:ro',
               '-v', f'{ROOT / "oracle/launch"}:/launch:ro', '-v', f'{ROOT / "oracle/harness/https"}:/https:ro',
               launch.PROBE_IMAGE, 'python3', '-B', '/https/document_service.py', '--observe', json.dumps(result['config'])]
    candidate = subprocess.run(command, stdout=subprocess.PIPE, text=True, check=True, timeout=180)
    reference = json.loads(result['output'])
    observed = json.loads(candidate.stdout)
    for name, expected in [('first', 'OK'), ('second', 'OK'), ('absent', 'net::ERR_CERT_AUTHORITY_INVALID'),
                           ('denied', 'net::ERR_CERT_INVALID')]:
        browser = reference['observed'][name]['error']
        actual = observed['observed'][name]['error']
        if browser != expected or actual != expected:
            raise ValueError(f'{name}: frozen={browser}, candidate={actual}, expected={expected}')
        print(f'{name}: {expected}')


if __name__ == '__main__':
    main()
