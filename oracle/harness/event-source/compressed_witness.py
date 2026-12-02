"""Check native EventSource delivery through flushed compressed responses."""

import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle' / 'launch'))
from cdp import Cdp

ENCODED = {
    'gzip': (
        '1f8b0800000000000003ca4cb15228c9cf4ecde32a4a2d29aab45230e04a492c49b45248cb2c2a2ee1e202000000ffff',
        '83708a5393f3f352b8b80078358c792e000000',
    ),
    'deflate': (
        '789cca4cb15228c9cf4ecde32a4a2d29aab45230e04a492c49b45248cb2c2a2ee1e202000000ffff',
        '83708a5393f3f352b8b80067240ed1',
    ),
    'br': (
        '8b0f8069643a20746f6b656e0a72657472793a20300a646174613a2066697273740a0a',
        'd100805f42a10891a41ae0040d',
    ),
    'zstd': (
        '28b52ffd005800010069643a20746f6b656e0a72657472793a20300a646174613a2066697273740a0a',
        '710000646174613a207365636f6e640a0a',
    ),
}


class Server(ThreadingHTTPServer):
    daemon_threads = False
    block_on_close = True

    def __init__(self):
        super().__init__(('127.0.0.1', 0), Handler)
        self.lock = threading.Lock()
        self.release = {coding: threading.Event() for coding in ENCODED}
        self.held = {coding: False for coding in ENCODED}
        self.requests = {coding: [] for coding in ENCODED}
        self.errors = []


class Handler(BaseHTTPRequestHandler):
    def setup(self):
        super().setup()
        self.connection.settimeout(12)

    def do_GET(self):
        parts = self.path.split('/')
        if self.path == '/':
            body = b'<!doctype html><title>Compressed EventSource</title>'
            self.send_response(200)
            self.send_header('Content-Length', str(len(body)))
            self.send_header('Content-Type', 'text/html')
            self.end_headers()
            self.wfile.write(body)
            return
        if len(parts) != 3 or parts[2] not in ENCODED:
            self.send_error(404)
            return
        kind, coding = parts[1:]
        if kind == 'release':
            self.server.release[coding].set()
            self.send_response(204)
            self.end_headers()
            return
        if kind != 'events':
            self.send_error(404)
            return
        with self.server.lock:
            requests = self.server.requests[coding]
            requests.append(self.headers.get('Last-Event-ID'))
            index = len(requests)
        if index > 1:
            self.send_response(204)
            self.send_header('Connection', 'close')
            self.end_headers()
            self.close_connection = True
            return
        first, second = (bytes.fromhex(part) for part in ENCODED[coding])
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.send_header('Content-Encoding', coding)
        self.send_header('Cache-Control', 'no-store')
        self.send_header('Connection', 'close')
        self.send_header('Content-Length', str(len(first) + len(second)))
        self.end_headers()
        try:
            self.wfile.write(first)
            self.wfile.flush()
            self.server.held[coding] = self.server.release[coding].wait(8)
            if not self.server.held[coding]:
                raise TimeoutError('first event was not delivered before encoded EOF')
            self.wfile.write(second)
            self.wfile.flush()
        except (OSError, TimeoutError) as error:
            with self.server.lock:
                self.server.errors.append(f'{coding}: {error!r}')
        self.close_connection = True

    def log_message(self, format, *args):
        pass


def observe(chrome, profile, url):
    args = [str(chrome), '--headless=new', '--disable-gpu', '--in-process-gpu', '--no-sandbox',
            '--no-first-run', '--no-default-browser-check', '--disable-background-networking',
            '--disable-component-update', '--disable-sync', '--disable-default-apps', '--disable-extensions',
            '--disable-quic', '--no-pings', '--metrics-recording-only', '--no-proxy-server',
            '--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1', '--remote-debugging-port=0',
            f'--user-data-dir={profile}', 'about:blank']
    env = {**os.environ, 'LD_LIBRARY_PATH': str(chrome.parent / 'lib')}
    with subprocess.Popen(args, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=env) as process:
        client = None
        try:
            portfile = profile / 'DevToolsActivePort'
            deadline = time.monotonic() + 20
            while not portfile.is_file():
                if process.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError('Hydrogen did not publish its DevTools port')
                time.sleep(0.02)
            client = Cdp.connect_when_ready(f'http://127.0.0.1:{portfile.read_text().splitlines()[0]}', 5)
            page = client.page()
            client.send('Page.enable', session=page)
            client.send('Page.navigate', {'url': url}, session=page)
            client.wait_event('Page.loadEventFired', session=page, timeout=10)
            script = '''async coding => await new Promise((resolve, reject) => {
              const events = [], source = new EventSource('/events/' + coding);
              const timer = setTimeout(() => {source.close(); reject(new Error('timed out'));}, 12000);
              source.onmessage = event => {
                events.push([event.data, event.lastEventId]);
                if (event.data === 'first') fetch('/release/' + coding).catch(reject);
              };
              source.onerror = () => {
                if (source.readyState === EventSource.CLOSED) {
                  clearTimeout(timer);
                  setTimeout(() => resolve({events, readyState: source.readyState}), 300);
                }
              };
            })'''
            results = {}
            for coding in ENCODED:
                results[coding] = client.evaluate(page, f'({script})("{coding}")', timeout=15)
            return results
        finally:
            try:
                if client is not None:
                    active_error = sys.exc_info()[0] is not None
                    try:
                        client.send('Browser.close', timeout=3)
                    except (OSError, TimeoutError) as error:
                        if not active_error:
                            raise
                        print(f'browser close failed: {error}', file=sys.stderr)
                    finally:
                        client.close()
            finally:
                if process.poll() is None:
                    try:
                        process.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        process.wait()


def main():
    chrome = Path(os.environ['MANGANESE_FROZEN_CHROME']).resolve(strict=True)
    scratch = ROOT / '.work' / 'tmp'
    scratch.mkdir(parents=True, exist_ok=True)
    server = Server()
    thread = threading.Thread(target=server.serve_forever)
    thread.start()
    try:
        with tempfile.TemporaryDirectory(prefix='event-source-compressed-', dir=scratch) as profile:
            results = observe(chrome, Path(profile), f'http://127.0.0.1:{server.server_port}/')
    finally:
        for event in server.release.values():
            event.set()
        server.shutdown()
        thread.join()
        server.server_close()
    if server.errors:
        raise AssertionError(f'stream errors: {server.errors!r}')
    for coding in ENCODED:
        expected = {'events': [['first', 'token'], ['second', 'token']], 'readyState': 2}
        if results[coding] != expected or not server.held[coding] or server.requests[coding] != [None, 'token']:
            raise AssertionError(f'{coding}: result={results[coding]!r} held={server.held[coding]!r} requests={server.requests[coding]!r}')
        print(f'{coding}: first event before compressed EOF, second after release, resumed with token, 204 closed')
    print(f'matched {len(ENCODED)} compressed EventSource streams')


if __name__ == '__main__':
    main()
