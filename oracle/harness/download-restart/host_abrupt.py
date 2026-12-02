"""Observe browser shutdown and recovery with a host-run frozen browser and isolated profile."""

import argparse
import hashlib
from contextlib import ExitStack, redirect_stdout
from io import StringIO
import json
import os
from pathlib import Path
import signal
import socketserver
import subprocess
import sys
from threading import Thread
from time import monotonic, sleep

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
import appliance
import launch
import peer
from records import download_records
from witness import download_files, history
from witness_signals import run_interruptible


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog='Example: python3 -B oracle/harness/download-restart/host_abrupt.py /path/to/verified/browser. Ctrl-C stops the session and exits by SIGINT; a second Ctrl-C forces exit.')
    parser.add_argument('browser_root', type=Path, help='verified extracted Hydrogen browser root')
    parser.add_argument('--clean', action='store_true', help='close the browser normally instead of killing it')
    parser.add_argument('--hold', type=float, default=0, help='seconds to hold after the partial file is written')
    parser.add_argument('--validator', choices=('strong', 'weak', 'none'), default='strong', help='origin entity validator')
    parser.add_argument('--mutation', choices=('none', 'short', 'extra', 'alter'), default='none', help='change the staged file before restart')
    args = parser.parse_args()
    if args.clean and args.mutation != 'none':
        parser.error('--mutation requires abrupt termination')
    if args.hold < 0 or args.hold > 30:
        parser.error('--hold must be between 0 and 30 seconds')
    browser_root = args.browser_root.resolve(strict=True)
    if browser_root.parent.name != '0103d7fded225b8c03883cb82fd15887939facafaba33d75d7831dcb2fa926e7' or not (browser_root.parent / 'verified').is_file():
        raise ValueError('browser root is not the pinned verified Hydrogen extraction')
    run_dir = launch.new_run_dir('download-restart-host', 'headless')
    profile, disk, downloads, files = (run_dir / name for name in ('profile', 'disk', 'downloads', 'fixture'))
    for directory in (profile, downloads, files):
        directory.mkdir()
    peer.FILES, peer.DOWNLOADS, peer.DOWNLOAD_PATH, peer.VALIDATOR = files, downloads, str(downloads), args.validator
    process = None
    with ExitStack() as cleanup:
        server = cleanup.enter_context(socketserver.ThreadingTCPServer(('127.0.0.1', 0), peer.Peer))
        server.daemon_threads = True
        worker = Thread(target=server.serve_forever)
        worker.start()
        cleanup.callback(worker.join)
        cleanup.callback(server.shutdown)
        cleanup.callback((files / 'release').touch)
        def start_browser():
            active_port = profile / 'DevToolsActivePort'
            active_port.unlink(missing_ok=True)
            switches = [switch for switch in appliance.HEADLESS_SWITCHES if not switch.startswith('--disk-cache-dir=')]
            command = [str(browser_root / 'chrome'), *switches, '--no-sandbox', '--no-first-run',
                       '--no-default-browser-check', '--remote-debugging-port=0', f'--user-data-dir={profile}',
                       f'--disk-cache-dir={disk}', f'--proxy-server=socks5://127.0.0.1:{server.server_address[1]}',
                       '--proxy-bypass-list=<-loopback>', 'about:blank']
            with (run_dir / 'browser.log').open('ab') as log:
                child = subprocess.Popen(command, stdout=log, stderr=log, start_new_session=True,
                                         env={**os.environ, 'LD_LIBRARY_PATH': str(browser_root / 'lib')})
            deadline = monotonic() + 20
            while monotonic() < deadline and child.poll() is None:
                if active_port.is_file() and (ports := active_port.read_text().splitlines()):
                    peer.ENDPOINT = f'http://127.0.0.1:{ports[0]}'
                    return child
                sleep(0.02)
            if child.poll() is None:
                os.killpg(child.pid, signal.SIGKILL)
                child.wait()
            raise RuntimeError('browser did not publish its endpoint')
        try:
            process = start_browser()
            output = StringIO()
            with redirect_stdout(output):
                peer.start(abrupt=not args.clean, hold_seconds=args.hold)
            started = json.loads(output.getvalue())
            if not args.clean:
                if os.getpgid(process.pid) != process.pid:
                    raise ValueError('browser does not own its process group')
                os.killpg(process.pid, signal.SIGKILL)
            status = process.wait(timeout=15)
            if status != (0 if args.clean else -signal.SIGKILL):
                raise ValueError(f'unexpected browser stop status: {status}')
            process = None
            guid = started['begin']['guid'].encode('ascii')
            hits = []
            for path in profile.rglob('*'):
                if path.is_file():
                    data = path.read_bytes()
                    if guid in data:
                        hits.append({'path': str(path.relative_to(profile)), 'size': len(data),
                                     'guid_offset': data.find(guid), 'etag_offset': data.find(b'"download-restart"'),
                                     'path_offset': data.find(b'restart.bin')})
                        if path.parent.name == 'shared_proto_db' and path.suffix == '.log':
                            hits[-1]['records'] = download_records(path, started['begin']['guid'])
            after_kill = {'files': download_files(downloads), 'history': history(profile), 'guid_hits': hits}
            staged = downloads / 'restart.bin.crdownload'
            if args.mutation == 'short':
                with staged.open('r+b') as file:
                    file.truncate(65536)
            elif args.mutation == 'extra':
                with staged.open('ab') as file:
                    file.write(b'unverified-tail')
            elif args.mutation == 'alter':
                with staged.open('r+b') as file:
                    file.seek(12345)
                    original = file.read(1)
                    file.seek(12345)
                    file.write(bytes([original[0] ^ 1]))
            mutated_files = download_files(downloads)
            expected_body = peer.BODY if args.mutation != 'alter' else peer.BODY[:12345] + bytes([peer.BODY[12345] ^ 1]) + peer.BODY[12346:]
            process = start_browser()
            output = StringIO()
            with redirect_stdout(output):
                peer.restart(resume=not args.clean, expected_body=expected_body)
            restarted = json.loads(output.getvalue())
            if process.wait(timeout=15) != 0:
                raise RuntimeError('restarted browser did not exit cleanly')
            process = None
            result = {'run_dir': str(run_dir), 'started': started, 'after_kill': after_kill,
                      'mutation': args.mutation, 'mutated_files': mutated_files, 'restarted': restarted, 'after_restart': {'files': download_files(downloads), 'history': history(profile)},
                      'requests': [json.loads(line) for line in (files / 'requests.jsonl').read_text().splitlines()],
                      'served': [json.loads(line) for line in (files / 'served.jsonl').read_text().splitlines()]}
            expected = bytes(range(251)) * 4096
            initial = result['started']
            partial = {'name': 'restart.bin.crdownload', 'size': 131072,
                       'sha256': hashlib.sha256(expected[:131072]).hexdigest()}
            complete = {'name': 'restart.bin', 'size': len(expected_body), 'sha256': hashlib.sha256(expected_body).hexdigest()}
            if (initial['navigation'].get('errorText'), initial['navigation'].get('isDownload'),
                initial['partial_name'], initial['partial_size']) != ('net::ERR_ABORTED', True, partial['name'], partial['size']):
                raise ValueError('initial download differs')
            if args.clean:
                rows = after_kill['history']['downloads']
                ui = restarted['ui']
                if after_kill['files'] or len(rows) != 1 or (rows[0]['guid'], rows[0]['received_bytes'], rows[0]['state'], rows[0]['interrupt_reason']) != (initial['begin']['guid'], 0, 2, 41):
                    raise ValueError(f'unexpected state after clean shutdown: {after_kill}')
                if (restarted['requests_before_retry'], restarted['events'], ui.get('label'), ui.get('resumeHidden'), ui.get('retryHidden'), restarted['retry_clicked']) != (1, [], 'Canceled', True, False, True):
                    raise ValueError(f'unexpected clean restart: {restarted}')
                requests = result['requests']
                if len(requests) != 2 or any('\r\nrange:' in request.lower() or '\r\nif-range:' in request.lower() for request in requests):
                    raise ValueError(f'unexpected retry requests: {requests}')
                rows = result['after_restart']['history']['downloads']
                if result['after_restart']['files'] != [complete] or len(rows) != 2 or restarted['retry_begin']['guid'] == initial['begin']['guid']:
                    raise ValueError('retry file or history differs')
                (files / 'result.json').write_text(json.dumps(result, indent=2))
                print(json.dumps(result, indent=2))
                return
            if after_kill['files'] != [partial] or after_kill['history']['downloads'] or after_kill['history']['downloads_url_chains']:
                raise ValueError(f'unexpected state after SIGKILL: {after_kill}')
            record_sets = [item['records'] for item in after_kill['guid_hits'] if item.get('records')]
            if len(record_sets) != 1:
                raise ValueError(f'expected one shared ProtoDatabase log: {after_kill}')
            record = record_sets[0][-1]
            if (record['guid'], record['urls'], record['current_path'], record['target_path'], record['total_bytes'], record['state'], record['interrupt_reason']) != (
                initial['begin']['guid'], ['http://forms.test/attachment'], str(downloads / 'restart.bin.crdownload'),
                str(downloads / 'restart.bin'), len(expected), 0, 0
            ):
                raise ValueError(f'unexpected persisted download record: {record}')
            if args.mutation != 'none' and record['received_bytes'] != 131072:
                raise ValueError(f'mutation requires a persisted nonzero prefix: {record}')
            if record['hash_hex']:
                raise ValueError(f'crash record unexpectedly contains a prefix hash: {record}')
            expected_etag = '"download-restart"' if args.validator == 'strong' else ''
            expected_date = 'Sat, 01 Nov 2025 00:00:00 GMT' if args.validator == 'strong' else ''
            if (record['etag'], record['last_modified']) != (expected_etag, expected_date):
                raise ValueError(f'unexpected persisted validators: {record}')
            ui = restarted['ui']
            if (restarted['requests_before_retry'], restarted['events'], ui.get('label'), ui.get('resume'),
                ui.get('resumeHidden'), ui.get('retryHidden'), restarted['retry_clicked'], restarted['retry_events']) != (
                1, [], 'Failed - Crash', True, False, True, True, []
            ):
                raise ValueError(f'unexpected resumed item: {restarted}')
            requests = result['requests']
            if len(requests) < 2 or '\r\naccept-encoding: identity\r\n' not in requests[1].lower():
                raise ValueError(f'unexpected resume requests: {requests}')
            headers = {key.lower(): value.strip() for key, value in
                       (line.split(':', 1) for line in requests[1].split('\r\n')[1:] if ':' in line)}
            expected_range = (f'bytes={record["received_bytes"]}-', expected_etag) if record['received_bytes'] and expected_etag else (None, None)
            if (headers.get('range'), headers.get('if-range')) != expected_range:
                raise ValueError(f'resume range does not match persisted state: {record}, {headers}')
            expected_served = [{'status': '200 OK', 'declared': len(expected), 'sent': 131072}]
            if expected_range[0]:
                expected_served.append({'status': '206 Partial Content', 'declared': len(expected) - record['received_bytes'],
                                        'sent': len(expected) - record['received_bytes']})
            else:
                expected_served.append({'status': '200 OK', 'declared': len(expected), 'sent': len(expected)})
            if args.mutation == 'short':
                expected_served.append({'status': '200 OK', 'declared': len(expected), 'sent': len(expected)})
                last = requests[-1].lower()
                if '\r\nrange:' in last or '\r\nif-range:' in last or '\r\naccept-encoding: identity\r\n' not in last:
                    raise ValueError(f'short-file retry was not an unconditional identity GET: {last}')
            if result['served'] != expected_served or len(requests) != len(expected_served):
                raise ValueError(f'unexpected response sequence: {result["served"]}, {requests}')
            rows = result['after_restart']['history']['downloads']
            if result['after_restart']['files'] != [complete] or len(rows) != 1:
                raise ValueError('resumed file or history differs')
            row = rows[0]
            if (row['guid'], row['received_bytes'], row['total_bytes'], row['state'], row['interrupt_reason'], row['etag'], row['last_modified']) != (
                initial['begin']['guid'], len(expected), len(expected), 1, 13 if args.mutation == 'short' else 50, expected_etag, expected_date
            ):
                raise ValueError(f'unexpected completed history row: {row}')
            (files / 'result.json').write_text(json.dumps(result, indent=2))
            print(json.dumps(result, indent=2))
        finally:
            if process is not None and process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()


if __name__ == '__main__':
    run_interruptible(main)
