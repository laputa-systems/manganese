"""Exercise first-party Local Storage through the pinned browser."""
import base64
import os
from pathlib import Path
import signal
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
from cdp import Cdp

class Interrupted(BaseException):
    def __init__(self, signum: int) -> None:
        self.signum = signum


def interrupt(signum: int, _frame: object) -> None:
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP, signal.SIGQUIT):
        signal.signal(sig, signal.SIG_DFL)
    raise Interrupted(signum)


def main() -> None:
    chrome, profile, mode = sys.argv[1:]
    (Path(profile) / 'DevToolsActivePort').unlink(missing_ok=True)
    browser = subprocess.Popen([chrome, '--headless', '--no-sandbox', '--disable-gpu', '--no-proxy-server',
                                '--remote-debugging-port=0', f'--user-data-dir={profile}', 'about:blank'],
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
    try:
        active = Path(profile) / 'DevToolsActivePort'
        deadline = time.monotonic() + 30
        while not active.exists():
            if browser.poll() is not None or time.monotonic() > deadline:
                raise RuntimeError('browser did not start')
            time.sleep(.05)
        port, path = active.read_text().splitlines()[:2]
        client = Cdp(f'ws://127.0.0.1:{port}{path}')
        try:
            for host in (('profile.test', 'second.test') if mode == 'write' else ('profile.test', 'second.test', 'third.test')):
                page = client.page()
                client.send('Page.enable', session=page)
                client.send('Fetch.enable', {'patterns': [{'urlPattern': f'https://{host}/*'}]}, session=page)
                client.evaluate(page, f"location.href='https://{host}/'; 'navigating'")
                event = client.wait_event('Fetch.requestPaused', session=page)
                client.send('Fetch.fulfillRequest', {'requestId': event['requestId'], 'responseCode': 200,
                    'responseHeaders': [{'name': 'Content-Type', 'value': 'text/html'}],
                    'body': base64.b64encode(b'<!doctype html><title>storage</title>').decode()}, session=page)
                client.send('Fetch.disable', session=page)
                client.wait_event('Page.loadEventFired', session=page)
                origin = client.evaluate(page, 'location.origin')
                if origin != f'https://{host}':
                    raise AssertionError((host, origin))
                if mode == 'write':
                    expression = r"localStorage.setItem('shared', location.hostname); localStorage.setItem('\ud800\u03bb', '\udfff\u00e9'); 'ok'"
                elif mode in ('read', 'cleared'):
                    expression = r"JSON.stringify([localStorage.getItem('shared'), localStorage.getItem('\ud800\u03bb'), localStorage.getItem('new'), localStorage.length])"
                else:
                    raise ValueError(mode)
                result = client.evaluate(page, expression)
                if mode in ('read', 'cleared'):
                    expected = {'profile.test': '["rust-profile.test","\\udfffé","added",3]', 'second.test': '["second.test",null,null,1]', 'third.test': '["created",null,null,1]'}[host]
                    if mode == 'cleared' and host == 'profile.test':
                        expected = '[null,null,null,0]'
                    if result != expected:
                        raise AssertionError((host, result, expected))
            client.send('Browser.close')
            if browser.wait(timeout=15) != 0:
                raise RuntimeError('browser did not close cleanly')
        finally:
            client.close()
    finally:
        if browser.poll() is None:
            os.killpg(browser.pid, signal.SIGTERM)
        browser.wait(timeout=15)


if __name__ == '__main__':
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP, signal.SIGQUIT):
        signal.signal(sig, interrupt)
    try:
        main()
    except Interrupted as error:
        os.kill(os.getpid(), error.signum)
