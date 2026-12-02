"""Verify a Rust-written retained download appears in the frozen browser."""
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
from cdp import Cdp


def main() -> None:
    chrome, profile, *started = sys.argv[1:]
    active = Path(profile) / 'DevToolsActivePort'
    active.unlink(missing_ok=True)
    browser = subprocess.Popen([chrome, '--headless', '--no-sandbox', '--disable-gpu', '--no-proxy-server',
        '--no-first-run', '--no-default-browser-check', '--remote-debugging-port=0', f'--user-data-dir={profile}', 'about:blank'],
        env={**os.environ, 'LD_LIBRARY_PATH': str(Path(chrome).parent / 'lib')},
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
    try:
        deadline = time.monotonic() + 30
        while not active.exists():
            if browser.poll() is not None or time.monotonic() > deadline:
                raise RuntimeError('browser did not start')
            time.sleep(.05)
        port, path = active.read_text().splitlines()[:2]
        client = Cdp(f'ws://127.0.0.1:{port}{path}')
        try:
            page = client.page()
            client.send('Page.enable', session=page)
            client.send('Page.navigate', {'url': 'chrome://downloads/'}, session=page)
            client.wait_event('Page.loadEventFired', session=page)
            expression = r'''(async () => {
                await customElements.whenDefined('downloads-manager');
                const manager = document.querySelector('downloads-manager');
                const root = manager.shadowRoot;
                return await new Promise((resolve, reject) => {
                    const timer = setTimeout(() => { observer.disconnect(); reject(new Error('download did not appear')); }, 15000);
                    const check = () => {
                        const item = root.querySelector('downloads-item');
                        if (!item || !item.data) return;
                        clearTimeout(timer); observer.disconnect();
                        const data = item.data;
                        resolve(Object.fromEntries(Object.entries(data).filter(([_, value]) =>
                            value === null || ['string', 'number', 'boolean'].includes(typeof value))));
                    };
                    const observer = new MutationObserver(check);
                    observer.observe(root, {childList: true, subtree: true, attributes: true, characterData: true});
                    check();
                });
            })()'''
            item = client.evaluate(page, expression, timeout=20)
            print(json.dumps(item, ensure_ascii=True), flush=True)
            expected = {'fileName': 'restart.bin', 'filePath': str(Path(profile) / 'downloads/restart.bin'),
                        'url': 'http://forms.test/attachment', 'percent': 6, 'state': 5}
            if started:
                expected['started'] = int(started[0])
            for key, value in expected.items():
                if item.get(key) != value:
                    raise AssertionError((key, item.get(key), value))
            client.send('Browser.close')
            if browser.wait(timeout=15) != 0:
                raise RuntimeError('browser shutdown failed')
        finally:
            client.close()
    finally:
        if browser.poll() is None:
            os.killpg(browser.pid, signal.SIGTERM)
        browser.wait(timeout=15)


class Interrupted(BaseException):
    def __init__(self, signum: int) -> None:
        self.signum = signum


def interrupt(signum: int, _frame: object) -> None:
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP, signal.SIGQUIT):
        signal.signal(sig, signal.SIG_DFL)
    raise Interrupted(signum)


if __name__ == '__main__':
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP, signal.SIGQUIT):
        signal.signal(sig, interrupt)
    try:
        main()
    except Interrupted as error:
        os.kill(os.getpid(), error.signum)
