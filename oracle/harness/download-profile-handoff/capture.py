"""Capture a resumable Hydrogen profile for the download profile handoff tests."""
import argparse
from contextlib import ExitStack, redirect_stdout
from io import StringIO
import json
import os
from pathlib import Path
import shutil
import signal
import socketserver
import subprocess
import sys
import tempfile
from threading import Thread
from time import monotonic, sleep

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
sys.path.insert(0, str(ROOT / 'oracle/harness/download-restart'))
import appliance
import peer
from witness_signals import run_interruptible


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog='Example: python3 -B oracle/harness/download-profile-handoff/capture.py /path/to/verified/browser. Ctrl-C stops the browser and peer.')
    parser.add_argument('browser_root', type=Path, help='verified frozen browser directory')
    args = parser.parse_args()
    browser_root = args.browser_root.resolve(strict=True)
    if browser_root.parent.name != '0103d7fded225b8c03883cb82fd15887939facafaba33d75d7831dcb2fa926e7' or not (browser_root.parent / 'verified').is_file():
        raise ValueError('browser root is not the pinned verified Hydrogen extraction')
    scratch = ROOT / '.work/tmp'
    scratch.mkdir(parents=True, exist_ok=True)
    run = Path(tempfile.mkdtemp(prefix='download-capture-', dir=scratch))
    profile, downloads, fixture = (run / name for name in ('profile', 'downloads', 'fixture'))
    for directory in (profile, downloads, fixture):
        directory.mkdir()
    peer.FILES, peer.DOWNLOADS, peer.DOWNLOAD_PATH, peer.VALIDATOR = fixture, downloads, str(downloads), 'strong'
    with ExitStack() as cleanup:
        server = cleanup.enter_context(socketserver.ThreadingTCPServer(('127.0.0.1', 0), peer.Peer))
        server.daemon_threads = True
        thread = Thread(target=server.serve_forever)
        thread.start()
        cleanup.callback(thread.join)
        cleanup.callback(server.shutdown)
        cleanup.callback((fixture / 'release').touch)
        switches = [switch for switch in appliance.HEADLESS_SWITCHES if not switch.startswith('--disk-cache-dir=')]
        command = [str(browser_root / 'chrome'), *switches, '--no-sandbox', '--no-first-run', '--no-default-browser-check',
                   '--remote-debugging-port=0', f'--user-data-dir={profile}', f'--disk-cache-dir={run / "disk"}',
                   f'--proxy-server=socks5://127.0.0.1:{server.server_address[1]}', '--proxy-bypass-list=<-loopback>', 'about:blank']
        browser = subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True,
                                   env={**os.environ, 'LD_LIBRARY_PATH': str(browser_root / 'lib')})
        try:
            active = profile / 'DevToolsActivePort'
            deadline = monotonic() + 30
            while not active.exists():
                if browser.poll() is not None or monotonic() >= deadline:
                    raise RuntimeError('browser did not publish its endpoint')
                sleep(.05)
            port = active.read_text().splitlines()[0]
            peer.ENDPOINT = f'http://127.0.0.1:{port}'
            output = StringIO()
            with redirect_stdout(output):
                peer.start(abrupt=True, hold_seconds=12)
            started = json.loads(output.getvalue())
            os.killpg(browser.pid, signal.SIGKILL)
            if browser.wait(timeout=15) != -signal.SIGKILL:
                raise RuntimeError('browser did not stop at the interrupted checkpoint')
            database = run / 'shared_proto_db'
            partial = run / 'partial'
            shutil.copytree(profile / 'Default/shared_proto_db', database)
            shutil.copyfile(downloads / 'restart.bin.crdownload', partial)
            print(json.dumps({'database': str(database), 'partial': str(partial), 'guid': started['begin']['guid']}), flush=True)
        finally:
            if browser.poll() is None:
                os.killpg(browser.pid, signal.SIGTERM)
            browser.wait(timeout=15)


if __name__ == '__main__':
    run_interruptible(main)
