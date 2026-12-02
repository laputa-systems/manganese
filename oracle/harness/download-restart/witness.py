"""Observe an interrupted attachment across a frozen browser restart."""

import argparse
from contextlib import closing
import hashlib
import json
from pathlib import Path
import sqlite3
import sys
from time import monotonic, sleep

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
import launch
from witness_signals import run_interruptible


def download_files(directory: Path) -> list[dict]:
    result = []
    for path in sorted(directory.iterdir()):
        if path.is_file():
            data = path.read_bytes()
            result.append({'name': path.name, 'size': len(data), 'sha256': hashlib.sha256(data).hexdigest()})
    return result


def history(profile: Path) -> dict:
    path = profile / 'Default/History'
    if not path.exists():
        return {'exists': False}
    with closing(sqlite3.connect(f'file:{path}?mode=ro', uri=True)) as db:
        tables = {row[0] for row in db.execute("SELECT name FROM sqlite_master WHERE type='table'")}
        result = {'exists': True}
        for table in ('downloads', 'downloads_url_chains'):
            if table in tables:
                cursor = db.execute(f'SELECT * FROM {table}')
                columns = [column[0] for column in cursor.description]
                result[table] = [{key: value.hex() if isinstance(value, bytes) else value for key, value in zip(columns, row)} for row in cursor.fetchall()]
        return result


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog='Example: python3 -B oracle/harness/download-restart/witness.py /path/to/verified/browser. Ctrl-C stops the session and exits by SIGINT; a second Ctrl-C forces exit.')
    parser.add_argument('browser_root', type=Path, help='verified extracted Hydrogen browser root')
    args = parser.parse_args()
    browser_root = args.browser_root.resolve(strict=True)
    if browser_root.parent.name != '0103d7fded225b8c03883cb82fd15887939facafaba33d75d7831dcb2fa926e7' or not (browser_root.parent / 'verified').is_file():
        raise ValueError('browser root is not the pinned verified Hydrogen extraction')
    run_dir = launch.new_run_dir('download-restart', 'headless')
    files = run_dir / 'fixture'
    files.mkdir()
    launch.ensure_probe_image()
    name = f'manganese-download-restart-{run_dir.name}'
    session = None
    browser = None
    try:
        session = launch.Session(run_dir, browser_root, name)
        mounts = {ROOT / 'oracle/harness/download-restart': '/witness:ro', files: '/fixture', session.downloads: '/downloads'}
        session.sidecar(['python3', '-B', '/witness/peer.py', 'serve'], mounts, detach=True)
        deadline = monotonic() + 15
        while not (files / 'ready').exists():
            if monotonic() >= deadline:
                raise TimeoutError('download peer did not start')
            sleep(0.05)
        _, browser = session.start_browser('headless')
        started = json.loads(session.sidecar(['python3', '-B', '/witness/peer.py', 'start'], mounts, timeout=90))
        if browser.wait(timeout=15) != 0:
            raise RuntimeError('browser did not exit cleanly')
        browser = None
        after_close = {'files': download_files(session.downloads), 'history': history(session.profile)}
        _, browser = session.start_browser('headless')
        restarted = json.loads(session.sidecar(['python3', '-B', '/witness/peer.py', 'restart'], mounts, timeout=90))
        if browser.wait(timeout=15) != 0:
            raise RuntimeError('restarted browser did not exit cleanly')
        browser = None
        after_restart = {'files': download_files(session.downloads), 'history': history(session.profile)}
        requests = [json.loads(line) for line in (files / 'requests.jsonl').read_text().splitlines()]
        expected_body = bytes(range(251)) * 4096
        expected_hash = hashlib.sha256(expected_body).hexdigest()
        rows = after_close['history']['downloads']
        if (started['navigation'].get('errorText'), started['navigation'].get('isDownload'), started['partial_name'], started['partial_size']) != ('net::ERR_ABORTED', True, 'restart.bin.crdownload', 131072):
            raise ValueError('initial attachment behavior differs')
        if after_close['files'] or len(rows) != 1:
            raise ValueError('graceful close retained a partial file or unexpected rows')
        row = rows[0]
        if (row['guid'], row['current_path'], row['target_path'], row['received_bytes'], row['total_bytes'], row['state'], row['interrupt_reason'], row['etag'], row['last_modified']) != (started['begin']['guid'], '', '/home/browser/Downloads/restart.bin', 0, len(expected_body), 2, 41, '"download-restart"', 'Sat, 01 Nov 2025 00:00:00 GMT'):
            raise ValueError(f'unexpected retained download row: {row}')
        ui = restarted['ui']
        if (restarted['requests_before_retry'], restarted['events'], ui.get('label'), ui.get('resume'), ui.get('resumeHidden'), ui.get('retryHidden'), restarted['retry_clicked']) != (1, [], 'Canceled', False, True, False, True):
            raise ValueError(f'unexpected retained download UI: {restarted}')
        if len(requests) != 2 or any('\r\nrange:' in request.lower() or '\r\nif-range:' in request.lower() for request in requests):
            raise ValueError(f'unexpected retry requests: {requests}')
        retry = restarted['retry_begin']
        end = restarted['retry_events'][-1]
        if retry['guid'] == started['begin']['guid'] or (end['state'], end['receivedBytes'], end.get('filePath')) != ('completed', len(expected_body), '/home/browser/Downloads/restart.bin'):
            raise ValueError('retry did not create a completed download')
        if after_restart['files'] != [{'name': 'restart.bin', 'size': len(expected_body), 'sha256': expected_hash}] or len(after_restart['history']['downloads']) != 2:
            raise ValueError('retry file or history differs')
        result = {'run_dir': str(run_dir), 'started': started, 'after_close': after_close,
                  'restarted': restarted, 'after_restart': after_restart, 'requests': requests}
        (files / 'result.json').write_text(json.dumps(result, indent=2))
        print(json.dumps(result, indent=2))
    finally:
        (files / 'release').touch()
        if browser is not None and browser.poll() is None:
            browser.kill()
            browser.wait()
        if session is not None:
            session.close()
        else:
            launch.run(['docker', 'rm', '-f', name])


if __name__ == '__main__':
    run_interruptible(main)
