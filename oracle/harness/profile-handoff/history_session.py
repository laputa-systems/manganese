"""Exercise a profile in the appliance-shaped frozen browser."""

import json
import subprocess
import sys
from pathlib import Path

from session import copy_profile, launch


def main() -> None:
    if len(sys.argv) != 3 or sys.argv[1] not in ('write', 'read'):
        raise SystemExit('usage: history_session.py {write|read} PROFILE')
    mode, profile = sys.argv[1], Path(sys.argv[2]).resolve()
    run_dir = launch.new_run_dir('history-handoff', mode)
    archive = launch.resolve_archive(run_dir, 'x86_64', None, None)
    if mode == 'read':
        copy_profile(profile, run_dir / 'profile')
    session = launch.open_session(run_dir, archive)
    browser: subprocess.Popen[bytes] | None = None
    try:
        _, browser = session.start_browser('headless')
        witness = Path(__file__).resolve().parent
        output = session.sidecar(['python3', '-B', '/witness/history_page.py', mode], {witness: '/witness:ro'}, timeout=180)
        shutdown = session.probe('--close').get('shutdown')
        if not isinstance(shutdown, dict) or shutdown.get('ok') is not True or browser.wait(timeout=15) != 0:
            raise RuntimeError('browser shutdown failed')
        result = json.loads(output)
    finally:
        primary = sys.exc_info()[0]
        cleanup_failure = None
        try:
            if browser is not None and browser.poll() is None:
                browser.kill()
                browser.wait()
        except Exception as error:
            cleanup_failure = error
        try:
            session.close()
        except Exception as error:
            if cleanup_failure is None:
                cleanup_failure = error
            else:
                print(f'session cleanup: {type(error).__name__}: {error}', file=sys.stderr)
        if cleanup_failure is not None:
            if primary is None:
                raise cleanup_failure
            print(f'browser cleanup: {type(cleanup_failure).__name__}: {cleanup_failure}', file=sys.stderr)
    copy_profile(session.profile, profile)
    print(json.dumps(result))


if __name__ == '__main__':
    main()
