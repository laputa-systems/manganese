"""Compare the Rust symmetric backend with native Hydrogen on a secure loopback origin."""

from collections.abc import Iterator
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
        if self.path != '/':
            self.send_error(404)
            return
        body = b'<!doctype html><title>Web Crypto parity</title>'
        self.send_response(200)
        self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, format: str, *args: object) -> None:
        pass


@contextmanager
def origin() -> Iterator[str]:
    server = ThreadingHTTPServer(('127.0.0.1', 0), Origin)
    thread = threading.Thread(target=server.serve_forever)
    thread.start()
    try:
        yield f'http://127.0.0.1:{server.server_port}/'
    finally:
        server.shutdown()
        thread.join()
        server.server_close()


def frozen(browser: Path, profile: Path, url: str, fixture: str = "fixture.js") -> object:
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
            active_port = profile / 'DevToolsActivePort'
            deadline = time.monotonic() + 20
            ports: list[str] = []
            while not ports:
                if process.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError('Hydrogen did not publish its DevTools port')
                if active_port.is_file():
                    ports = active_port.read_text().splitlines()
                if not ports:
                    time.sleep(0.02)
            port = int(ports[0])
            client = Cdp.connect_when_ready(f'http://127.0.0.1:{port}', deadline_seconds=5)
            session = client.page()
            client.send('Page.enable', session=session)
            nav = client.send('Page.navigate', {'url': url}, session=session)
            if 'errorText' in nav:
                raise RuntimeError(f'loopback navigation failed: {nav}')
            client.wait_event('Page.loadEventFired', session=session, timeout=10)
            return client.evaluate(session, (Path(__file__).parent / fixture).read_text(), timeout=10)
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
                        process.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        process.wait()


def main() -> None:
    browser = Path(os.environ['MANGANESE_FROZEN_CHROME']).resolve(strict=True)
    scratch = ROOT / '.work' / 'tmp'
    scratch.mkdir(parents=True, exist_ok=True)
    env = {**os.environ, 'TMPDIR': str(scratch), 'RUSTC_WRAPPER': 'kache'}
    rust = subprocess.run(['cargo', 'run', '--quiet', '--locked', '--offline', '--target', 'x86_64-unknown-linux-musl',
                           '-p', 'web-crypto', '--example', 'parity'], cwd=ROOT, env=env, check=True,
                          capture_output=True, text=True)
    expected = dict(line.split('=', 1) for line in rust.stdout.splitlines())
    with tempfile.TemporaryDirectory(prefix='web-crypto-', dir=scratch) as profile, origin() as url:
        actual = frozen(browser, Path(profile), url)
    if actual != expected:
        raise AssertionError(f'Hydrogen: {actual!r}\nRust: {expected!r}')
    print(f'matched {len(expected)} Web Crypto observations on Hydrogen and Rust')
    rust = subprocess.run(['cargo', 'run', '--quiet', '--locked', '--offline', '--target', 'x86_64-unknown-linux-musl',
                           '-p', 'web-crypto', '--example', 'jwk_parity'], cwd=ROOT, env=env, check=True,
                          capture_output=True, text=True)
    expected = dict(line.split('=', 1) for line in rust.stdout.splitlines())
    with tempfile.TemporaryDirectory(prefix='web-crypto-jwk-', dir=scratch) as profile, origin() as url:
        actual = frozen(browser, Path(profile), url, 'jwk.js')
    if actual != expected:
        raise AssertionError(f'Hydrogen: {actual!r}\nRust: {expected!r}')
    print(f'matched {len(expected)} symmetric JWK observations on Hydrogen and Rust')
    rust = subprocess.run(['cargo', 'run', '--quiet', '--locked', '--offline', '--target', 'x86_64-unknown-linux-musl',
                           '-p', 'web-crypto', '--example', 'generate_parity'], cwd=ROOT, env=env, check=True,
                          capture_output=True, text=True)
    expected = dict(line.split('=', 1) for line in rust.stdout.splitlines())
    with tempfile.TemporaryDirectory(prefix='web-crypto-generate-', dir=scratch) as profile, origin() as url:
        actual = frozen(browser, Path(profile), url, 'generate.js')
    if actual != expected:
        raise AssertionError(f'Hydrogen: {actual!r}\nRust: {expected!r}')
    print(f'matched {len(expected)} generation and random-value observations on Hydrogen and Rust')
    rust = subprocess.run(['cargo', 'run', '--quiet', '--locked', '--offline', '--target', 'x86_64-unknown-linux-musl',
                           '-p', 'web-crypto', '--example', 'hmac_import_length_parity'], cwd=ROOT, env=env, check=True,
                          capture_output=True, text=True)
    expected = dict(line.split('=', 1) for line in rust.stdout.splitlines())
    with tempfile.TemporaryDirectory(prefix='web-crypto-hmac-length-', dir=scratch) as profile, origin() as url:
        actual = frozen(browser, Path(profile), url, 'hmac-import-length.js')
    if actual != expected:
        raise AssertionError(f'Hydrogen: {actual!r}\nRust: {expected!r}')
    print(f'matched {len(expected)} HMAC import-length observations on Hydrogen and Rust')
    rust = subprocess.run(['cargo', 'run', '--quiet', '--locked', '--offline', '--target', 'x86_64-unknown-linux-musl',
                           '-p', 'web-crypto', '--example', 'aes_cbc_parity'], cwd=ROOT, env=env, check=True,
                          capture_output=True, text=True)
    expected = dict(line.split('=', 1) for line in rust.stdout.splitlines())
    with tempfile.TemporaryDirectory(prefix='web-crypto-cbc-', dir=scratch) as profile, origin() as url:
        actual = frozen(browser, Path(profile), url, 'aes-cbc.js')
    if actual != expected:
        raise AssertionError(f'Hydrogen: {actual!r}\nRust: {expected!r}')
    print(f'matched {len(expected)} AES-CBC observations on Hydrogen and Rust')
    rust = subprocess.run(['cargo', 'run', '--quiet', '--locked', '--offline', '--target', 'x86_64-unknown-linux-musl',
                           '-p', 'web-crypto', '--example', 'pbkdf2_parity'], cwd=ROOT, env=env, check=True,
                          capture_output=True, text=True)
    expected = dict(line.split('=', 1) for line in rust.stdout.splitlines())
    with tempfile.TemporaryDirectory(prefix='web-crypto-pbkdf2-', dir=scratch) as profile, origin() as url:
        actual = frozen(browser, Path(profile), url, 'pbkdf2.js')
    native_only = {key: actual.pop(key) for key in ('SHA-1-1', 'SHA-1-2', 'SHA-1-4096', 'export')}
    if native_only != {'SHA-1-1': '0c60c80f961f0e71f3a9b524af6012062fe037a6e0f0eb94fe8fc46bdc637164',
                       'SHA-1-2': 'ea6c014dc72d6f8ccd1ed92ace1d41f0d8de8957cae93136266537a8d7bf4b76',
                       'SHA-1-4096': '4b007901b765489abead49d926f721d065a429c12e463f6c4cd79401085b03db',
                       'export': 'NotSupportedError'}:
        raise AssertionError(f'unexpected native-only PBKDF2 observations: {native_only!r}')
    if actual != expected:
        raise AssertionError(f'Hydrogen: {actual!r}\nRust: {expected!r}')
    print(f'matched {len(expected)} PBKDF2 observations; SHA-1 and export remain native-only')


if __name__ == '__main__':
    main()
