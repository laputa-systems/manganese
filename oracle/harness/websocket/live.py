"""Compare browser and public Rust WebSocket clients against the same ws/wss peer."""

import base64
import json
import os
from pathlib import Path
import subprocess
import sys

root = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(root / 'oracle/launch'))
sys.path.insert(0, str(root / 'oracle/harness/https'))
sys.path.insert(0, str(root / 'oracle/harness/websocket'))
import fixture
import launch

from observation import canonical_frames, canonical_head, field, parse_request


def main() -> None:
    scratch = root / '.work/tmp'
    scratch.mkdir(parents=True, exist_ok=True)
    target = Path(os.environ.get('CARGO_TARGET_DIR', scratch / 'target')).resolve()
    environment = {**os.environ, 'CARGO_TARGET_DIR': str(target), 'TMPDIR': str(scratch), 'RUSTC_WRAPPER': 'kache'}
    subprocess.run(['cargo', 'build', '--locked', '--offline', '--target', 'x86_64-unknown-linux-musl',
                    '-p', 'websocket', '--example', 'live_anchor'], cwd=root, env=environment, check=True)
    binary = target / 'x86_64-unknown-linux-musl/debug/examples/live_anchor'
    cases, policy, _trust, _moment = fixture.sample()
    run_dir = launch.new_run_dir('websocket-live', 'headless')
    files = run_dir / 'fixture'
    files.mkdir()
    case = cases[0]
    (files / 'verified.chain.pem').write_text(''.join(fixture.pem(cert.der) for cert in case['chain']))
    (files / 'verified.key.pem').write_bytes(case['key'].path.read_bytes())
    (files / 'root.der').write_bytes(base64.b64decode(policy['CACertificates'][0]))
    archive = launch.resolve_archive(run_dir, 'x86_64', None, None)
    session = launch.open_session(run_dir, archive)
    browser = None
    try:
        encoded = base64.b64encode(json.dumps(policy).encode()).decode('ascii')
        session.root(f'mkdir -p {fixture.POLICY_DIR} && echo {encoded} | base64 -d > {fixture.POLICY_DIR}/{fixture.POLICY_FILE} && chmod 644 {fixture.POLICY_DIR}/{fixture.POLICY_FILE}')
        _, browser = session.start_browser('headless')
        output = session.sidecar(['python3', '-B', '/websocket/live-sidecar.py'], {
            root / 'oracle/harness/websocket': '/websocket:ro', files: '/fixture:ro', binary: '/candidate/live_anchor:ro',
        }, timeout=180)
        (run_dir / 'observed.json').write_text(output)
        if not session.probe('--close').get('shutdown', {}).get('ok') or browser.wait(timeout=15) != 0:
            raise RuntimeError('browser shutdown failed')
    finally:
        if browser is not None and browser.poll() is None:
            browser.kill()
            browser.wait()
        session.close()
    observed = json.loads(output)
    captures = observed['captures']
    if len(captures) != 4:
        raise SystemExit(f'expected four peer captures, got {len(captures)}')
    for index, scheme in enumerate(('ws', 'wss')):
        browser_capture, candidate_capture = captures[index], captures[index + 2]
        port = 80 if scheme == 'ws' else 443
        if any(capture['host'] != 'verified.https.test' or capture['port'] != port for capture in (browser_capture, candidate_capture)):
            raise SystemExit(f'{scheme}: the peer saw a different SOCKS destination')
        browser_head, candidate_head = [base64.b64decode(capture['head']) for capture in (browser_capture, candidate_capture)]
        if canonical_head(browser_head) != canonical_head(candidate_head):
            raise SystemExit(f'{scheme}: opening request differs\nbrowser={canonical_head(browser_head)!r}\ncandidate={canonical_head(candidate_head)!r}')
        browser_frames, candidate_frames = [canonical_frames(base64.b64decode(capture['frames'])) for capture in (browser_capture, candidate_capture)]
        if browser_frames != candidate_frames:
            raise SystemExit(f'{scheme}: client frames differ\nbrowser={browser_frames}\ncandidate={candidate_frames}')
        if observed['browser'][index] != observed['candidate'][index]:
            raise SystemExit(f'{scheme}: messages or close differ\nbrowser={observed["browser"][index]}\ncandidate={observed["candidate"][index]}')
        method, path, headers, _ = parse_request(browser_head)
        if method != 'GET' or path != '/ws' or field(headers, b'origin') != b'http://anchor.test':
            raise SystemExit(f'{scheme}: unexpected opening request')
        if observed['browser'][index] != {'protocol': 'chat', 'extensions': 'permessage-deflate', 'text': 'server', 'binary': '040506', 'close': '0bb8627965'}:
            raise SystemExit(f'{scheme}: unexpected actual exchange {observed["browser"][index]}')
        if sum(' rsv1' in frame for frame in browser_frames) != 2:
            raise SystemExit(f'{scheme}: expected two compressed client messages, got {browser_frames}')
        print(f'{scheme}: matching SOCKS destination, opening headers, compressed messages and close')


if __name__ == '__main__':
    main()
