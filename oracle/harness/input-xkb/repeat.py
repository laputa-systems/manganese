"""Capture held-key DOM events from headed Hydrogen on the pinned Tinyland peer."""

import argparse
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
from witness_signals import run_interruptible
from cdp import Cdp

PAGE = b'''<!doctype html><meta charset="utf-8"><title>Key repeat witness</title>
<style>html,body,input{margin:0;width:100%;height:100%;background:#444;color:white}</style>
<input id="input" autofocus><script>
let pending = Promise.resolve();
for (const type of ['keydown', 'keyup']) {
  window.addEventListener(type, event => {
    const record = {type: event.type, key: event.key, code: event.code, repeat: event.repeat};
    pending = pending.then(() => fetch('/event', {method:'POST', body:JSON.stringify(record)}));
  });
}
document.getElementById('input').focus();
fetch('/ready', {method:'POST'});
</script>'''


class Witness:
    def __init__(self, runtime: Path) -> None:
        self.runtime = runtime
        self.events: list[dict] = []
        self.requests: list[str] = []
        self.done = threading.Event()
        self.error: Exception | None = None
        self.acknowledged = False

    def signal(self, name: str) -> None:
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as peer:
            peer.settimeout(5)
            peer.connect(str(self.runtime / name))
            peer.sendall(b'\x01')

    def record(self, event: dict) -> None:
        self.events.append(event)
        if not self.acknowledged and sum(item.get('type') == 'keydown' and item.get('repeat') is True for item in self.events) >= 2:
            self.signal('repeat.sock')
            self.acknowledged = True
        if event.get('type') == 'keyup':
            self.done.set()


def serve(witness: Witness) -> ThreadingHTTPServer:
    class Handler(BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            witness.requests.append('GET ' + self.path)
            self.send_response(200)
            self.send_header('Content-Type', 'text/html; charset=utf-8')
            self.send_header('Content-Length', str(len(PAGE)))
            self.end_headers()
            self.wfile.write(PAGE)

        def do_POST(self) -> None:
            try:
                witness.requests.append('POST ' + self.path)
                if self.path == '/ready':
                    witness.signal('repeat-ready.sock')
                elif self.path == '/event':
                    size = int(self.headers['Content-Length'])
                    witness.record(json.loads(self.rfile.read(size)))
                else:
                    raise ValueError('unexpected request')
                self.send_response(204)
                self.end_headers()
            except Exception as error:
                witness.error = error
                witness.done.set()
                self.send_error(500)

        def log_message(self, _format: str, *_args: object) -> None:
            pass

    return ThreadingHTTPServer(('127.0.0.1', 0), Handler)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog='Example: python3 -B oracle/harness/input-xkb/repeat.py --browser /path/chrome --tinyland /path/tinyland --host /path/remote-host --scratch /path/.work/tmp. Ctrl-C stops the witness and its browser.')
    parser.add_argument('--browser', type=Path, required=True, help='pinned Hydrogen chrome executable')
    parser.add_argument('--tinyland', type=Path, required=True, help='pinned Tinyland executable')
    parser.add_argument('--host', type=Path, required=True, help='repeat-enabled remote host executable')
    parser.add_argument('--scratch', type=Path, required=True, help='short absolute scratch directory under .work')
    args = parser.parse_args()
    if not args.scratch.is_absolute():
        parser.error('--scratch must be an absolute path')
    args.scratch.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='hydrogen-repeat-', dir=args.scratch) as directory:
        root = Path(directory)
        runtime = root / 'runtime'
        runtime.mkdir(mode=0o700)
        profile = root / 'profile'
        profile.mkdir()
        witness = Witness(runtime)
        server = serve(witness)
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        url = f'http://127.0.0.1:{server.server_port}/'
        environment = {**os.environ, 'TMPDIR': str(args.scratch), 'XDG_RUNTIME_DIR': str(runtime), 'XKB_CONFIG_ROOT': '/usr/share/X11/xkb',
                       'TINYLAND_XKB_ROOT': '/usr/share/X11/xkb', 'MANGANESE_PEER_INPUT': '1',
                       'MANGANESE_PEER_REPEAT': '1', 'LD_LIBRARY_PATH': str(args.browser.parent / 'lib')}
        command = [str(args.host), str(root), str(args.tinyland), '--remote', '--width', '1024', '--height', '768',
                   '--socket', 'wayland-1', '--', str(args.browser), '--ozone-platform=wayland', '--no-sandbox',
                   '--disable-gpu', '--disable-background-networking', '--disable-dev-shm-usage', '--no-proxy-server',
                   '--no-first-run', '--remote-debugging-port=0', f'--user-data-dir={profile}', f'--app={url}']
        try:
            with (root / 'browser.log').open('wb') as log:
                process = subprocess.Popen(command, env=environment, stdout=log, stderr=log, start_new_session=True)
                try:
                    deadline = time.monotonic() + 30
                    while not witness.done.wait(.1):
                        if process.poll() is not None:
                            raise RuntimeError(f'remote host exited with status {process.returncode}')
                        if time.monotonic() >= deadline:
                            try:
                                port, endpoint = (profile / 'DevToolsActivePort').read_text().splitlines()[:2]
                                client = Cdp(f'ws://127.0.0.1:{port}{endpoint}')
                                try:
                                    targets = client.send('Target.getTargets')['targetInfos']
                                    print(json.dumps({'targets': targets}), file=sys.stderr)
                                    for target in targets:
                                        if target['type'] == 'page':
                                            session = client.send('Target.attachToTarget', {'targetId': target['targetId'], 'flatten': True})['sessionId']
                                            print(json.dumps({'document': client.evaluate(session, "({url:location.href,ready:document.readyState,focus:document.hasFocus()})")}), file=sys.stderr)
                                finally:
                                    client.close()
                            except Exception as error:
                                print(f'could not inspect the timed-out browser: {error}', file=sys.stderr)
                            raise TimeoutError('no keyup from the headed browser within 30 seconds')
                    if witness.error is not None:
                        raise witness.error
                    events = witness.events
                    assert events and events[0] == {'type': 'keydown', 'key': 'a', 'code': 'KeyA', 'repeat': False}, events
                    assert len(events) >= 4, events
                    assert all(event == {'type': 'keydown', 'key': 'a', 'code': 'KeyA', 'repeat': True} for event in events[1:-1]), events
                    assert events[-1] == {'type': 'keyup', 'key': 'a', 'code': 'KeyA', 'repeat': False}, events
                    print(json.dumps({'events': events}), flush=True)
                finally:
                    try:
                        os.killpg(process.pid, signal.SIGTERM)
                    except ProcessLookupError:
                        pass
                    try:
                        process.wait(timeout=10)
                    except subprocess.TimeoutExpired:
                        os.killpg(process.pid, signal.SIGKILL)
                        process.wait(timeout=10)
        except Exception:
            log_path = root / 'browser.log'
            if log_path.exists():
                print(log_path.read_text(errors='replace')[-6000:], file=sys.stderr)
            print(json.dumps({'partial_events': witness.events}), file=sys.stderr)
            print(json.dumps({'requests': witness.requests}), file=sys.stderr)
            raise
        finally:
            server.shutdown()
            thread.join()
            server.server_close()


if __name__ == '__main__':
    run_interruptible(main)
