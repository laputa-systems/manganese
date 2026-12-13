"""Exercise DOMStorage against two loopback origins on a CDP endpoint."""

import argparse
import contextlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
from collections.abc import Callable, Sequence
import signal
import subprocess
import sys
import tempfile
import threading
import time

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
from cdp import Cdp, CdpError
from witness_signals import run_interruptible


class Page(BaseHTTPRequestHandler):
    def do_GET(self) -> None:
        body = b'<!doctype html><title>DOM storage witness</title>'
        self.send_response(200)
        self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, _format: str, *_args: object) -> None:
        pass


def exercise(client: Cdp, origins: list[str], local_only: bool = False, candidate: bool = False) -> None:
    sessions = []
    for origin in [*origins, origins[0]]:
        page = client.page()
        if candidate:
            client.send('Network.enable', session=page)
            navigation = client.send('Page.navigate', {'url': origin + '/'}, session=page)
            loaded = client.wait_event('Network.loadingFinished', session=page)
            assert loaded['requestId'] == navigation['loaderId']
            frame = navigation['frameId']
        else:
            client.send('Page.enable', session=page)
            client.send('Page.navigate', {'url': origin + '/'}, session=page)
            client.wait_event('Page.loadEventFired', session=page)
            assert client.evaluate(page, 'location.origin') == origin
            tree = client.send('Page.getFrameTree', session=page)
            frame = tree['frameTree']['frame']['id']
        assert client.send('Storage.getStorageKeyForFrame', {'frameId': frame}, session=page) == {'storageKey': origin + '/'}
        sessions.append(page)
    a, b, c = sessions
    names = {a: 'a', b: 'b', c: 'c'}
    for page in sessions:
        assert client.send('DOMStorage.enable', session=page) == {}
    assert client.send('DOMStorage.enable', session=a) == {}
    client.events.clear()

    def event(method: str, origin: str, **fields: object) -> tuple[str, dict]:
        return ('DOMStorage.' + method, {'storageId': {'securityOrigin': origin, 'storageKey': origin + '/', 'isLocalStorage': True}, **fields})

    def check_events(expected: list[tuple[str, str, dict]]) -> None:
        for page, method, params in expected:
            actual = client.wait_event(method, session=page, timeout=10)
            assert actual == params, (names[page], method, actual, params)
        for page in sessions:
            if candidate:
                client.send('Target.getTargetInfo', session=page)
            else:
                assert client.evaluate(page, '0') == 0
        unexpected = [item for item in client.events if str(item.get('method', '')).startswith('DOMStorage.')]
        assert not unexpected, unexpected
        client.events.clear()

    def call(label: str, method: str, params: dict, result: dict, expected: Sequence[tuple[str, str, dict]] = (), page: str = a) -> None:
        try:
            actual = client.send('DOMStorage.' + method, params, session=page)
        except CdpError as error:
            actual = {'error': error.error}
        assert actual == result, (label, actual, result)
        before_reply = [names[item['sessionId']] for item in client.events if str(item.get('method', '')).startswith('DOMStorage.')]
        if params.get('storageId', {}).get('isLocalStorage') is True and expected:
            assert names[page] not in before_reply, (label, before_reply)
        check_events(expected)
        print(json.dumps({'case': label, 'result': actual, 'before_reply': before_reply, 'events_checked': [
            {'target': names[target], 'method': name, 'params': payload} for target, name, payload in expected]}, ensure_ascii=True), flush=True)

    def both(method: str, **fields: object) -> list[tuple[str, str, dict]]:
        name, params = event(method, origins[0], **fields)
        return [(a, name, params), (c, name, params)]

    aid = {'securityOrigin': origins[0], 'isLocalStorage': True}
    bid = {'securityOrigin': origins[1], 'isLocalStorage': True}
    key = {'storageKey': origins[0] + '/', 'isLocalStorage': True}
    session_id = {'securityOrigin': origins[0], 'isLocalStorage': False}
    missing = {'error': {'code': -32000, 'message': 'Frame not found for the given storage id'}}
    call('initial', 'getDOMStorageItems', {'storageId': aid}, {'entries': []})
    call('set-a', 'setDOMStorageItem', {'storageId': aid, 'key': 'key', 'value': 'one'}, {}, both('domStorageItemAdded', key='key', newValue='one'))
    call('update-a', 'setDOMStorageItem', {'storageId': aid, 'key': 'key', 'value': 'two'}, {}, both('domStorageItemUpdated', key='key', oldValue='one', newValue='two'))
    call('same-a', 'setDOMStorageItem', {'storageId': aid, 'key': 'key', 'value': 'two'}, {})
    call('get-key', 'getDOMStorageItems', {'storageId': key}, {'entries': [['key', 'two']]})
    call('get-same-origin-target', 'getDOMStorageItems', {'storageId': aid}, {'entries': [['key', 'two']]}, page=c)
    call('get-other-origin', 'getDOMStorageItems', {'storageId': bid}, missing)
    call('set-other-origin', 'setDOMStorageItem', {'storageId': bid, 'key': 'b', 'value': 'other'}, missing)
    name, params = event('domStorageItemAdded', origins[1], key='b', newValue='other')
    call('set-b', 'setDOMStorageItem', {'storageId': bid, 'key': 'b', 'value': 'other'}, {}, [(b, name, params)], b)
    call('get-b', 'getDOMStorageItems', {'storageId': bid}, {'entries': [['b', 'other']]}, page=b)
    name, params = event('domStorageItemAdded', origins[1], key='z', newValue='last')
    call('set-b-z', 'setDOMStorageItem', {'storageId': bid, 'key': 'z', 'value': 'last'}, {}, [(b, name, params)], b)
    name, params = event('domStorageItemAdded', origins[1], key='a', newValue='first')
    call('set-b-a', 'setDOMStorageItem', {'storageId': bid, 'key': 'a', 'value': 'first'}, {}, [(b, name, params)], b)
    items = client.send('DOMStorage.getDOMStorageItems', {'storageId': bid}, session=b)['entries']
    assert items == [['z', 'last'], ['a', 'first'], ['b', 'other']], items
    check_events([])
    print(json.dumps({'case': 'multiple-items', 'entries': items}), flush=True)
    call('remove-a', 'removeDOMStorageItem', {'storageId': aid, 'key': 'key'}, {}, both('domStorageItemRemoved', key='key'))
    call('remove-missing', 'removeDOMStorageItem', {'storageId': aid, 'key': 'key'}, {})
    call('clear-empty', 'clear', {'storageId': aid}, {})
    call('set-again', 'setDOMStorageItem', {'storageId': aid, 'key': 'x', 'value': 'y'}, {}, both('domStorageItemAdded', key='x', newValue='y'))
    call('clear-a', 'clear', {'storageId': aid}, {}, both('domStorageItemsCleared'))
    call('cdp-surrogate', 'setDOMStorageItem', {'storageId': aid, 'key': '\ud801', 'value': '\udffe'}, {}, both('domStorageItemAdded', key='\ud801', newValue='\udffe'))
    call('cdp-surrogate-get', 'getDOMStorageItems', {'storageId': aid}, {'entries': [['\ud801', '\udffe']]})
    call('cdp-surrogate-remove', 'removeDOMStorageItem', {'storageId': aid, 'key': '\ud801'}, {}, both('domStorageItemRemoved', key='\ud801'))
    if candidate:
        client.send('DOMStorage.setDOMStorageItem', {'storageId': aid, 'key': '\ud800', 'value': '\udfff'}, session=a)
    else:
        assert client.evaluate(a, r"localStorage.setItem('\ud800', '\udfff'); 'done'") == 'done'
    check_events(both('domStorageItemAdded', key='\ud800', newValue='\udfff'))
    call('utf16-read', 'getDOMStorageItems', {'storageId': key}, {'entries': [['\ud800', '\udfff']]})
    for label, storage_id in [('malformed-origin', {'securityOrigin': 'not an origin', 'isLocalStorage': True}),
                              ('unavailable-origin', {'securityOrigin': 'http://127.0.0.1:1', 'isLocalStorage': True}),
                              ('malformed-key', {'storageKey': 'broken', 'isLocalStorage': True}),
                              ('origin-slash', {'securityOrigin': origins[0] + '/', 'isLocalStorage': True}),
                              ('malformed-key-precedence', {'securityOrigin': origins[0], 'storageKey': 'broken', 'isLocalStorage': True}),
                              ('neither', {'isLocalStorage': True})]:
        call(label, 'getDOMStorageItems', {'storageId': storage_id}, missing)
    call('key-precedence', 'getDOMStorageItems', {'storageId': {'securityOrigin': origins[1], **key}}, {'entries': [['\ud800', '\udfff']]})
    if not local_only:
        call('session-empty', 'getDOMStorageItems', {'storageId': session_id}, {'entries': []})
        session_event = {'storageId': {'securityOrigin': origins[0], 'storageKey': origins[0] + '/', 'isLocalStorage': False}, 'key': 'session', 'newValue': 'only'}
        call('session-set', 'setDOMStorageItem', {'storageId': session_id, 'key': 'session', 'value': 'only'}, {}, [(a, 'DOMStorage.domStorageItemAdded', session_event)])
        call('session-isolated', 'getDOMStorageItems', {'storageId': session_id}, {'entries': []}, page=c)
        call('local-unaffected', 'getDOMStorageItems', {'storageId': aid}, {'entries': [['\ud800', '\udfff']]})
        session_event = lambda method, **fields: [(a, 'DOMStorage.' + method, {'storageId': {'securityOrigin': origins[0], 'storageKey': origins[0] + '/', 'isLocalStorage': False}, **fields})]
        call('session-utf16', 'setDOMStorageItem', {'storageId': session_id, 'key': '\ud801', 'value': '\udffe'}, {}, session_event('domStorageItemAdded', key='\ud801', newValue='\udffe'))
        call('session-utf16-get', 'getDOMStorageItems', {'storageId': session_id}, {'entries': [['\ud801', '\udffe'], ['session', 'only']]})
        call('session-remove', 'removeDOMStorageItem', {'storageId': session_id, 'key': '\ud801'}, {}, session_event('domStorageItemRemoved', key='\ud801'))
        call('session-clear', 'clear', {'storageId': session_id}, {}, session_event('domStorageItemsCleared'))
        call('session-cleared', 'getDOMStorageItems', {'storageId': session_id}, {'entries': []})
        call('session-retain-set', 'setDOMStorageItem', {'storageId': session_id, 'key': 'retained', 'value': 'yes'}, {}, session_event('domStorageItemAdded', key='retained', newValue='yes'))
        if candidate:
            client.send('Page.navigate', {'url': origins[1] + '/'}, session=a)
            client.wait_event('Network.loadingFinished', session=a)
        else:
            client.send('Page.navigate', {'url': origins[1] + '/'}, session=a)
            client.wait_event('Page.loadEventFired', session=a)
        call('session-other-origin', 'getDOMStorageItems', {'storageId': {'securityOrigin': origins[1], 'isLocalStorage': False}}, {'entries': []})
        if candidate:
            client.send('Page.navigate', {'url': origins[0] + '/'}, session=a)
            client.wait_event('Network.loadingFinished', session=a)
        else:
            client.send('Page.navigate', {'url': origins[0] + '/'}, session=a)
            client.wait_event('Page.loadEventFired', session=a)
        call('session-retained', 'getDOMStorageItems', {'storageId': session_id}, {'entries': [['retained', 'yes']]})
    try:
        client.send('DOMStorage.getDOMStorageItems', {'storageId': {'securityOrigin': origins[0]}}, session=a)
        raise AssertionError('missing isLocalStorage was accepted')
    except CdpError as error:
        assert error.error['code'] == -32602 and error.error['message'] == 'Invalid parameters'
        assert error.error['data'].startswith('Failed to deserialize params.storageId.isLocalStorage - BINDINGS: mandatory field missing at position ')
    check_events([])
    call('disable-a', 'disable', {}, {})
    call('disable-a-again', 'disable', {}, {})
    name, params = event('domStorageItemAdded', origins[0], key='after', newValue='off')
    call('after-disable', 'setDOMStorageItem', {'storageId': aid, 'key': 'after', 'value': 'off'}, {}, [(c, name, params)])
    call('enable-a', 'enable', {}, {})
    call('after-enable', 'removeDOMStorageItem', {'storageId': aid, 'key': 'after'}, {}, both('domStorageItemRemoved', key='after'))
    if not local_only:
        replacement_id = client.send('Target.createTarget', {'url': 'about:blank'}, session=a)['targetId']
        info = client.send('Target.getTargetInfo', {'targetId': replacement_id})['targetInfo']
        assert 'openerId' not in info and not info['canAccessOpener'], info
        replacement = client.send('Target.attachToTarget', {'targetId': replacement_id, 'flatten': True})['sessionId']
        names[replacement] = 'replacement'
        sessions.append(replacement)
        if candidate:
            client.send('Network.enable', session=replacement)
            client.send('Page.navigate', {'url': origins[0] + '/'}, session=replacement)
            client.wait_event('Network.loadingFinished', session=replacement)
        else:
            client.send('Page.enable', session=replacement)
            client.send('Page.navigate', {'url': origins[0] + '/'}, session=replacement)
            client.wait_event('Page.loadEventFired', session=replacement)
        entries = client.send('DOMStorage.getDOMStorageItems', {'storageId': session_id}, session=replacement)
        assert entries == {'entries': []}, entries
        target = client.send('Target.getTargetInfo', session=a)['targetInfo']['targetId']
        closed = client.send('Target.closeTarget', {'targetId': target})
        assert closed == {'success': True}
        sessions.remove(a)
        call('session-close-isolated', 'getDOMStorageItems', {'storageId': session_id}, {'entries': []}, page=c)
        call('session-close-new-target', 'getDOMStorageItems', {'storageId': session_id}, {'entries': []}, page=replacement)

