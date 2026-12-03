"""Navigate an ordinary session past the limit and verify it in Hydrogen."""

import argparse
from contextlib import ExitStack
import json
import os
from pathlib import Path
import signal
import socketserver
import subprocess
import sys
import tempfile
import threading
import time

from restore import Page, ROOT, ThreadingHTTPServer
from cdp import Cdp, CdpError
from witness_signals import run_interruptible


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog='Example: capacity.py /path/to/chrome /path/to/document_service. Ctrl-C stops the witness, removes its scratch profile and exits by SIGINT (130 in a shell). A second Ctrl-C forces exit during cleanup.')
    parser.add_argument('browser', type=Path, help='pinned Hydrogen executable')
    parser.add_argument('launcher', type=Path, help='ordinary musl document_service executable')
    args = parser.parse_args()
    browser, launcher = args.browser.resolve(), args.launcher.resolve()
    server = ThreadingHTTPServer(('127.0.0.1', 0), Page)
    base = f'http://127.0.0.1:{server.server_port}/'
    requests = []
    failures = []

    class Relay(socketserver.StreamRequestHandler):
        def handle(self):
            try:
                version, count = self.rfile.read(2)
                assert version == 5 and 0 in self.rfile.read(count)
                self.wfile.write(bytes([5, 0]))
                version, command, _, kind = self.rfile.read(4)
                host = self.rfile.read(self.rfile.read(1)[0]).decode() if kind == 3 else '.'.join(map(str, self.rfile.read(4)))
                port = int.from_bytes(self.rfile.read(2), 'big')
                assert (version, command, host, port) == (5, 1, '127.0.0.1', server.server_port)
                self.wfile.write(bytes([5, 0, 0, 1, 127, 0, 0, 1, 0, 0]))
                method, path, _ = self.rfile.readline().decode().split()
                assert method == 'GET'
                requests.append(path)
                while self.rfile.readline().strip():
                    pass
                self.wfile.write(b'HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok')
            except BaseException as error:
                failures.append(repr(error))
                raise

    with tempfile.TemporaryDirectory(dir=os.environ['TMPDIR'], prefix='capacity-') as directory, ExitStack() as stack:
        profile = Path(directory) / 'profile'
        profile.mkdir()
        stack.callback(server.server_close)
        relay = socketserver.ThreadingTCPServer(('127.0.0.1', 1080), Relay)
        stack.callback(relay.server_close)
        relay.block_on_close = True
        for peer in (server, relay):
            thread = threading.Thread(target=peer.serve_forever)
            thread.start()
            stack.callback(thread.join)
            stack.callback(peer.shutdown)
        history = ROOT / 'oracle/harness/session-storage/history.py'
        def reference(mode):
            child = subprocess.Popen([sys.executable, '-B', str(history), str(browser), str(profile), mode, base], start_new_session=True)
            try:
                if child.wait(timeout=90) != 0:
                    raise RuntimeError(f'Hydrogen {mode} failed')
            finally:
                if child.poll() is None:
                    os.killpg(child.pid, signal.SIGTERM)
                    try:
                        child.wait(timeout=15)
                    except subprocess.TimeoutExpired:
                        os.killpg(child.pid, signal.SIGKILL)
                        child.wait()
        reference('capture')
        command = ['bwrap', '--die-with-parent']
        for path in ('/bin', '/lib', '/usr'):
            command.extend(['--ro-bind', path, path])
        command += ['--proc', '/proc', '--dev', '/dev', '--tmpfs', '/tmp', '--dir', '/etc',
                    '--dir', '/home/browser/Downloads', '--bind', str(profile), '/profile',
                    '--ro-bind', str(launcher), '/document_service', '--ro-bind',
                    str(ROOT / 'crates/asm-headless-fetch/data/root.der'), '/fixture.der',
                    '/document_service', '/fixture.der', '--restore-last-session']
        process = subprocess.Popen(command, start_new_session=True)
        try:
            client = Cdp.connect_when_ready(deadline_seconds=25)
            try:
                deadline = time.monotonic() + 20
                while True:
                    targets = client.send('Target.getTargets')['targetInfos']
                    target = next((t for t in targets if t['url'] == base + 'first'), None)
                    if target is not None:
                        break
                    if time.monotonic() >= deadline:
                        raise RuntimeError(f'restored target did not appear: {targets}')
                    time.sleep(.05)
                session = client.send('Target.attachToTarget', {'targetId': target['targetId'], 'flatten': True})['sessionId']
                deadline = time.monotonic() + 20
                while True:
                    try:
                        client.send('DOMStorage.getDOMStorageItems', {'storageId': {'securityOrigin': base.rstrip('/'), 'isLocalStorage': False}}, session=session)
                        break
                    except CdpError:
                        if time.monotonic() > deadline:
                            raise
                        time.sleep(.05)
                client.send('Network.enable', session=session)
                for index in range(140):
                    client.send('Page.navigate', {'url': base + str(index)}, session=session)
                    client.wait_event('Network.loadingFinished', session=session)
                client.send('Browser.close')
                assert process.wait(timeout=15) == 0
            finally:
                client.close()
        finally:
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
        reference('verify-capacity')
        stack.close()
        assert requests == ['/first'] + [f'/{index}' for index in range(140)], requests
        assert not failures, failures
        print(json.dumps({'requests': len(requests), 'history': [90, 139], 'selected': 49}))


if __name__ == '__main__':
    run_interruptible(main, force_on_second=True)
