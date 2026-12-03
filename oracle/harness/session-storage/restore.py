"""Observe session storage across pinned browser shutdown and startup."""

import argparse
import json
import os
from pathlib import Path
import signal
import shutil
import subprocess
import sys
import tempfile
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import Thread

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
from cdp import Cdp
from witness_signals import run_interruptible


class Page(BaseHTTPRequestHandler):
    def do_GET(self) -> None:
        body = b'<!doctype html><title>session restore</title>'
        self.send_response(200)
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, _format: str, *_args: object) -> None:
        pass


def start(browser: Path, profile: Path, restore: bool) -> tuple[subprocess.Popen[bytes], Cdp]:
    active = profile / 'DevToolsActivePort'
    active.unlink(missing_ok=True)
    env = os.environ.copy()
    env['LD_LIBRARY_PATH'] = str(browser.parent / 'lib')
    args = [str(browser), '--headless', '--no-sandbox', '--disable-gpu', '--no-proxy-server',
            '--remote-debugging-port=0', f'--user-data-dir={profile}']
    if restore:
        args.append('--restore-last-session')
    else:
        args.append('about:blank')
    child = subprocess.Popen(args, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
    try:
        deadline = time.monotonic() + 30
        while True:
            try:
                address = active.read_text().splitlines()
            except FileNotFoundError:
                address = []
            if len(address) == 2 and address[0].isdigit() and address[1].startswith('/devtools/browser/'):
                return child, Cdp(f'ws://127.0.0.1:{address[0]}{address[1]}')
            if child.poll() is not None or time.monotonic() >= deadline:
                raise RuntimeError('browser did not start')
            time.sleep(.05)
    except BaseException:
        if child.poll() is None:
            os.killpg(child.pid, signal.SIGKILL)
        child.wait()
        raise


def observe(browser: Path, profile: Path, mode: str, origin: str, capture: Path | None) -> dict:
    process, client = start(browser, profile, False)
    try:
        page = client.page(origin + '/')
        deadline = time.monotonic() + 15
        while client.evaluate(page, 'location.origin') != origin:
            if time.monotonic() >= deadline:
                raise RuntimeError('the initial page did not load')
            time.sleep(.05)
        value = client.evaluate(page, "sessionStorage.setItem('name', 'value'); sessionStorage.getItem('name')")
        assert value == 'value'
        child_target = client.send('Target.createTarget', {'url': 'about:blank'}, session=page)['targetId']
        child = client.send('Target.attachToTarget', {'targetId': child_target, 'flatten': True})['sessionId']
        client.send('Page.enable', session=child)
        client.send('Page.navigate', {'url': origin + '/'}, session=child)
        client.wait_event('Page.loadEventFired', session=child)
        child_value = client.evaluate(child, "sessionStorage.getItem('name')")
        child_info = client.send('Target.getTargetInfo', {'targetId': child_target})['targetInfo']
        print(json.dumps({'mode': mode, 'created_child_value': child_value, 'opener': child_info.get('openerId')}), flush=True)
        assert child_value is None and child_info.get('openerId') is None
        client.send('Target.closeTarget', {'targetId': child_target})
        if mode == 'clean':
            popup_reply = client.send('Runtime.evaluate', {'userGesture': True, 'returnByValue': True, 'expression': """(() => {
                const child = window.open('about:blank');
                const before = child.sessionStorage.getItem('name');
                child.sessionStorage.setItem('name', 'child');
                const parent = sessionStorage.getItem('name');
                child.close();
                return {before, parent};
            })()"""}, session=page)
            popup = popup_reply['result'].get('value')
            print(json.dumps({'mode': mode, 'popup': popup}), flush=True)
            assert popup == {'before': 'value', 'parent': 'value'}
        if mode == 'history':
            client.send('Page.enable', session=page)
            client.send('Page.navigate', {'url': origin + '/second'}, session=page)
            client.wait_event('Page.loadEventFired', session=page)
        if mode == 'windows':
            result = client.send('Runtime.evaluate', {'userGesture': True, 'returnByValue': True,
                'expression': "window.open('/', '_blank', 'popup,width=400,height=300') !== null"}, session=page)
            assert result['result']['value'] is True
            deadline = time.monotonic() + 15
            while len([item for item in client.send('Target.getTargets')['targetInfos'] if item['type'] == 'page' and item['url'].startswith(origin)]) < 2:
                if time.monotonic() >= deadline:
                    raise RuntimeError('the popup did not load')
                time.sleep(.05)
        if mode == 'abrupt-flushed':
            deadline = time.monotonic() + 30
            while time.monotonic() < deadline:
                if any(path.stat().st_size > 8 for path in (profile / 'Default/Sessions').glob('Session_*')):
                    break
                time.sleep(.05)
            else:
                raise RuntimeError('session log was not persisted')
        if mode in ('clean', 'history', 'windows'):
            client.send('Browser.close')
            exit_code = process.wait(timeout=15)
            assert exit_code == 0
        else:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait(timeout=15)
    finally:
        client.close()
        if process.poll() is None:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait()
    if capture is not None:
        shutil.copytree(profile, capture / mode)
    files = sorted(str(path.relative_to(profile)) for path in profile.rglob('*') if path.is_file() and ('Session' in str(path.relative_to(profile))))
    process, client = start(browser, profile, True)
    try:
        deadline = time.monotonic() + 15
        pages = []
        while time.monotonic() < deadline:
            pages = [item for item in client.send('Target.getTargets')['targetInfos'] if item['type'] == 'page' and item['url'].startswith(origin)]
            if pages:
                break
            time.sleep(.1)
        values = []
        for page in pages:
            session = client.send('Target.attachToTarget', {'targetId': page['targetId'], 'flatten': True})['sessionId']
            values.append(client.evaluate(session, "sessionStorage.getItem('name')"))
        client.send('Browser.close')
        process.wait(timeout=15)
        if mode == 'clean':
            assert values == ['value'], values
        return {'mode': mode, 'origin': origin, 'files': files, 'restored_values': values}
    finally:
        client.close()
        if process.poll() is None:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait()


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('browser', type=Path)
    parser.add_argument('modes', nargs='*', choices=('clean', 'history', 'windows', 'abrupt', 'abrupt-flushed'))
    parser.add_argument('--capture', type=Path)
    args = parser.parse_args()
    browser = args.browser.resolve()
    (ROOT / '.work/tmp').mkdir(parents=True, exist_ok=True)
    server = ThreadingHTTPServer(('127.0.0.1', 0), Page)
    thread = Thread(target=server.serve_forever)
    thread.start()
    try:
        origin = f'http://127.0.0.1:{server.server_port}'
        with tempfile.TemporaryDirectory(dir=ROOT / '.work/tmp') as directory:
            for mode in (args.modes or ['clean', 'abrupt', 'abrupt-flushed']):
                profile = Path(directory) / mode
                profile.mkdir()
                print(json.dumps(observe(browser, profile, mode, origin, args.capture)), flush=True)
    finally:
        server.shutdown()
        thread.join()
        server.server_close()


if __name__ == '__main__':
    run_interruptible(main)
