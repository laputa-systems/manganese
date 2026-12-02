"""Check a Rust-written canceled History row through the frozen downloads page."""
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
from witness_signals import run_interruptible


def main() -> None:
    chrome, profile, target = sys.argv[1:]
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
                const root = document.querySelector('downloads-manager').shadowRoot;
                return await new Promise((resolve, reject) => {
                    const timer = setTimeout(() => { observer.disconnect(); reject(new Error('download did not appear')); }, 15000);
                    const check = () => {
                        const item = root.querySelector('downloads-item');
                        const details = item?.shadowRoot;
                        const tag = details?.querySelector('#tag');
                        const resume = details?.querySelector('#pause-or-resume');
                        const retry = details?.querySelector('#retry');
                        if (!item?.data || !tag || !resume || !retry) return;
                        clearTimeout(timer); observer.disconnect();
                        resolve({state: item.data.state, fileName: item.data.fileName, filePath: item.data.filePath,
                            label: tag.textContent.trim(), resumeHidden: resume.hidden, retryHidden: retry.hidden});
                    };
                    const observer = new MutationObserver(check);
                    observer.observe(root, {childList: true, subtree: true, attributes: true, characterData: true});
                    check();
                });
            })()'''
            item = client.evaluate(page, expression, timeout=20)
            expected = {'state': 1, 'fileName': 'restart.bin', 'filePath': target, 'label': 'Canceled', 'resumeHidden': True, 'retryHidden': False}
            if item != expected:
                raise AssertionError((item, expected))
            print(json.dumps(item), flush=True)
            client.send('Browser.close')
            if browser.wait(timeout=15) != 0:
                raise RuntimeError('browser shutdown failed')
        finally:
            client.close()
    finally:
        if browser.poll() is None:
            os.killpg(browser.pid, signal.SIGTERM)
        browser.wait(timeout=15)


if __name__ == '__main__':
    run_interruptible(main)
