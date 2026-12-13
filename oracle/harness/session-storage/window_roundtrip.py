"""Drive ordinary Manganese launch/restore and report persisted browser window groups."""

import json
from collections.abc import Iterator
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import os
from pathlib import Path
import signal
import sys
import threading
import time

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
from cdp import Cdp, CdpError
from restore import start
from witness_signals import run_interruptible

SEED = {10: {'A', 'B'}, 20: {'C', 'D'}}
UPDATED = {10: {'A'}, 20: {'C', 'D2', 'E'}}
SEED_VALUES = {'A': 'A-λ\udfff', 'B': 'B-λ\udfff', 'C': 'C-λ\udfff', 'D': 'C-λ\udfff'}
UPDATED_CLONE_VALUE = 'updated-D'
UPDATED_VALUES = {'A': SEED_VALUES['A'], 'C': SEED_VALUES['C'], 'D2': UPDATED_CLONE_VALUE, 'E': None}
CDP_SERVER_ERROR = -32000


class Page(BaseHTTPRequestHandler):
    def do_GET(self) -> None:
        body = b'<!doctype html><title>window restore</title>'
        self.send_response(200)
        self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, _format: str, *_args: object) -> None:
        pass


def pages(client: Cdp) -> list[dict[str, object]]:
    return [target for target in client.send('Target.getTargets')['targetInfos']
            if target['type'] == 'page']


def wait_pages(client: Cdp, origin: str, expected: set[str]) -> dict[str, str]:
    urls = {origin + '/' + path: path for path in expected}
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        current = pages(client)
        if len(current) == len(urls) and {item['url'] for item in current} == urls.keys():
            return {urls[item['url']]: item['targetId'] for item in current}
        time.sleep(.05)
    raise RuntimeError(f'expected exactly {sorted(urls)}, got {pages(client)}')


def check_windows(client: Cdp, targets: dict[str, str], expected: dict[int, set[str]]) -> dict[str, int]:
    windows: dict[str, int] = {}
    by_position: dict[int, set[str]] = {}
    for path, target in targets.items():
        info = client.send('Browser.getWindowForTarget', {'targetId': target})
        bounds = info['bounds']
        left = bounds['left']
        assert bounds == {'left': left, 'top': left, 'width': 780, 'height': 580, 'windowState': 'normal'}, bounds
        windows[path] = info['windowId']
        by_position.setdefault(left, set()).add(path)
    assert by_position == expected, (by_position, expected)
    for group in expected.values():
        assert len({windows[path] for path in group}) == 1, windows
    assert len(set(windows.values())) == len(expected), windows
    return windows


def wait_document(client: Cdp, session: str, url: str) -> str:
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        try:
            location, visibility = client.evaluate(session, '[location.href, document.visibilityState]')
            if location == url:
                return visibility
        except CdpError:
            pass
        time.sleep(.05)
    raise RuntimeError(f'Hydrogen did not commit {url}')


def attach(client: Cdp, target: str) -> str:
    return client.send('Target.attachToTarget', {'targetId': target, 'flatten': True})['sessionId']


def session_storage(client: Cdp, session: str, origin: str, method: str, **params: str) -> dict:
    storage_id = {'securityOrigin': origin, 'isLocalStorage': False}
    deadline = time.monotonic() + 20
    while True:
        try:
            return client.send('DOMStorage.' + method, {'storageId': storage_id, **params}, session=session)
        except CdpError as error:
            if error.error.get('code') != CDP_SERVER_ERROR or time.monotonic() >= deadline:
                raise
            time.sleep(.05)


def check_storage(client: Cdp, session: str, origin: str, value: str | None) -> None:
    expected = [] if value is None else [['tab', value]]
    actual = session_storage(client, session, origin, 'getDOMStorageItems')
    assert actual == {'entries': expected}, (actual, expected)


def check_history(client: Cdp, session: str, origin: str) -> None:
    history = client.send('Page.getNavigationHistory', session=session)
    assert [entry['url'] for entry in history['entries']] == [origin + '/D', origin + '/D2'], history
    assert history['currentIndex'] == 1, history


def verify_hydrogen(client: Cdp, origin: str, groups: dict[int, set[str]], selected: set[str],
                    values: dict[str, str | None]) -> None:
    targets = wait_pages(client, origin, set().union(*groups.values()))
    windows = check_windows(client, targets, groups)
    visible = set()
    for path, target in targets.items():
        session = attach(client, target)
        if wait_document(client, session, origin + '/' + path) == 'visible':
            visible.add(path)
        check_storage(client, session, origin, values[path])
        if path == 'D2':
            check_history(client, session, origin)
    assert visible == selected, (visible, selected)
    print(json.dumps({'windows': {left: sorted(group) for left, group in groups.items()},
                      'window_ids': windows, 'visible': sorted(visible)}), file=sys.stderr, flush=True)


