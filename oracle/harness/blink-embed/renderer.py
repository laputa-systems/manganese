"""Compare the same two HTML documents in Hydrogen and the Cargo launcher."""
import argparse
from collections.abc import Callable
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import tempfile
import threading
from http.server import ThreadingHTTPServer

from hydrogen import Page, PAGES, ROOT, run_interruptible, start
from cdp import Cdp


class RelayPage(Page):
    def do_GET(self) -> None:
        self.page_script = (PAGES / 'lifecycle.html').read_bytes() if self.path == '/second' else b''
        super().do_GET()

    def handle(self) -> None:
        self.connection.settimeout(10)
        if self.rfile.peek(1)[:1] == b'\x05':
            if self.rfile.read(3) != b'\x05\x01\x00':
                return
            self.wfile.write(b'\x05\x00')
            header = self.rfile.read(4)
            if header != b'\x05\x01\x00\x03':
                return
            host = self.rfile.read(int.from_bytes(self.rfile.read(1), 'big'))
            if host != b'renderer.test' or self.rfile.read(2) != b'\x00\x50':
                return
            self.wfile.write(b'\x05\x00\x00\x01\x7f\x00\x00\x01\x00\x50')
        super().handle()


def observe(client: Cdp, origin: str) -> list[object]:
    page = client.page()
    client.send('Page.enable', session=page)
    client.send('Page.setLifecycleEventsEnabled', {'enabled': True}, session=page)
    results: list[object] = []
    for path in ('/redirect', '/second'):
        nav = client.send('Page.navigate', {'url': origin + path}, session=page)
        client.wait_event('Page.loadEventFired', page, timeout=10)
        client.wait_event('Page.domContentEventFired', page, timeout=2)
        events = []
        for _ in range(32):
            event = client.wait_event('Page.lifecycleEvent', page, timeout=3)
            if event.get('loaderId') == nav['loaderId'] and event.get('frameId') == nav['frameId'] and event['name'] in ('DOMContentLoaded', 'load'):
                events.append(event['name'])
                if event['name'] == 'load':
                    break
        if events != ['DOMContentLoaded', 'load']:
            raise ValueError(f'unexpected lifecycle: {events}')
        results.append(events)
        results.append(client.evaluate(page, '({text:document.querySelector("#proof").textContent})'))
        root = client.send('DOM.getDocument', session=page)['root']
        def html() -> str:
            return client.send('DOM.getOuterHTML', {'nodeId': root['nodeId']}, session=page)['outerHTML']
        results.append(html())
        results.append(client.evaluate(page, 'document.querySelector("#proof").textContent="mutated λ"'))
        results.append(html())
        results.append(client.evaluate(page, 'Promise.resolve(41).then(x=>x+1)'))
        thrown = client.send('Runtime.evaluate', {'expression': 'throw new Error("fixture")',
            'returnByValue': True, 'awaitPromise': True}, session=page)
        results.append(thrown['exceptionDetails']['exception']['description'].splitlines()[0])
    return results


def compare[T](binary: Path, scratch: Path, server: ThreadingHTTPServer, hydrogen: bool,
               inspect: Callable[[Cdp, str], T], script: bool = True) -> T:
    with tempfile.TemporaryDirectory(dir=scratch) as directory:
        profile = Path(directory)
        if hydrogen:
            process, client = start(binary, profile, False)
        else:
            with socket.socket() as probe:
                probe.bind(('127.0.0.1', 0))
                port = probe.getsockname()[1]
            process = subprocess.Popen([binary, ROOT / 'crates/asm-headless-fetch/data/root.der',
                f'--user-data-dir={profile}', f'--disk-cache-dir={profile}/cache',
                f'--remote-debugging-port={port}', f'--proxy-server=socks5://127.0.0.1:{server.server_port}'],
                start_new_session=True, env={**os.environ, 'MANGANESE_JAVASCRIPT': str(int(script))})
            client = None
        try:
            if client is None:
                client = Cdp.connect_when_ready(f'http://127.0.0.1:{port}', deadline_seconds=10)
            result = inspect(client, f'http://127.0.0.1:{server.server_port}' if hydrogen else 'http://renderer.test')
            client.send('Browser.close')
            if process.wait(timeout=5) != 0:
                raise RuntimeError('browser shutdown failed')
            return result
        finally:
            if client:
                client.close()
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()


def run(observer: Callable[[Cdp, str], list[object]], description: str | None) -> None:
    parser = argparse.ArgumentParser(description=description, allow_abbrev=False,
        epilog=f'Example: python3 -B {Path(sys.argv[0]).name} --hydrogen /browser/chrome --launcher /bin/document_service --scratch /scratch. '
               'Ctrl-C terminates the active browser and removes the profile (exit 130). A second interrupt forces exit.')
    parser.add_argument('--hydrogen', type=Path, required=True, help='pinned Hydrogen executable')
    parser.add_argument('--launcher', type=Path, required=True, help='Cargo document_service with blink-renderer')
    parser.add_argument('--scratch', type=Path, required=True, help='short writable profile parent directory')
    if len(sys.argv) == 1:
        parser.print_help()
        return
    args = parser.parse_args()
    with ThreadingHTTPServer(('127.0.0.1', 0), RelayPage) as server:
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            expected = compare(args.hydrogen, args.scratch, server, True, observer)
            actual = compare(args.launcher, args.scratch, server, False, observer)
            for index, (left, right) in enumerate(zip(expected, actual, strict=True)):
                if left != right:
                    raise ValueError(f'observation {index}: {left!r} != {right!r}')
            print(f'{len(actual)} renderer observations matched Hydrogen')
        finally:
            server.shutdown()
            thread.join()


def main() -> None:
    run(observe, __doc__)


if __name__ == '__main__':
    run_interruptible(main)
