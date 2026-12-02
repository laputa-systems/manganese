"""Compare EventSource stream and reconnect behavior with native Hydrogen."""

import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle' / 'launch'))
from cdp import Cdp

FIRST = (b'\xef\xbb\xbfid: keep\r\ndata: alpha\rdata:\ndata: \xce\xb2\nevent: custom\n\n'
         b': comment\nid:bad\x00id\nevent: odd\ndata: tail\n\n'
         b'data: bad\xf0\x9f\n\ndata: \xff\n\n'
         b'retry:0\nretry:18446744073709551616\nretry:-1\n'
         b'id: uncommitted\ndata:unfinished')
SECOND = b'data: second\n\nid:\n\ndata: reset\n\nid: third\n\nretry:0\n\n'
THIRD = b'event: done\ndata: ok\n\n'
RESET_FIRST = b'retry:0\nretry:\n\n'
RESET_SECOND = b'event: done\ndata: ok\n\n'
MAX_FIRST = b'retry:0\nretry:18446744073709551615\n\n'


class Server(ThreadingHTTPServer):
    daemon_threads = False
    block_on_close = True

    def __init__(self):
        super().__init__(('127.0.0.1', 0), Handler)
        self.lock = threading.Lock()
        self.release = threading.Event()
        self.held = False
        self.requests = {'/events': [], '/reset': [], '/max': []}


class Handler(BaseHTTPRequestHandler):
    def setup(self):
        super().setup()
        self.connection.settimeout(10)

    def do_GET(self):
        if self.path == '/':
            body = b'<!doctype html><title>EventSource</title>'
        elif self.path == '/release':
            self.server.release.set()
            body = b''
        elif self.path in self.server.requests:
            assert self.headers.get('Accept') == 'text/event-stream'
            assert self.headers.get('Cache-Control') == self.headers.get('Pragma') == 'no-cache'
            with self.server.lock:
                requests = self.server.requests[self.path]
                requests.append((self.headers.get('Last-Event-ID'), time.monotonic()))
                index = len(requests) - 1
            frames = {'/events': (FIRST, SECOND, THIRD), '/reset': (RESET_FIRST, RESET_SECOND), '/max': (MAX_FIRST,)}[self.path]
            if index >= len(frames):
                self.send_error(410)
                return
            body = frames[index]
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream' if self.path in self.server.requests else 'text/html')
        self.send_header('Cache-Control', 'no-store')
        self.send_header('Connection', 'close')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        try:
            for offset, byte in enumerate(body):
                self.wfile.write(bytes([byte]))
                self.wfile.flush()
                if self.path == '/events' and index == 0 and offset + 1 == FIRST.index(b'\n\n') + 2:
                    self.server.held = self.server.release.wait(8)
                    if not self.server.held:
                        raise TimeoutError('event was not dispatched before EOF')
        except (BrokenPipeError, ConnectionResetError):
            pass
        self.close_connection = True

    def log_message(self, format, *args):
        pass


def browser(chrome, profile, url):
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
            script = '''(path) => new Promise((resolve, reject) => {
              const values = [], source = new EventSource(path);
              const timer = setTimeout(() => {source.close(); reject(new Error('timed out'));}, 12000);
              for (const type of ['message', 'custom', 'odd', 'done']) source.addEventListener(type, event => {
                values.push([event.type, event.data, event.lastEventId]);
                if (type === 'custom') fetch('/release').catch(reject);
                if (type === 'done') {clearTimeout(timer); source.close(); resolve(values);}
              });
            })'''
            result = client.evaluate(page, f'({script})("/events")', timeout=15)
            reset = client.evaluate(page, f'({script})("/reset")', timeout=15)
            maximum = client.evaluate(page, """new Promise((resolve, reject) => {
              const source = new EventSource('/max');
              const guard = setTimeout(() => {source.close(); reject(new Error('no error'));}, 10000);
              source.onerror = () => {clearTimeout(guard); setTimeout(() => {source.close(); resolve('closed');}, 400);};
            })""", timeout=15)
            if maximum != 'closed':
                raise AssertionError(f'maximum retry: {maximum!r}')
            return result, reset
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


def candidate():
    frames = [FIRST, SECOND, THIRD, None, RESET_FIRST, RESET_SECOND, None, MAX_FIRST]
    data = b''.join(struct.pack('>I', len(frame)) + frame if frame is not None else b'\xff\xff\xff\xff' for frame in frames)
    env = {**os.environ, 'RUSTC_WRAPPER': 'kache', 'TMPDIR': str(ROOT / '.work' / 'tmp')}
    result = subprocess.run(['cargo', 'run', '--quiet', '--locked', '--offline', '--target', 'x86_64-unknown-linux-musl',
                             '-p', 'event-source', '--example', 'parity'], cwd=ROOT, env=env, input=data,
                            capture_output=True, check=True)
    events, states = [], []
    for line in result.stdout.decode().splitlines():
        kind, *fields = line.split('|')
        if kind == 'e':
            events.append([bytes.fromhex(field).decode() for field in fields])
        elif kind == 's':
            states.append((bytes.fromhex(fields[0]).decode(), int(fields[1])))
        else:
            raise ValueError(f'unexpected candidate output: {line}')
    return events, states


def main():
    chrome = Path(os.environ['MANGANESE_FROZEN_CHROME']).resolve(strict=True)
    scratch = ROOT / '.work' / 'tmp'
    scratch.mkdir(parents=True, exist_ok=True)
    server = Server()
    thread = threading.Thread(target=server.serve_forever)
    thread.start()
    try:
        with tempfile.TemporaryDirectory(prefix='event-source-', dir=scratch) as profile:
            events, reset_events = browser(chrome, Path(profile), f'http://127.0.0.1:{server.server_port}/')
    finally:
        server.shutdown()
        thread.join()
        server.server_close()
    actual, states = candidate()
    if events + reset_events != actual:
        raise AssertionError(f'Hydrogen events {events + reset_events!r}, Rust {actual!r}')
    if states != [('keep', 0), ('third', 0), ('third', 0), ('', 3000), ('', 3000), ('', 18446744073709551615)]:
        raise AssertionError(f'candidate reconnect state {states!r}')
    if not server.held:
        raise AssertionError('first event was not dispatched while response remained open')
    event_requests = server.requests['/events']
    reset_requests = server.requests['/reset']
    if len(server.requests['/max']) != 1:
        raise AssertionError(f'maximum retry reconnected: {server.requests["/max"]!r}')
    if [entry[0] for entry in event_requests] != [None, 'keep', 'third']:
        raise AssertionError(f'Last-Event-ID requests {event_requests!r}')
    if event_requests[1][1] - event_requests[0][1] >= 2.5:
        raise AssertionError(f'overflow changed zero retry: {event_requests!r}')
    if len(reset_requests) != 2 or reset_requests[1][1] - reset_requests[0][1] < 2:
        raise AssertionError(f'empty retry did not restore the reconnect delay: {reset_requests!r}')
    print(f'matched {len(events)} dispatched events including delivery before EOF, 3 reconnect IDs, overflow, maximum retry and empty retry reset')


if __name__ == '__main__':
    main()
