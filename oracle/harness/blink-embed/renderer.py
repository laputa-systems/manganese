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
import time
from http.server import ThreadingHTTPServer

from hydrogen import Page, PAGES, ROOT, run_interruptible
from cdp import Cdp
from probe import sandbox_witness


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
    if client.evaluate(page, 'new Intl.NumberFormat("de-DE").format(1234.5)') != '1.234,5':
        raise ValueError('unexpected ICU decimal formatting')
    return results


def thread_status(path: Path) -> dict[str, str]:
    return dict(line.split(':', 1) for line in (path / 'status').read_text().splitlines())


def check_thread(thread: Path, fields: dict[str, str], inherited: int) -> None:
    if int(fields['Seccomp']) != 2 or int(fields['NoNewPrivs']) != 1:
        raise RuntimeError(f'unconfined thread {thread}')
    if int(fields['Seccomp_filters']) <= inherited:
        raise RuntimeError(f'{thread} has no additional filter')
    for key in ('CapInh', 'CapPrm', 'CapEff', 'CapAmb'):
        if int(fields[key], 16):
            raise RuntimeError(f'{thread} retained {key}')


def check_threads(browser: int, pid: int) -> None:
    inherited = int(thread_status(Path(f'/proc/{browser}'))['Seccomp_filters'])
    tasks = Path(f'/proc/{pid}/task')
    for thread in tasks.iterdir():
        check_thread(thread, thread_status(thread), inherited)


def check_confinement(browser: int, pid: int) -> None:
    root = Path(f'/proc/{pid}')
    if (root / 'environ').read_bytes():
        raise RuntimeError('renderer inherited environment variables')
    for name in ('user', 'pid', 'net'):
        if (root / 'ns' / name).readlink() == Path(f'/proc/{browser}/ns/{name}').readlink():
            raise RuntimeError(f'renderer shares browser {name} namespace')
    check_threads(browser, pid)
    descriptors = root / 'fd'
    channel = (descriptors / '0').readlink()
    if not str(channel).startswith('socket:['):
        raise RuntimeError('missing renderer IPC socket')
    for descriptor in descriptors.iterdir():
        if descriptor.name in ('0', '1', '2'):
            continue
        target = descriptor.readlink()
        if target != channel and str(target) not in {
            '/memfd:icu (deleted)', '/memfd:snapshot (deleted)', '/memfd:manganese-font (deleted)',
            'anon_inode:[eventpoll]', 'anon_inode:[eventfd]',
        }:
            raise RuntimeError(f'unexpected renderer descriptor {descriptor.name}: {target}')


def witness(browser: int, hydrogen: bool) -> int:
    result = sandbox_witness(time.monotonic() + 5)
    if not result['ok']:
        raise RuntimeError(f'renderer sandbox failed: {result}')
    pid = result['pid']
    if not isinstance(pid, int):
        raise RuntimeError('missing renderer PID')
    if os.getpgid(pid) != browser:
        raise RuntimeError('sandbox witness belongs to a different browser')
    if not hydrogen:
        check_confinement(browser, pid)
    print(f'renderer sandbox: {result}')
    return pid


def compare[T](binary: Path, scratch: Path, server: ThreadingHTTPServer, hydrogen: bool,
               inspect: Callable[[Cdp, str], T], script: bool = True) -> T:
    with tempfile.TemporaryDirectory(dir=scratch) as directory:
        profile = Path(directory)
        with socket.socket() as probe:
            probe.bind(('127.0.0.1', 0))
            port = probe.getsockname()[1]
        if hydrogen:
            process = subprocess.Popen([binary, '--headless', '--disable-gpu', '--no-proxy-server',
                f'--remote-debugging-port={port}', f'--user-data-dir={profile}', 'about:blank'],
                env={**os.environ, 'LD_LIBRARY_PATH': str(binary.parent / 'lib')}, start_new_session=True)
        else:
            process = subprocess.Popen([binary, ROOT / 'crates/asm-headless-fetch/data/root.der',
                f'--user-data-dir={profile}', f'--disk-cache-dir={profile}/cache',
                f'--remote-debugging-port={port}', f'--proxy-server=socks5://127.0.0.1:{server.server_port}'],
                start_new_session=True, env={**os.environ, 'MANGANESE_JAVASCRIPT': str(int(script))})
        client = None
        try:
            client = Cdp.connect_when_ready(f'http://127.0.0.1:{port}', deadline_seconds=10)
            initial = witness(process.pid, hydrogen)
            result = inspect(client, f'http://127.0.0.1:{server.server_port}' if hydrogen else 'http://renderer.test')
            current = witness(process.pid, hydrogen)
            client.send('Browser.close')
            if process.wait(timeout=5) != 0:
                raise RuntimeError('browser shutdown failed')
            if not hydrogen and any(Path(f'/proc/{pid}').exists() for pid in (initial, current)):
                raise RuntimeError('renderer survived browser shutdown')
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
