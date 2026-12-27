"""Drive the trusted loopback page through Manganese's CDP endpoint."""

import argparse
import base64
from collections.abc import Iterator
from contextlib import contextmanager
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import os
from pathlib import Path
from queue import Empty, SimpleQueue
import signal
import struct
import subprocess
import sys
import tempfile
import threading
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'wpt'))
import capture
import local
from resources_linux import prepare_loopback


MENU = b"""<!doctype html><meta charset=utf-8><title>Order</title>
<style>body{margin:0}#item{width:160px;height:60px;background:#ffd365}
#item.served{background:#baf2b0}</style>
<div id=item>Order tea</div><script>
let item = document.getElementById('item');
let state = 'ready';
item.addEventListener('click', function(event) {
    if (!event.isTrusted || event.detail !== 1 || event.target !== item) return;
    state = 'waiting';
    let request = new XMLHttpRequest();
    request.open('GET','/next');
    request.onload = function() {
        item.firstChild.data = this.responseText;
        state = 'status ' + this.status;
        queueMicrotask(() => { item.className = 'served'; state += ' done'; });
    };
    request.onerror = function() { state = 'error'; };
    request.send();
});
</script>"""
ANSWER = 'available π'


@contextmanager
def application(answer: str) -> Iterator[tuple[str, SimpleQueue[tuple[str, str]], threading.Event]]:
    requests: SimpleQueue[tuple[str, str]] = SimpleQueue()
    release = threading.Event()

    class Handler(BaseHTTPRequestHandler):
        timeout = 10

        def do_GET(self) -> None:
            requests.put((self.path, self.headers.get('User-Agent', '')))
            if self.path == '/menu':
                content, body = 'text/html', MENU
            elif self.path == '/next':
                if not release.wait(timeout=10):
                    self.send_error(504)
                    return
                content, body = 'text/plain', answer.encode()
            else:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header('Content-Type', f'{content}; charset=utf-8')
            self.send_header('Cache-Control', 'no-store')
            self.send_header('Content-Length', str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    with ThreadingHTTPServer(('127.0.0.1', 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever, args=(0.05,))
        thread.start()
        try:
            yield f'http://127.0.0.1:{server.server_port}/menu', requests, release
        finally:
            release.set()
            server.shutdown()
            thread.join()


def text(client: capture.Cdp, session: str, source: str) -> str:
    result = client.send('Runtime.evaluate', {'expression': source, 'returnByValue': True}, session=session)
    value = result.get('result', {}).get('value')
    if not isinstance(value, str) or 'exceptionDetails' in result:
        raise ValueError(f'{source} did not return text: {result}')
    return value


def screenshot(client: capture.Cdp, session: str) -> str:
    data = client.send('Page.captureScreenshot', {'format': 'png'}, session=session)['data']
    png = base64.b64decode(data, validate=True)
    if not png.startswith(b'\x89PNG\r\n\x1a\n\0\0\0\rIHDR') or struct.unpack_from('>II', png, 16) != (800, 600):
        raise ValueError('expected an 800 by 600 PNG')
    return hashlib.sha256(png).hexdigest()


def check(client: capture.Cdp, answer: str) -> None:
    with application(answer) as (url, requests, release), capture.visit(client, url) as page:
        agent = text(client, page, 'navigator.userAgent')
        if not agent or requests.get(timeout=5) != ('/menu', agent):
            raise ValueError('navigation and navigator user agents differ')
        if text(client, page, 'document.URL') != url or text(client, page, 'document.title') != 'Order':
            raise ValueError('wrong URL or title')
        probe = "state + '|' + item.textContent + '|' + item.className"
        initial = text(client, page, probe)
        if initial != 'ready|Order tea|':
            raise ValueError(f'wrong initial script state {initial!r}')
        before = screenshot(client, page)
        print('loaded', initial, before, flush=True)
        for event in ['mouseMoved', 'mousePressed', 'mouseReleased']:
            params = {'type': event, 'x': 41, 'y': 38}
            if event != 'mouseMoved':
                params.update(button='left', clickCount=1)
            client.send('Input.dispatchMouseEvent', params, session=page)
        pending = text(client, page, probe)
        if pending != 'waiting|Order tea|' or requests.get(timeout=5) != ('/next', agent):
            raise ValueError(f'wrong pending request state {pending!r}')
        print('pending', pending, flush=True)
        release.set()
        end = time.monotonic() + 5
        while (observed := text(client, page, probe)) == pending and time.monotonic() < end:
            time.sleep(.02)
        if observed != f'status 200 done|{answer}|served':
            raise ValueError(f'wrong completion {observed!r}')
        after = screenshot(client, page)
        if before == after or not requests.empty():
            raise ValueError('unchanged screenshot or unexpected request')
        print('completed', observed, after, flush=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--browser', type=Path, required=True)
    parser.add_argument('--ascii', action='store_true', help='use Latin p in place of Greek pi for the control')
    args = parser.parse_args()
    browser = args.browser.resolve(strict=True)
    prepare_loopback()
    with tempfile.TemporaryFile() as log, subprocess.Popen(
        [browser, '--headless', '--remote-debugging-address=127.0.0.1', '--remote-debugging-port=0', 'about:blank'],
        stdin=subprocess.DEVNULL, stderr=log, start_new_session=True,
    ) as process:
        try:
            client = capture.Cdp(local.endpoint(process, log.fileno()))
            try:
                check(client, 'available p' if args.ascii else ANSWER)
                client.send('Browser.close')
                if process.wait(timeout=10):
                    raise RuntimeError('browser failed during shutdown')
                print('closed')
            finally:
                client.close()
        finally:
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
            if process.returncode:
                log.seek(0)
                sys.stderr.buffer.write(log.read(4096))


if __name__ == '__main__':
    try:
        capture.run_interruptible(main, force_on_second=True)
    except Empty:
        sys.exit('journey.py: timed out waiting for a request')
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'journey.py: {error}')
