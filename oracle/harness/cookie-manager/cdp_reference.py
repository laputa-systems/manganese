"""Run the frozen Hydrogen profile fixture and capture Network.getCookies."""
import json
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
import launch

run_dir = launch.new_run_dir('cookie-manager-cdp', 'headless')
archive = launch.resolve_archive(run_dir, 'x86_64', None, None)
session = launch.open_session(run_dir, archive)
browser = None
try:
    session.sidecar(['python3', '-B', '/launch/contract/fixture.py'], {run_dir: '/evidence'}, detach=True)
    _, browser = session.start_browser('headless')
    ready = session.probe()
    if not ready['readiness']['ok']:
        raise RuntimeError(f'browser readiness failed: {ready}')
    output = session.sidecar(['python3', '-B', '/cookie-manager/cdp_reference_client.py'],
                             {ROOT / 'oracle/harness/cookie-manager': '/cookie-manager:ro'}, timeout=90)
    (run_dir / 'cookie-cdp.json').write_text(output)
    print(json.dumps({'run_dir': str(run_dir), 'observed': json.loads(output)}, sort_keys=True))
    shutdown = session.probe('--close')
    if not shutdown.get('shutdown', {}).get('ok') or browser.wait(timeout=15) != 0:
        raise RuntimeError('browser shutdown failed')
finally:
    if browser is not None and browser.poll() is None:
        browser.kill()
        browser.wait()
    session.close()
