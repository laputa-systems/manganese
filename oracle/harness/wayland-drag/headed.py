"""Capture headed Hydrogen DOM drag events driven by Tinyland remote input."""

import argparse
import json
import os
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
from witness_signals import run_interruptible

PAGE = b'''<!doctype html><meta charset="utf-8"><title>Drag witness</title>
<style>html,body{margin:0;height:100%}body{display:flex}#source,#target{width:50%;height:100%}#source{background:#568}#target{background:#685}</style>
<div id="source" draggable="true">drag source</div><div id="target">drop target</div>
<script>
let pending = Promise.resolve();
for (const type of ['pointerdown','pointerup','dragstart','dragenter','dragover','dragleave','drop','dragend']) {
  document.addEventListener(type, event => {
    if (type === 'dragstart') event.dataTransfer.setData('text/plain', 'manganese drag payload');
    if (type === 'dragover' || type === 'drop') event.preventDefault();
    const data = type === 'dragstart' || type === 'drop' ? event.dataTransfer.getData('text/plain') : null;
    const record = {type, target:event.target.id, x:event.clientX, y:event.clientY, data};
    pending = pending.then(() => fetch('/event', {method:'POST', body:JSON.stringify(record)}));
  });
}
requestAnimationFrame(() => requestAnimationFrame(() => fetch('/ready', {method:'POST'})));
</script>'''


class Witness:
    def __init__(self, runtime: Path) -> None:
        self.runtime = runtime
        self.events: list[dict] = []
        self.done = threading.Event()
        self.error: Exception | None = None
        self.released = False
        self.target_motion = False

    def command(self, data: bytes) -> None:
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as peer:
            peer.settimeout(5)
            peer.connect(str(self.runtime / 'local-drag.sock'))
            peer.sendall(data)
            if peer.recv(1) != b'\x01':
                raise RuntimeError('invalid input acknowledgment')

    def pointer(self, x: int, y: int) -> None:
        self.command(b'\x04' + struct.pack('<II', x, y))

    def record(self, event: dict) -> None:
        self.events.append(event)
        kind = event.get('type')
        if kind == 'pointerdown':
            self.pointer(360, 384)
        elif kind == 'dragstart':
            self.pointer(768, 384)
        elif kind == 'dragenter' and event.get('target') == 'target':
            self.pointer(767, 384)
        elif kind == 'dragover' and event.get('target') == 'target' and not self.released:
            if self.target_motion:
                self.released = True
                self.command(b'\x02')
            else:
                self.target_motion = True
                self.pointer(766, 384)
        elif kind == 'dragend':
            self.done.set()


def serve(witness: Witness) -> ThreadingHTTPServer:
    class Handler(BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            self.send_response(200)
            self.send_header('Content-Type', 'text/html; charset=utf-8')
            self.send_header('Content-Length', str(len(PAGE)))
            self.end_headers()
            self.wfile.write(PAGE)

        def do_POST(self) -> None:
            try:
                if self.path == '/ready':
                    witness.pointer(256, 384)
                    witness.command(b'\x03')
                elif self.path == '/event':
                    witness.record(json.loads(self.rfile.read(int(self.headers['Content-Length']))))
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
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--browser', type=Path, required=True)
    parser.add_argument('--tinyland', type=Path, required=True)
    parser.add_argument('--host', type=Path, required=True)
    parser.add_argument('--scratch', type=Path, required=True)
    parser.add_argument('--expect', choices=('cancel', 'drop'), required=True)
    args = parser.parse_args()
    if not args.scratch.is_absolute():
        parser.error('--scratch must be an absolute path')
    args.scratch.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='hydrogen-drag-', dir=args.scratch) as directory:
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
                       'TINYLAND_XKB_ROOT': '/usr/share/X11/xkb', 'MANGANESE_DRAG_WITNESS': 'browser',
                       'WAYLAND_DEBUG': 'client',
                       'LD_LIBRARY_PATH': str(args.browser.parent / 'lib')}
        command = [str(args.host), str(root), str(args.tinyland), '--remote', '--width', '1024', '--height', '768',
                   '--socket', 'wayland-1', '--', str(args.browser), '--ozone-platform=wayland', '--no-sandbox',
                   '--disable-gpu', '--disable-background-networking', '--disable-dev-shm-usage', '--no-proxy-server',
                   '--no-first-run', f'--user-data-dir={profile}', f'--app={url}']
        try:
            with (root / 'browser.log').open('wb') as log:
                process = subprocess.Popen(command, env=environment, stdout=log, stderr=log, start_new_session=True)
                try:
                    deadline = time.monotonic() + 30
                    while not witness.done.wait(.1):
                        if process.poll() is not None:
                            raise RuntimeError(f'remote host exited with status {process.returncode}')
                        if time.monotonic() >= deadline:
                            raise TimeoutError('no dragend within 30 seconds')
                    if witness.error is not None:
                        raise witness.error
                    protocol = [line for line in (root / 'browser.log').read_text(errors='replace').splitlines()
                                if 'wl_data_device' in line or 'wl_data_source' in line or 'wl_data_offer' in line]
                    drops = [event for event in witness.events if event['type'] == 'drop']
                    if not any(event['type'] == 'dragstart' and event['data'] == 'manganese drag payload' for event in witness.events):
                        raise RuntimeError('browser did not start the DOM drag with the expected data')
                    if not any('start_drag(' in line for line in protocol):
                        raise RuntimeError('browser did not start a Wayland drag')
                    if args.expect == 'cancel':
                        if drops or not any('cancelled()' in line for line in protocol):
                            raise RuntimeError('expected Wayland cancellation without DOM drop')
                    elif (len(drops) != 1 or drops[0]['data'] != 'manganese drag payload'
                          or not all(any(event['type'] == kind and event['target'] == 'target' for event in witness.events) for kind in ('dragenter', 'dragover'))
                          or not any('wl_data_device' in line and '.drop()' in line for line in protocol)):
                        raise RuntimeError('expected one Wayland and DOM drop with the original data')
                    print(json.dumps({'events': witness.events, 'wayland_data': protocol}), flush=True)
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
            print((root / 'browser.log').read_text(errors='replace')[-6000:], file=sys.stderr)
            print(json.dumps({'partial_events': witness.events}), file=sys.stderr)
            raise
        finally:
            server.shutdown()
            thread.join()
            server.server_close()


if __name__ == '__main__':
    run_interruptible(main)
