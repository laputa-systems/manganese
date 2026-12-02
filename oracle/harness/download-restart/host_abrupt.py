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
from witness import download_files, history
from witness_signals import run_interruptible


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog='Example: python3 -B oracle/harness/download-restart/host_abrupt.py /path/to/verified/browser. Ctrl-C stops the session and exits by SIGINT; a second Ctrl-C forces exit.')
    parser.add_argument('browser_root', type=Path, help='verified extracted Hydrogen browser root')
    parser.add_argument('--clean', action='store_true', help='close the browser normally instead of killing it')
    args = parser.parse_args()
    browser_root = args.browser_root.resolve(strict=True)
    if browser_root.parent.name != '0103d7fded225b8c03883cb82fd15887939facafaba33d75d7831dcb2fa926e7' or not (browser_root.parent / 'verified').is_file():
        raise ValueError('browser root is not the pinned verified Hydrogen extraction')
    run_dir = launch.new_run_dir('download-restart-host', 'headless')
    profile, disk, downloads, files = (run_dir / name for name in ('profile', 'disk', 'downloads', 'fixture'))
    for directory in (profile, downloads, files):
        directory.mkdir()
    peer.FILES, peer.DOWNLOADS, peer.DOWNLOAD_PATH = files, downloads, str(downloads)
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
                peer.start(abrupt=not args.clean)
            started = json.loads(output.getvalue())
            if not args.clean:
                if os.getpgid(process.pid) != process.pid:
                    raise ValueError('browser does not own its process group')
                os.killpg(process.pid, signal.SIGKILL)
            status = process.wait(timeout=15)
            if status != (0 if args.clean else -signal.SIGKILL):
                raise ValueError(f'unexpected browser stop status: {status}')
            process = None
            after_kill = {'files': download_files(downloads), 'history': history(profile)}
            process = start_browser()
            output = StringIO()
            with redirect_stdout(output):
                peer.restart(resume=not args.clean)
            restarted = json.loads(output.getvalue())
            if process.wait(timeout=15) != 0:
                raise RuntimeError('restarted browser did not exit cleanly')
            process = None
            result = {'run_dir': str(run_dir), 'started': started, 'after_kill': after_kill,
                      'restarted': restarted, 'after_restart': {'files': download_files(downloads), 'history': history(profile)},
                      'requests': [json.loads(line) for line in (files / 'requests.jsonl').read_text().splitlines()]}
            expected = bytes(range(251)) * 4096
            initial = result['started']
            partial = {'name': 'restart.bin.crdownload', 'size': 131072,
                       'sha256': hashlib.sha256(expected[:131072]).hexdigest()}
            complete = {'name': 'restart.bin', 'size': len(expected), 'sha256': hashlib.sha256(expected).hexdigest()}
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
            ui = restarted['ui']
            if (restarted['requests_before_retry'], restarted['events'], ui.get('label'), ui.get('resume'),
                ui.get('resumeHidden'), ui.get('retryHidden'), restarted['retry_clicked'], restarted['retry_events']) != (
                1, [], 'Failed - Crash', True, False, True, True, []
            ):
                raise ValueError(f'unexpected resumed item: {restarted}')
            requests = result['requests']
            if len(requests) != 2 or any('\r\nrange:' in request.lower() or '\r\nif-range:' in request.lower() for request in requests) or '\r\naccept-encoding: identity\r\n' not in requests[1].lower():
                raise ValueError(f'unexpected resume requests: {requests}')
            rows = result['after_restart']['history']['downloads']
            if result['after_restart']['files'] != [complete] or len(rows) != 1:
                raise ValueError('resumed file or history differs')
            row = rows[0]
            if (row['guid'], row['received_bytes'], row['total_bytes'], row['state'], row['interrupt_reason'], row['etag'], row['last_modified']) != (
                initial['begin']['guid'], len(expected), len(expected), 1, 50, '"download-restart"', 'Sat, 01 Nov 2025 00:00:00 GMT'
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
