"""Check pinned Hydrogen local-storage enumeration across mutations and restarts."""

from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import os
import subprocess
import sys
import tempfile
import threading
import time

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle' / 'launch'))
from cdp import Cdp


class Origin(BaseHTTPRequestHandler):
    def do_GET(self) -> None:
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b'<!doctype html><title>Storage enumeration</title>')

    def log_message(self, format: str, *args: object) -> None:
        pass


@contextmanager
def origin():
    server = ThreadingHTTPServer(('127.0.0.1', 0), Origin)
    thread = threading.Thread(target=server.serve_forever)
    thread.start()
    try:
        yield f'http://127.0.0.1:{server.server_port}/'
    finally:
        server.shutdown()
        thread.join()
        server.server_close()


EXPECTED = {
    'initial': ['z', 'a', 'b'],
    'remove_z': ['a', 'b'],
    'reinsert_z': ['z', 'a', 'b'],
    'unicode': ['b', '\U0001f600', '', 'a', '\ud800', '\xe9', 'z', '\udc00', '\u0100'],
    'reopened': ['\u0100', '\U0001f600', '', 'a', '\ud800', '\xe9', 'z', '\udc00', 'b'],
    'grown': ['key-2', 'key-28', 'key-9', 'key-10', 'key-6', 'key-11', 'key-30', 'key-17', 'key-16', 'key-23', 'key-8', 'key-19', 'key-22', 'key-12', 'key-7', 'key-5', 'key-20', 'key-0', 'key-24', 'key-26', 'key-4', 'key-18', 'key-25', 'key-3', 'key-21', 'key-14', 'key-15', 'key-1', 'key-27', 'key-31', 'key-13', 'key-29'],
    'shrunk': ['key-28', 'key-30', 'key-27', 'key-31', 'key-29'],
    'regrown': ['key-28', 'key-2', 'key-12', 'key-9', 'key-10', 'key-7', 'key-5', 'key-6', 'key-0', 'key-11', 'key-4', 'key-18', 'key-30', 'key-3', 'key-17', 'key-14', 'key-15', 'key-16', 'key-1', 'key-27', 'key-31', 'key-29', 'key-8', 'key-13', 'key-19'],
    'lengths': ['x' * i for i in [7, 39, 56, 74, 61, 69, 24, 48, 70, 87, 20, 38, 44, 93, 36, 30, 59, 65, 57, 96, 42, 63, 12, 19, 92, 0, 11, 9, 31, 58, 8, 17, 14, 6, 97, 13, 86, 53, 35, 4, 25, 26, 83, 50, 21, 2, 52, 67, 55, 49, 64, 80, 3, 76, 51, 23, 82, 71, 79, 88, 10, 46, 28, 40, 72, 43, 94, 89, 90, 29, 98, 16, 5, 45, 77, 78, 75, 60, 66, 47, 27, 95, 81, 73, 15, 54, 1, 34, 18, 37, 84, 22, 33, 62, 41, 91, 32, 85, 68]],
    'reinsert_e': ['\u0100', '\U0001f600', '', 'a', '\ud800', '\xe9', 'z', '\udc00', 'b'],
}


def run(browser: Path, profile: Path, url: str, populate: bool, stress: bool = False) -> None:
    portfile = profile / 'DevToolsActivePort'
    portfile.unlink(missing_ok=True)
    args = [str(browser), '--headless=new', '--disable-gpu', '--in-process-gpu', '--no-sandbox',
            '--no-first-run', '--no-default-browser-check', '--disable-background-networking',
            '--disable-component-update', '--disable-sync', '--disable-default-apps', '--disable-extensions',
            '--no-pings', '--metrics-recording-only', '--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1',
            '--proxy-server=socks5://127.0.0.1:9', '--remote-debugging-port=0',
            f'--user-data-dir={profile}', 'about:blank']
    env = {**os.environ, 'LD_LIBRARY_PATH': str(browser.parent / 'lib')}
    with subprocess.Popen(args, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=env) as process:
        client = None
        try:
            deadline = time.monotonic() + 20
            while not portfile.is_file():
                if process.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError('Hydrogen did not publish its DevTools port')
                time.sleep(0.02)
            port = portfile.read_text().splitlines()[0]
            client = Cdp.connect_when_ready(f'http://127.0.0.1:{port}', deadline_seconds=5)
            session = client.page()
            client.send('Page.enable', session=session)
            client.send('Page.navigate', {'url': url}, session=session)
            client.wait_event('Page.loadEventFired', session=session, timeout=10)
            storage_id = {'securityOrigin': url.rstrip('/'), 'isLocalStorage': True}

            def check(label: str) -> None:
                result = client.send('DOMStorage.getDOMStorageItems', {'storageId': storage_id}, session=session)
                actual = [entry[0] for entry in result['entries']]
                if actual != EXPECTED[label]:
                    raise AssertionError(f'{label}: {actual!a} != {EXPECTED[label]!a}')

            if populate:
                client.evaluate(session, "localStorage.clear(); for (const k of ['b','z','a']) localStorage.setItem(k,k)")
                check('initial')
                client.evaluate(session, "localStorage.removeItem('z')")
                check('remove_z')
                client.evaluate(session, "localStorage.setItem('z','z')")
                check('reinsert_z')
                client.evaluate(session, "localStorage.clear(); for (const k of ['b','z','a','é','Ā','😀','\\ud800','\\udc00','']) localStorage.setItem(k,k)")
                check('unicode')
            else:
                check('reopened')
                client.evaluate(session, "localStorage.removeItem('é');localStorage.setItem('é','é')")
                check('reinsert_e')
                if stress:
                    client.evaluate(session, "localStorage.clear(); for(let i=0;i<32;i++) localStorage.setItem('key-'+i,'v')")
                    check('grown')
                    client.evaluate(session, "for(let i=0;i<27;i++) localStorage.removeItem('key-'+i)")
                    check('shrunk')
                    client.evaluate(session, "for(let i=0;i<20;i++) localStorage.setItem('key-'+i,'v')")
                    check('regrown')
                    client.evaluate(session, "localStorage.clear(); for(let i=0;i<99;i++) localStorage.setItem('x'.repeat(i),'v')")
                    check('lengths')
        finally:
            try:
                if client is not None:
                    try:
                        client.send('Browser.close', timeout=3)
                    finally:
                        client.close()
            finally:
                if process.poll() is None:
                    try:
                        process.wait(timeout=10)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        process.wait()


def main() -> None:
    browser = Path(os.environ['MANGANESE_FROZEN_CHROME']).resolve(strict=True)
    scratch = ROOT / '.work' / 'tmp'
    scratch.mkdir(parents=True, exist_ok=True)
    with origin() as url:
        for _ in range(3):
            with tempfile.TemporaryDirectory(prefix='local-storage-order-', dir=scratch) as directory:
                profile = Path(directory)
                run(browser, profile, url, True)
                run(browser, profile, url, False)
                run(browser, profile, url, False, stress=True)
    print('matched ordered storage observations in three profiles and nine browser starts')


if __name__ == '__main__':
    main()