def phase_create(client: Cdp, origin: str, clone_opener: bool = False) -> None:
    initial, = pages(client)
    for path in ('A', 'B', 'C'):
        client.send('Target.createTarget', {'url': origin + '/' + path, 'newWindow': path == 'C'})
    client.send('Target.closeTarget', {'targetId': initial['targetId']})
    targets = wait_pages(client, origin, set('ABC'))
    sessions = {}
    for path, target in targets.items():
        session = attach(client, target)
        sessions[path] = session
        session_storage(client, session, origin, 'setDOMStorageItem', key='tab', value=SEED_VALUES[path])
    if clone_opener:
        opened = client.send('Runtime.evaluate', {'userGesture': True, 'returnByValue': True,
            'expression': "window.open('/D', '_blank') !== null"}, session=sessions['C'])
        assert opened['result']['value'] is True, opened
    else:
        client.send('Target.createTarget', {'url': origin + '/D'})
    targets = wait_pages(client, origin, set('ABCD'))
    check_windows(client, targets, SEED)
    child = attach(client, targets['D'])
    if clone_opener:
        info = client.send('Target.getTargetInfo', session=child)['targetInfo']
        assert info['openerId'] == targets['C'] and info['canAccessOpener'], info
        wait_document(client, child, origin + '/D')
        assert client.evaluate(child, "sessionStorage.getItem('tab')") == SEED_VALUES['C']
    else:
        session_storage(client, child, origin, 'setDOMStorageItem', key='tab', value=SEED_VALUES['D'])


def phase_restore(client: Cdp, origin: str) -> None:
    targets = wait_pages(client, origin, set('ABCD'))
    original_windows = check_windows(client, targets, SEED)
    sessions = {path: attach(client, target) for path, target in targets.items()}
    for path, session in sessions.items():
        check_storage(client, session, origin, SEED_VALUES[path])
    extra = client.send('Target.createTarget', {'url': 'about:blank', 'newWindow': True})['targetId']
    check_windows(client, dict(targets, extra=extra), SEED | {30: {'extra'}})
    client.send('Target.closeTarget', {'targetId': extra})
    client.send('Target.activateTarget', {'targetId': targets['A']})
    client.send('Target.activateTarget', {'targetId': targets['C']})
    client.send('Target.closeTarget', {'targetId': targets['B']})
    session = sessions['D']
    client.send('Page.enable', session=session)
    client.send('Page.navigate', {'url': origin + '/D2'}, session=session)
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        if any(target['targetId'] == targets['D'] and target['url'] == origin + '/D2' for target in pages(client)):
            break
        time.sleep(.05)
    else:
        raise RuntimeError('navigation to D2 did not commit')
    client.send('Target.createTarget', {'url': origin + '/E'})
    updated = wait_pages(client, origin, {'A', 'C', 'D2', 'E'})
    assert updated['D2'] == targets['D'], updated
    saved_windows = check_windows(client, updated, UPDATED)
    assert saved_windows == {path: original_windows['A' if path == 'A' else 'C'] for path in updated}, saved_windows
    check_storage(client, session, origin, SEED_VALUES['D'])
    session_storage(client, session, origin, 'setDOMStorageItem', key='tab', value=UPDATED_CLONE_VALUE)
    check_history(client, session, origin)
    for path, target in updated.items():
        check_storage(client, session if path == 'D2' else attach(client, target), origin, UPDATED_VALUES[path])
    client.send('Target.activateTarget', {'targetId': targets['D']})


@contextmanager
def hydrogen(browser: Path, profile: Path, restore: bool) -> Iterator[Cdp]:
    process, client = start(browser, profile, restore)
    try:
        yield client
        client.send('Browser.close')
        if process.wait(timeout=20) != 0:
            raise RuntimeError('Hydrogen did not shut down cleanly')
    finally:
        client.close()
        if process.poll() is None:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait()


def main() -> None:
    if len(sys.argv) not in (1, 3):
        raise SystemExit('usage: window_roundtrip.py [BROWSER PROFILE]')
    handoff = (Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve()) if len(sys.argv) == 3 else None
    server = ThreadingHTTPServer(('127.0.0.1', 0), Page)
    thread = threading.Thread(target=server.serve_forever)
    thread.start()
    try:
        origin = f'http://127.0.0.1:{server.server_port}'
        print(server.server_port, flush=True)
        if handoff is not None:
            with hydrogen(*handoff, restore=False) as client:
                phase_create(client, origin, clone_opener=True)
                verify_hydrogen(client, origin, SEED, {'B', 'D'}, SEED_VALUES)
            print('seeded', flush=True)
            phases = ('restore',)
        else:
            phases = ('create', 'restore')
        for phase in phases:
            endpoint = sys.stdin.readline().strip()
            if not endpoint:
                raise RuntimeError(f'missing endpoint for {phase}')
            client = Cdp.connect(endpoint)
            try:
                (phase_create if phase == 'create' else phase_restore)(client, origin)
                client.send('Browser.close')
            finally:
                client.close()
            print(f'closed-{phase}', flush=True)
        if handoff is not None:
            if sys.stdin.readline().strip() != 'reopen':
                raise RuntimeError('missing clean Manganese shutdown')
            with hydrogen(*handoff, restore=True) as client:
                verify_hydrogen(client, origin, UPDATED, {'A', 'D2'}, UPDATED_VALUES)
            print('verified', flush=True)
    finally:
        server.shutdown()
        thread.join()
        server.server_close()


if __name__ == '__main__':
    run_interruptible(main)
