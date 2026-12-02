"""Capture and resume a crashed download in the pinned appliance browser container."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import sys
from time import monotonic, sleep

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
import launch
from records import download_records
from witness import download_files, history
from witness_signals import run_interruptible


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog='Example: python3 -B oracle/harness/download-restart/appliance_abrupt_linux.py /path/to/verified/browser --capture. Ctrl-C stops the session and exits by SIGINT; a second Ctrl-C forces exit.')
    parser.add_argument('browser_root', type=Path, help='verified extracted Hydrogen browser root')
    parser.add_argument('--capture', action='store_true', help='copy the untouched crashed profile and share before restart')
    parser.add_argument('--resume-capture', type=Path, help='resume a captured profile and Downloads directory')
    args = parser.parse_args()
    if args.capture and args.resume_capture:
        parser.error('--capture and --resume-capture cannot be combined')
    browser_root = args.browser_root.resolve(strict=True)
    if browser_root.parent.name != '0103d7fded225b8c03883cb82fd15887939facafaba33d75d7831dcb2fa926e7' or not (browser_root.parent / 'verified').is_file():
        raise ValueError('browser root is not the pinned verified Hydrogen extraction')
    run_dir = launch.new_run_dir('download-appliance-abrupt', 'headless')
    files = run_dir / 'fixture'
    files.mkdir()
    launch.ensure_probe_image()
    name = f'manganese-download-abrupt-{run_dir.name}'
    session = None
    browser = None
    try:
        session = launch.Session(run_dir, browser_root, name)
        info = json.loads(launch.checked(['docker', 'inspect', name], timeout=15))[0]
        network_mode = info['HostConfig']['NetworkMode']
        mounts_info = {item['Destination']: item for item in info['Mounts']}
        if network_mode != 'none':
            raise ValueError(f'unexpected container network: {network_mode}')
        for target, source, writable in (('/profile', session.profile, True),
                                         ('/home/browser/Downloads', session.downloads, True),
                                         ('/opt/browser', browser_root, False)):
            mount = mounts_info[target]
            if (Path(mount['Source']).resolve(), mount['RW']) != (source.resolve(), writable):
                raise ValueError(f'unexpected {target} mount: {mount}')
        if args.resume_capture:
            source = args.resume_capture.resolve(strict=True)
            captured = json.loads((source / 'identity.json').read_text())
            shutil.copytree(source / 'profile', session.profile, dirs_exist_ok=True, symlinks=True)
            shutil.copytree(source / 'downloads', session.downloads, dirs_exist_ok=True, symlinks=True)
            (files / 'requests.jsonl').touch()
        mounts = {ROOT / 'oracle/harness/download-restart': '/witness:ro', files: '/fixture',
                  session.downloads: '/downloads', session.profile: '/profile-check:ro', browser_root: '/browser:ro'}
        server = ['/witness/appliance_probe_linux.py', 'serve-resume'] if args.resume_capture else ['/witness/peer.py', 'serve']
        session.sidecar(['python3', '-B', *server], mounts, detach=True, timeout=15)
        deadline = monotonic() + 15
        while not (files / 'ready').exists():
            if monotonic() >= deadline:
                raise TimeoutError('download peer did not start')
            sleep(0.05)
        if args.resume_capture:
            started = {'begin': {'guid': captured['guid']}}
            identity = None
            before = {'files': download_files(session.downloads), 'history': history(session.profile)}
            body = bytes(range(251)) * 4096
            partial = {'name': Path(captured['record']['current_path']).name, 'size': 131072, 'sha256': hashlib.sha256(body[:131072]).hexdigest()}
            if before['files'] != [partial]:
                raise ValueError(f'captured partial differs: {before["files"]}')
            capture = None
        else:
            _, browser = session.start_browser('headless')
            started = json.loads(session.sidecar(['python3', '-B', '/witness/appliance_probe_linux.py', 'start'], mounts, timeout=60))
            identity = json.loads(session.sidecar(['python3', '-B', '/witness/appliance_probe_linux.py', 'kill'], mounts, timeout=15))
            if identity['network_namespace'] == os.readlink('/proc/self/ns/net'):
                raise ValueError('browser shares the host network namespace')
            for key, source in (('profile', session.profile), ('downloads', session.downloads), ('browser', browser_root)):
                stat = source.stat()
                if identity['mounts'][key] != {'device': stat.st_dev, 'inode': stat.st_ino}:
                    raise ValueError(f'browser {key} mount identity differs')
            status = browser.wait(timeout=15)
            if status == 0:
                raise ValueError('SIGKILL unexpectedly exited successfully')
            browser = None
            before = {'files': download_files(session.downloads), 'history': history(session.profile)}
            log = session.profile / 'Default/shared_proto_db/000003.log'
            records = download_records(log, started['begin']['guid'])
            if not records:
                raise ValueError('missing in-progress download record')
            before['records'] = records
            body = bytes(range(251)) * 4096
            partial = {'name': 'restart.bin.crdownload', 'size': 131072, 'sha256': hashlib.sha256(body[:131072]).hexdigest()}
            record = records[-1]
            if (started['navigation'].get('errorText'), started['navigation'].get('isDownload'), started['partial_name'], started['partial_size']) != ('net::ERR_ABORTED', True, partial['name'], partial['size']):
                raise ValueError(f'unexpected initial navigation: {started}')
            if before['files'] != [partial] or before['history']['downloads'] or before['history']['downloads_url_chains'] or (
                record['received_bytes'], record['etag'], record['current_path'], record['target_path'], record['hash_hex']
            ) != (131072, '"download-restart"', '/home/browser/Downloads/restart.bin.crdownload', '/home/browser/Downloads/restart.bin', ''):
                raise ValueError(f'unexpected crashed state: {before}')
            capture = None
            if args.capture:
                capture = run_dir / 'capture'
                capture.mkdir()
                shutil.copytree(session.profile, capture / 'profile', symlinks=True)
                shutil.copytree(session.downloads, capture / 'downloads', symlinks=True)
                (capture / 'identity.json').write_text(json.dumps({'guid': started['begin']['guid'], 'record': record}, indent=2))
                print(json.dumps({'capture': str(capture), 'guid': started['begin']['guid']}), file=sys.stderr, flush=True)
        _, browser = session.start_browser('headless')
        if args.resume_capture:
            identity = json.loads(session.sidecar(['python3', '-B', '/witness/appliance_probe_linux.py', 'identity'], mounts, timeout=15))
            if identity['network_namespace'] == os.readlink('/proc/self/ns/net'):
                raise ValueError('browser shares the host network namespace')
            for key, source in (('profile', session.profile), ('downloads', session.downloads), ('browser', browser_root)):
                stat = source.stat()
                if identity['mounts'][key] != {'device': stat.st_dev, 'inode': stat.st_ino}:
                    raise ValueError(f'browser {key} mount identity differs')
        restarted = json.loads(session.sidecar(['python3', '-B', '/witness/appliance_probe_linux.py', 'resume'], mounts, timeout=45))
        if browser.wait(timeout=15) != 0:
            raise RuntimeError('restarted browser did not exit cleanly')
        browser = None
        after = {'files': download_files(session.downloads), 'history': history(session.profile)}
        requests = [json.loads(line) for line in (files / 'requests.jsonl').read_text().splitlines()]
        served = [json.loads(line) for line in (files / 'served.jsonl').read_text().splitlines()]
        ui = restarted['ui']
        if (ui.get('label'), ui.get('resume'), ui.get('resumeHidden'), ui.get('retryHidden')) != ('Failed - Crash', True, False, True):
            raise ValueError(f'unexpected restored item: {ui}')
        initial_requests = 0 if args.resume_capture else 1
        if len(requests) != initial_requests + 1 or restarted['requests_before_retry'] != initial_requests or restarted['events'] or restarted['retry_events'] or not restarted['retry_clicked']:
            raise ValueError(f'unexpected resume sequence: {restarted}, {requests}')
        headers = {key.lower(): value.strip() for key, value in
                   (line.split(':', 1) for line in requests[-1].split('\r\n')[1:] if ':' in line)}
        if (headers.get('range'), headers.get('if-range'), headers.get('accept-encoding')) != ('bytes=131072-', '"download-restart"', 'identity'):
            raise ValueError(f'unexpected resume request: {headers}')
        expected_served = [{'status': '206 Partial Content', 'declared': len(body) - 131072, 'sent': len(body) - 131072}]
        if not args.resume_capture:
            expected_served.insert(0, {'status': '200 OK', 'declared': len(body), 'sent': 131072})
        if served != expected_served:
            raise ValueError(f'unexpected origin response: {served}')
        row = after['history']['downloads']
        if after['files'] != [{'name': 'restart.bin', 'size': len(body), 'sha256': hashlib.sha256(body).hexdigest()}] or len(row) != 1:
            raise ValueError(f'unexpected completed file or history: {after}')
        if (row[0]['guid'], row[0]['current_path'], row[0]['received_bytes'], row[0]['state'], row[0]['interrupt_reason'], row[0]['etag']) != (
            started['begin']['guid'], '/home/browser/Downloads/restart.bin', len(body), 1, 50, '"download-restart"'
        ):
            raise ValueError(f'unexpected completed row: {row}')
        result = {'run_dir': str(run_dir), 'network_mode': network_mode, 'mounts': identity['mounts'] if identity else None,
                  'identity': identity, 'started': started, 'before': before, 'capture': str(capture) if capture else None,
                  'restarted': restarted, 'after': after, 'requests': requests, 'served': served}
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
            launch.run(['docker', 'rm', '-f', name], timeout=15)


if __name__ == '__main__':
    run_interruptible(main)