def main(run: Callable[[Cdp, list[str], bool, bool], None] = exercise, root: Path = ROOT) -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog='Example: python3 -B oracle/harness/dom-storage/witness.py /path/to/browser/chrome. Ctrl-C cleans up the browser and servers; a second signal forces exit.')
    parser.add_argument('chrome', nargs='?', type=Path, help='path to the pinned Hydrogen browser')
    parser.add_argument('--candidate', action='store_true', help='read the candidate CDP endpoint from stdin')
    parser.add_argument('--local-only', action='store_true', help='skip the session-storage negative control')
    args = parser.parse_args()
    if args.candidate == (args.chrome is not None):
        parser.error('supply either the pinned browser or --candidate')
    with contextlib.ExitStack() as stack:
        origins = []
        for _ in range(2):
            server = ThreadingHTTPServer(('127.0.0.1', 0), Page)
            stack.callback(server.server_close)
            thread = threading.Thread(target=server.serve_forever)
            thread.start()
            stack.callback(thread.join)
            stack.callback(server.shutdown)
            origins.append(f'http://127.0.0.1:{server.server_port}')
        if args.candidate:
            print(*(origin.rsplit(':', 1)[1] for origin in origins), flush=True)
            client = Cdp.connect(sys.stdin.readline().strip())
            stack.callback(client.close)
            run(client, origins, args.local_only, True)
            client.send('Browser.close')
            return
        scratch = root / '.work/tmp'
        scratch.mkdir(parents=True, exist_ok=True)
        profile = stack.enter_context(tempfile.TemporaryDirectory(dir=scratch))
        env = os.environ.copy()
        env['LD_LIBRARY_PATH'] = str(args.chrome.parent / 'lib')
        browser = subprocess.Popen([str(args.chrome), '--headless', '--no-sandbox', '--disable-gpu', '--no-proxy-server',
            '--remote-debugging-port=0', f'--user-data-dir={profile}', 'about:blank'],
            env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
        try:
            active = Path(profile) / 'DevToolsActivePort'
            deadline = time.monotonic() + 30
            while not active.exists():
                if browser.poll() is not None or time.monotonic() > deadline:
                    raise RuntimeError('browser did not start')
                time.sleep(.05)
            port, path = active.read_text().splitlines()[:2]
            client = Cdp(f'ws://127.0.0.1:{port}{path}')
            stack.callback(client.close)
            run(client, origins, args.local_only, False)
            client.send('Browser.close')
            if browser.wait(timeout=15) != 0:
                raise RuntimeError('browser did not close cleanly')
        finally:
            if browser.poll() is None:
                os.killpg(browser.pid, signal.SIGTERM)
            browser.wait(timeout=15)


if __name__ == '__main__':
    run_interruptible(main, force_on_second=True)
