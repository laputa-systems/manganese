"""Observe TLS resumption on two separate frozen-browser navigations."""

import base64
import json
from pathlib import Path
import sys

root = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(root / 'oracle/launch'))
import fixture
import launch


def main():
    cases, policy, _, _ = fixture.sample()
    run_dir = launch.new_run_dir('https-resumption', 'headless')
    files = run_dir / 'fixture'
    files.mkdir()
    case = cases[0]
    (files / 'verified.chain.pem').write_text(''.join(fixture.pem(cert.der) for cert in case['chain']))
    (files / 'verified.key.pem').write_bytes(case['key'].path.read_bytes())
    archive = launch.resolve_archive(run_dir, 'x86_64', None, None)
    session = launch.open_session(run_dir, archive)
    browser = None
    try:
        encoded = base64.b64encode(json.dumps(policy).encode()).decode('ascii')
        session.root(f'mkdir -p {fixture.POLICY_DIR} && echo {encoded} | base64 -d > {fixture.POLICY_DIR}/{fixture.POLICY_FILE} && chmod 644 {fixture.POLICY_DIR}/{fixture.POLICY_FILE}')
        _, browser = session.start_browser('headless')
        output = session.sidecar(['python3', '-B', '/https-fixture/resumption-sidecar.py'], {
            root / 'oracle/harness/https': '/https-fixture:ro', files: '/fixture:ro',
        }, timeout=90)
        (run_dir / 'observed.json').write_text(output)
        if not session.probe('--close').get('shutdown', {}).get('ok') or browser.wait(timeout=15) != 0:
            raise RuntimeError('browser shutdown failed')
    finally:
        if browser is not None and browser.poll() is None:
            browser.kill()
            browser.wait()
        session.close()
    result = json.loads(output)
    print(json.dumps({'connections': result['connections'], 'observed': [
        {'ct': item['ct'], 'chain_length': len(item['chain'])} for item in result['observed']],
        'same_chain': result['observed'][0]['chain'] == result['observed'][1]['chain']}, indent=2))
    documents = {item.get('path'): item['resumed'] for item in result['connections']}
    if documents.get('/first') is not False or documents.get('/second') is not True or result['observed'][0] != result['observed'][1]:
        raise SystemExit('frozen browser did not resume with identical certificate metadata')


if __name__ == '__main__':
    main()
