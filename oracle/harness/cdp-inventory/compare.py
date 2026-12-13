"""Compare CDP errors, inspector domains and browser navigation against Hydrogen."""

import argparse
from collections.abc import Callable, Iterator
from contextlib import AbstractContextManager, contextmanager
from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/harness/blink-embed'))
sys.path.insert(0, str(ROOT / 'oracle/launch'))
from cdp import Cdp, CdpError
from hydrogen import run_interruptible, start
from renderer import RelayPage


def reply(client: Cdp, command: dict[str, object]) -> str:
    client.socket.send_text(json.dumps(command))
    deadline = time.monotonic() + 5
    while (remaining := deadline - time.monotonic()) > 0:
        client.socket.connection.settimeout(remaining)
        text = client.socket.receive_text()
        if text is None:
            raise ConnectionError(f'Connection closed while waiting for {command}')
        message = json.loads(text)
        if message.get('id') == command['id']:
            return text
    raise TimeoutError(f'No reply to {command}')


def error_samples(reference: Cdp, candidate: Cdp) -> None:
    cases = (
        ('DOM.getOuterHTML', {}),
        ('DOM.unknown', {}),
        ('Page.printToPDF', {}),
        ('Page.reload', {}),
        ('DOMStorage.getDOMStorageItems', {'storageId': False}),
        ('DOMStorage.unknown', {'storageId': False}),
        ('Unknown.probe', {}),
        ('Unknown.probe', 5),
        ('Target.activateTarget', {}),
        ('Target.createTarget', {'url': 7}),
    )
    for call_id, (method, params) in enumerate(cases, start=-4):
        command = {'id': call_id, 'method': method, 'params': params}
        expected = reply(reference, command)
        actual = reply(candidate, command)
        if 'error' not in json.loads(expected) or actual != expected:
            raise ValueError(f'{command}: Hydrogen {expected!r}, Manganese {actual!r}')
    print(f'{len(cases)} error replies match Hydrogen byte for byte', flush=True)


def inspector_samples(client: Cdp, origin: str) -> list[str]:
    page = client.page()
    client.send('Page.enable', session=page)
    client.send('Page.navigate', {'url': origin + '/first'}, session=page)
    client.wait_event('Page.loadEventFired', page, timeout=10)
    if client.evaluate(page, '21 * 2') != 42:
        raise ValueError('Runtime.evaluate did not execute in the committed document')
    methods = ('Runtime.discardConsoleEntries', 'Debugger.enable', 'Profiler.enable', 'HeapProfiler.enable')
    failures: list[str] = []
    for method in methods:
        try:
            result = client.send(method, session=page, timeout=10)
        except CdpError as error:
            failures.append(str(error))
            continue
        if method == 'Debugger.enable' and not result.get('debuggerId'):
            failures.append('Debugger.enable returned no debuggerId')
    client.send('Runtime.enable', session=page, timeout=10)
    target = client.send('Target.getTargetInfo', session=page)['targetInfo']['targetId']
    observer = client.send('Target.attachToTarget', {'targetId': target, 'flatten': True})['sessionId']
    for label, expression in (
        ('during dispatch', "console.log('during dispatch')"),
        ('while idle', "setTimeout(() => console.log('while idle'), 100)"),
    ):
        client.evaluate(observer, expression)
        notification = client.wait_event('Runtime.consoleAPICalled', page, timeout=10)
        arguments = [arg.get('value') for arg in notification.get('args', [])]
        if notification.get('type') != 'log' or arguments != [label]:
            failures.append(f'Unexpected console notification: {notification}')
    if any(event.get('sessionId') == observer and event.get('method') == 'Runtime.consoleAPICalled'
           for event in client.events):
        failures.append('The session that did not enable Runtime received a console notification')
    client.send('Target.detachFromTarget', {'sessionId': observer})
    client.evaluate(page, "console.log('after detach')")
    notification = client.wait_event('Runtime.consoleAPICalled', page, timeout=10)
    if [arg.get('value') for arg in notification.get('args', [])] != ['after detach']:
        failures.append(f'Unexpected console notification after detaching the second session: {notification}')
    return failures


def stop(process: subprocess.Popen[bytes]) -> None:
    if process.poll() is None:
        try:
            os.killpg(process.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
    process.wait()


class InventoryPage(RelayPage):
    def do_GET(self) -> None:
        if self.path == '/input':
            body = b'''<!doctype html><title>CDP input</title>
                <style>html {scrollbar-width: none} body {height: 1600px}</style>
                <input style="position:absolute;left:20px;top:20px;width:200px;height:30px">
                <script>
                window.inputEvents = [];
                const field = document.querySelector('input');
                field.addEventListener('click', e => inputEvents.push([
                    e.type, e.isTrusted, navigator.userActivation.isActive,
                    navigator.userActivation.hasBeenActive]));
                for (const name of ['keydown', 'keypress', 'keyup'])
                    field.addEventListener(name, e => inputEvents.push([name, e.key, e.isTrusted]));
                window.addEventListener('wheel', e => {
                    inputEvents.push([e.type, e.deltaY, e.isTrusted]);
                    if (window.cancelWheel) e.preventDefault();
                }, {passive: false});
                </script>'''
        elif self.path == '/emulation':
            agent = json.dumps(self.headers.get('User-Agent')).replace('<', r'\u003c')
            body = f'''<!doctype html><title>CDP emulation</title><meta name=viewport content="width=device-width">
                <script>
                window.requestAgent = {agent};
                window.documentAgent = navigator.userAgent;
                window.documentMetrics = [innerWidth, innerHeight, devicePixelRatio];
                </script>'''.encode()
        elif self.path in ('/reopen-first', '/reopen-second', '/reopen-third', '/reopen-branch'):
            body = b'<!doctype html><p>Session history fixture</p>'
        elif self.path == '/third':
            body = b'<!doctype html><title>Third document</title><p>Third</p>'
        else:
            return super().do_GET()
        self.send_response(200)
        self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def handle(self) -> None:
        self.connection.settimeout(10)
        if self.rfile.peek(1)[:1] != b'\x05':
            return super().handle()
        if self.rfile.read(3) != b'\x05\x01\x00':
            return
        self.wfile.write(b'\x05\x00')
        header = self.rfile.read(4)
        if header == b'\x05\x01\x00\x01':
            address = self.rfile.read(4)
            port = int.from_bytes(self.rfile.read(2), 'big')
            if address != socket.inet_aton('127.0.0.1') or port != self.server.server_port:
                return
        elif header == b'\x05\x01\x00\x03':
            host = self.rfile.read(int.from_bytes(self.rfile.read(1), 'big'))
            port = int.from_bytes(self.rfile.read(2), 'big')
            if (host, port) not in ((b'renderer.test', 80), (b'127.0.0.1', self.server.server_port)):
                return
        else:
            return
        self.wfile.write(b'\x05\x00\x00\x01\x7f\x00\x00\x01\x00\x50')
        super().handle()


class Ids:
    """Canonicalize process-local IDs while preserving reuse across replies and events."""

    def __init__(self) -> None:
        self.seen = {}

    def __call__(self, kind, value):
        if value in ('', 0):
            return value
        ids = self.seen.setdefault(kind, {})
        return ids.setdefault(value, len(ids) + 1)

    def dom(self, value, ax=False):
        if isinstance(value, list):
            return [self.dom(item, ax) for item in value]
        if not isinstance(value, dict):
            return value
        result = {}
        for key, item in sorted(value.items()):
            kind = {
                'frameId': 'frame', 'loaderId': 'loader', 'backendNodeId': 'backend node',
                'backendDOMNodeId': 'backend node', 'objectId': 'remote object',
                'nodeId': 'AX node' if ax else 'DOM node', 'parentNodeId': 'DOM node',
                'executionContextId': 'V8 context',
            }.get(key)
            if key == 'id' and 'loaderId' in value:
                kind = 'frame'
            if key == 'parentId':
                kind = 'AX node' if ax else 'frame' if 'loaderId' in value else 'DOM node'
            if key == 'childIds' and ax:
                result[key] = [self('AX node', child) for child in item]
            else:
                result[key] = self(kind, item) if kind else self.dom(item, ax)
        return result


def dom_samples(client: Cdp, origin: str) -> dict:
    page = client.page()
    ids = Ids()
    observations = {}

    def send(method, params=None):
        value = client.send(method, params, session=page, timeout=5)
        if method != 'Runtime.evaluate':
            observations[method] = ids.dom(value, method.startswith('Accessibility.'))
        return value

    send('Page.enable')
    nav = send('Page.navigate', {'url': origin + '/first'})
    client.wait_event('Page.loadEventFired', page, timeout=10)
    send('DOM.enable')
    root = send('DOM.getDocument')['root']
    node = send('DOM.querySelector', {'nodeId': root['nodeId'], 'selector': '#proof'})['nodeId']
    described = send('DOM.describeNode', {'nodeId': node, 'depth': 1})['node']
    send('DOM.getContentQuads', {'nodeId': node})
    hit = send('DOM.getNodeForLocation', {'x': 20, 'y': 20})
    if hit['backendNodeId'] != described['backendNodeId'] or hit['frameId'] != nav['frameId']:
        raise ValueError(f'hit testing returned an unrelated node or frame: {hit}')
    remote = send('DOM.resolveNode', {'backendNodeId': described['backendNodeId']})['object']['objectId']
    send('DOM.scrollIntoViewIfNeeded', {'objectId': remote})
    client.evaluate(page, "document.querySelector('#proof').setAttribute('data-proof', 'updated')")
    observations['DOM.attributeModified'] = ids.dom(client.wait_event('DOM.attributeModified', page, timeout=5))
    send('Accessibility.enable')
    send('Accessibility.getFullAXTree')
    send('Accessibility.getPartialAXTree', {'backendNodeId': described['backendNodeId']})
    tree = send('Page.getFrameTree')['frameTree']['frame']
    if (tree['id'], tree['loaderId']) != (nav['frameId'], nav['loaderId']):
        raise ValueError(f'frame tree disagrees with Page.navigate: {tree}, {nav}')
    context = send('Page.createIsolatedWorld', {'frameId': tree['id'], 'worldName': 'witness'})['executionContextId']
    send('Runtime.evaluate', {'expression': 'globalThis.witness = 42', 'contextId': context, 'returnByValue': True})
    observations['isolated world'] = [
        send('Runtime.evaluate', {'expression': 'witness', 'contextId': context, 'returnByValue': True}),
        client.evaluate(page, 'typeof witness'),
    ]
    client.evaluate(page, "document.body.appendChild(Object.assign(document.createElement('iframe'), {id:'owner'})); undefined")
    frame_tree = send('Page.getFrameTree')['frameTree']
    child, = frame_tree['childFrames']
    child_frame = child['frame']['id']
    owner = send('DOM.getFrameOwner', {'frameId': child_frame})
    owner_description = client.send('DOM.describeNode', {'backendNodeId': owner['backendNodeId']},
                                    session=page, timeout=5)['node']
    if owner_description['frameId'] != child_frame or owner_description['nodeName'] != 'IFRAME':
        raise ValueError(f'frame owner lookup returned an unrelated node: {owner_description}')
    observations['frame owner node'] = ids.dom(owner_description)
    return observations


def history_samples(client: Cdp, origin: str) -> dict:
    page = client.page()
    ids = Ids()
    observations = {}

    def send(method, params=None):
        try:
            return client.send(method, params, session=page, timeout=10)
        except TimeoutError as error:
            raise TimeoutError(f'{method} did not reply: {params}') from error

    def wait_for_load(label: str) -> None:
        try:
            client.wait_event('Page.loadEventFired', page, timeout=15)
        except TimeoutError as error:
            raise TimeoutError(f'no load event for {label}') from error

    def record_history(label, state):
        observations[label] = {
            'currentIndex': state['currentIndex'],
            'entries': [{**entry, 'id': ids('history entry', entry['id'])} for entry in state['entries']],
        }

    def wait_for_entry(selected: Callable[[dict], bool]) -> dict:
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            try:
                state = send('Page.getNavigationHistory')
            except CdpError as error:
                if error.error != {'code': -32000, 'message': 'Not attached to an active page'}:
                    raise
            else:
                entry = state['entries'][state['currentIndex']]
                if selected(entry):
                    try:
                        tree = send('Page.getFrameTree')['frameTree']['frame']
                    except CdpError as error:
                        if error.error.get('code') not in (-32000, -32601):
                            raise
                    else:
                        if entry['url'] == tree['url']:
                            return state
            time.sleep(.05)
        raise TimeoutError('navigation did not select the expected entry')

    send('Page.enable')
    for path in ('/first', '/second'):
        nav = send('Page.navigate', {'url': origin + path})
        wait_for_load(path)
        record_history(path, send('Page.getNavigationHistory'))
    first, second = send('Page.getNavigationHistory')['entries'][-2:]
    observations['reload'] = send('Page.reload', {'loaderId': nav['loaderId'], 'ignoreCache': True,
                                                  'scriptToEvaluateOnLoad': 'globalThis.reloadWitness = 42'})
    wait_for_load('reload')
    observations['reload script'] = client.evaluate(page, 'reloadWitness')
    record_history('after reload', send('Page.getNavigationHistory'))
    for label, entry in (('back', first), ('forward', second), ('back again', first)):
        observations[label + ' reply'] = send('Page.navigateToHistoryEntry', {'entryId': entry['id']})
        record_history(label, wait_for_entry(lambda current: current['id'] == entry['id']))
    send('Page.navigate', {'url': origin + '/third'})
    record_history('after branching', wait_for_entry(lambda current: current['title'] == 'Third document'))
    observations['reload script after branching'] = client.evaluate(page, 'typeof reloadWitness')
    for label, method, params in (
        ('invalid history entry', 'Page.navigateToHistoryEntry', {'entryId': -1}),
        ('stale reload loader', 'Page.reload', {'loaderId': nav['loaderId']}),
    ):
        try:
            send(method, params)
        except CdpError as error:
            observations[label] = error.error
        else:
            raise ValueError(f'{method} unexpectedly accepted {params}')
    return observations


def reopen_history_samples(launch: Callable[[bool], AbstractContextManager[Cdp]], origin: str) -> dict:
    observations = {}
    ids = Ids()

    def wait_for_document(client: Cdp, page: str, url: str) -> None:
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            try:
                if client.evaluate(page, '[location.href, document.readyState]') == [url, 'complete']:
                    return
            except CdpError as error:
                if error.error.get('code') not in (-32000, -32601):
                    raise
            time.sleep(.05)
        raise TimeoutError(f'document did not load {url}')

    def select(client: Cdp, page: str, entry: dict) -> None:
        client.send('Page.navigateToHistoryEntry', {'entryId': entry['id']}, session=page)
        wait_for_document(client, page, entry['url'])

    def record(client: Cdp, page: str, name: str) -> dict:
        deadline = time.monotonic() + 10
        while True:
            try:
                state = client.send('Page.getNavigationHistory', session=page)
                break
            except CdpError as error:
                if time.monotonic() >= deadline or error.error.get('code') != -32000:
                    raise RuntimeError(f'{name}: {error}') from error
                time.sleep(.05)
        observations[name] = {
            'currentIndex': state['currentIndex'],
            'entries': [{**entry, 'id': ids('history entry', entry['id'])} for entry in state['entries']],
        }
        return state

    def attach(client: Cdp, path: str) -> str:
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            targets = client.send('Target.getTargets')['targetInfos']
            target = next((item for item in targets if item['type'] == 'page' and item['url'] == origin + path), None)
            if target:
                page = client.send('Target.attachToTarget', {'targetId': target['targetId'], 'flatten': True})['sessionId']
                client.send('Page.enable', session=page)
                wait_for_document(client, page, origin + path)
                return page
            time.sleep(.05)
        raise TimeoutError(f'restored page did not load {path}')

    with launch(False) as client:
        page = client.page()
        client.send('Page.enable', session=page)
        for path in ('/reopen-first', '/reopen-second', '/reopen-third'):
            client.send('Page.navigate', {'url': origin + path}, session=page)
            client.wait_event('Page.loadEventFired', page, timeout=15)
        entries = client.send('Page.getNavigationHistory', session=page)['entries']
        select(client, page, entries[-2])
    with launch(True) as client:
        page = attach(client, '/reopen-second')
        state = record(client, page, 'reopened on the middle entry')
        if len(state['entries']) < 3:
            raise ValueError(f'reopened tab lost back or forward history: {state}')
        select(client, page, state['entries'][state['currentIndex'] + 1])
        record(client, page, 'forward after reopening')
        select(client, page, next(entry for entry in state['entries'] if entry['url'] == origin + '/reopen-first'))
        record(client, page, 'back after reopening')
        client.send('Page.navigate', {'url': origin + '/reopen-branch'}, session=page)
        client.wait_event('Page.loadEventFired', page, timeout=15)
        record(client, page, 'branched after reopening')
    ids = Ids()
    with launch(True) as client:
        record(client, attach(client, '/reopen-branch'), 'reopened after branching')
    return observations


def script_samples(client: Cdp, origin: str) -> dict:
    page = client.page()
    client.send('Page.enable', session=page)
    registrations = []
    for expression in ('globalThis.trace = [document.readyState, 41]', 'globalThis.trace.push(42)'):
        registration = client.send('Page.addScriptToEvaluateOnNewDocument', {'source': expression}, session=page)
        registrations.append(registration['identifier'])
    if len(set(registrations)) != 2 or not all(registrations):
        raise ValueError(f'document script identifiers are missing or repeated: {registrations}')
    observations = {}
    for path in ('/first', '/second'):
        client.send('Page.navigate', {'url': origin + path}, session=page)
        client.wait_event('Page.loadEventFired', page, timeout=10)
        observations[path] = client.evaluate(page, 'trace')
    client.send('Page.addScriptToEvaluateOnNewDocument', {'source': 'trace.push(43)', 'runImmediately': True},
                session=page)
    observations['run immediately'] = client.evaluate(page, 'trace')
    return observations


def input_samples(client: Cdp, origin: str) -> dict:
    page = client.page()
    client.send('Page.enable', session=page)
    client.send('Page.navigate', {'url': origin + '/input'}, session=page)
    client.wait_event('Page.loadEventFired', page, timeout=10)

    initial_activation = client.evaluate(page, 'navigator.userActivation.hasBeenActive')
    client.evaluate(page, "document.querySelector('input').click(); true")
    synthetic_click = client.evaluate(page, 'inputEvents.splice(0)')
    client.send('Page.bringToFront', session=page)
    for kind in ('mousePressed', 'mouseReleased'):
        client.send('Input.dispatchMouseEvent', dict(type=kind, x=35, y=35, button='left', clickCount=1),
                    session=page)
    click = client.evaluate(page, 'inputEvents.splice(0)')
    if initial_activation or synthetic_click != [['click', False, False, False]] or click != [['click', True, True, True]]:
        raise ValueError(f'Click activation differs from the input contract: {initial_activation}, {synthetic_click}, {click}')

    for kind in ('rawKeyDown', 'char', 'keyUp'):
        key = dict(type=kind, key='a', code='KeyA', windowsVirtualKeyCode=65)
        if kind == 'char':
            key.update(text='a', unmodifiedText='a', windowsVirtualKeyCode=97)
        client.send('Input.dispatchKeyEvent', key, session=page)
    keys = client.evaluate(page, 'inputEvents.splice(0)')
    if keys != [[event, 'a', True] for event in ('keydown', 'keypress', 'keyup')]:
        raise ValueError(f'Expected trusted keydown, keypress and keyup in order, got {keys}')
    client.send('Input.insertText', {'text': 'é🌱'}, session=page)
    text = client.evaluate(page, 'document.activeElement.value')
    if text != 'aé🌱':
        raise ValueError(f'Expected inserted text after the key event, got {text!r}')
    wheel_params = dict(type='mouseWheel', x=350, y=100, deltaX=0, deltaY=120)
    client.send('Input.dispatchMouseEvent', wheel_params, session=page)
    deadline = time.monotonic() + 3
    scroll, wheel = client.evaluate(page, '[scrollY, inputEvents.slice()]')
    while (scroll != 120 or not wheel) and time.monotonic() < deadline:
        time.sleep(0.02)
        scroll, wheel = client.evaluate(page, '[scrollY, inputEvents.slice()]')
    if wheel != [['wheel', 120, True]]:
        raise ValueError(f'Expected a trusted wheel event, got {wheel}')
    if scroll != 120:
        raise ValueError(f'Expected the wheel event to scroll 120 pixels, got {scroll}')
    client.evaluate(page, 'window.cancelWheel = true; inputEvents.length = 0;')
    client.send('Input.dispatchMouseEvent', wheel_params, session=page)
    deadline = time.monotonic() + 2
    canceled_wheel = client.evaluate(page, 'inputEvents.slice()')
    while not canceled_wheel and time.monotonic() < deadline:
        time.sleep(0.02)
        canceled_wheel = client.evaluate(page, 'inputEvents.slice()')
    time.sleep(0.15)
    if canceled_wheel != wheel or client.evaluate(page, 'scrollY') != scroll:
        raise ValueError('Canceling a trusted wheel event did not suppress default scrolling')
    return dict(activation=initial_activation, synthetic_click=synthetic_click, click=click, keys=keys,
                text=text, wheel=wheel, scroll=scroll, canceled_wheel=canceled_wheel)


def emulation_samples(client: Cdp, origin: str) -> dict:
    page = client.page()
    client.send('Page.enable', session=page)
    client.send('Inspector.enable', session=page)
    agent = 'Manganese-CDP-witness/1'
    client.send('Network.setUserAgentOverride', {'userAgent': agent}, session=page)
    client.send('Emulation.setDeviceMetricsOverride', dict(width=360, height=240, deviceScaleFactor=1.5, mobile=False),
                session=page)
    client.send('Page.navigate', {'url': origin + '/emulation'}, session=page)
    client.wait_event('Page.loadEventFired', page, timeout=10)
    client.send('Emulation.setDeviceMetricsOverride', dict(width=400, height=300, deviceScaleFactor=2, mobile=False),
                session=page)
    client.send('Emulation.setEmulatedMedia', dict(media='print',
                features=[dict(name='prefers-color-scheme', value='dark')]), session=page)
    client.send('Emulation.setLocaleOverride', {'locale': 'fr-FR'}, session=page)
    client.send('Emulation.setTimezoneOverride', {'timezoneId': 'Asia/Kathmandu'}, session=page)
    client.send('Emulation.setFocusEmulationEnabled', {'enabled': True}, session=page)
    client.send('Page.setFontFamilies', {'fontFamilies': {'standard': 'Arimo'}}, session=page)
    client.send('Log.enable', session=page)
    counters = client.send('Memory.getDOMCounters', session=page)
    if counters['documents'] <= 0 or counters['nodes'] <= 0:
        raise ValueError(f'Missing the live document or its nodes in DOM counters: {counters}')
    try:
        client.send('SystemInfo.getProcessInfo', session=page)
    except CdpError as error:
        if error.error != dict(code=-32000, message='SystemInfo.getProcessInfo is only supported on the browser target'):
            raise
    else:
        raise ValueError('SystemInfo.getProcessInfo accepted a page session')
    processes = client.send('SystemInfo.getProcessInfo')['processInfo']
    for entry in processes:
        if entry['id'] <= 0 or entry['cpuTime'] < 0:
            raise ValueError(f'Invalid process ID or CPU time: {entry}')
    process_types = {entry['type'] for entry in processes}
    required_process_types = {'browser', 'renderer', 'network.mojom.NetworkService'}
    if not required_process_types <= process_types:
        raise ValueError(f'Missing browser, renderer or network process: {process_types}')
    observations = {
        'document metrics': client.evaluate(page, 'window.documentMetrics'),
        'viewport': client.evaluate(page, '[innerWidth, innerHeight, devicePixelRatio]'),
        'media': client.evaluate(page, """[matchMedia('print').matches,
            matchMedia('(prefers-color-scheme: dark)').matches, matchMedia('(resolution: 2dppx)').matches]"""),
        'locale': client.evaluate(page, 'new Intl.NumberFormat().resolvedOptions().locale'),
        'timezone': client.evaluate(page, 'new Intl.DateTimeFormat().resolvedOptions().timeZone'),
        'offset': client.evaluate(page, "new Date('2026-01-01T00:00:00Z').getTimezoneOffset()"),
        'focus': client.evaluate(page, 'document.hasFocus()'),
        'agent': client.evaluate(page, '[navigator.userAgent, window.documentAgent, window.requestAgent]'),
        'counters': sorted(key for key, value in counters.items() if isinstance(value, int) and value >= 0),
    }
    expected = dict(viewport=[400, 300, 2], media=[True, True, False], locale='fr-FR', timezone='Asia/Katmandu',
                    offset=-345, focus=True, agent=[agent, agent, agent],
                    counters=['documents', 'jsEventListeners', 'nodes'])
    expected['document metrics'] = [360, 240, 1.5]
    if observations != expected:
        raise ValueError(f'Emulation effects differ from the fixture contract: {observations}')
    return observations


def compare_samples(expected, actual) -> None:
    if expected.keys() != actual.keys():
        raise ValueError(f'Observation keys differ: Hydrogen {list(expected)}, Manganese {list(actual)}')
    mismatches = [f'{name}: Hydrogen {expected[name]!r}, Manganese {actual[name]!r}'
                  for name in expected if expected[name] != actual[name]]
    if mismatches:
        raise ValueError('\n'.join(mismatches))
    print(f'{len(expected)} replies, notifications and cross-domain observations matched Hydrogen', flush=True)


def start_candidate(launcher: Path, profile: Path, relay: int, restore: bool) -> tuple[subprocess.Popen, Cdp]:
    with socket.socket() as reservation:
        reservation.bind(('127.0.0.1', 0))
        port = reservation.getsockname()[1]
    args = [
        launcher, ROOT / 'crates/asm-headless-fetch/data/root.der',
        f'--user-data-dir={profile}', f'--disk-cache-dir={profile}/cache',
        f'--remote-debugging-port={port}', f'--proxy-server=socks5://127.0.0.1:{relay}',
    ]
    if restore:
        args.append('--restore-last-session')
    process = subprocess.Popen(args, start_new_session=True)
    try:
        return process, Cdp.connect_when_ready(f'http://127.0.0.1:{port}', deadline_seconds=10)
    except BaseException:
        stop(process)
        raise


def compare_reopen(hydrogen: Path, launcher: Path, scratch: Path, relay: int) -> None:
    @contextmanager
    def launch(browser: Path, profile: Path, candidate: bool, restore: bool) -> Iterator[Cdp]:
        process, client = (start_candidate(browser, profile, relay, True) if candidate
                           else start(browser, profile, restore))
        try:
            yield client
            client.send('Browser.close')
            if process.wait(timeout=15) != 0:
                raise RuntimeError(f'{browser.name} did not close cleanly')
        finally:
            client.close()
            stop(process)

    origin = f'http://127.0.0.1:{relay}'
    with tempfile.TemporaryDirectory(dir=scratch) as expected_profile, tempfile.TemporaryDirectory(dir=scratch) as actual_profile:
        try:
            expected = reopen_history_samples(lambda restore: launch(hydrogen, Path(expected_profile), False, restore), origin)
        except (OSError, CdpError, ValueError) as error:
            raise RuntimeError(f'Hydrogen history reopen: {error}') from error
        try:
            actual = reopen_history_samples(lambda restore: launch(launcher, Path(actual_profile), True, restore), origin)
        except (OSError, CdpError, ValueError) as error:
            raise RuntimeError(f'Manganese history reopen: {error}. Hydrogen observations: {expected!r}') from error
        compare_samples(expected, actual)


def compare(hydrogen: Path, launcher: Path, scratch: Path, relay: int, probe: str) -> None:
    if probe == 'history_reopen':
        compare_reopen(hydrogen, launcher, scratch, relay)
        return
    with tempfile.TemporaryDirectory(dir=scratch) as expected_profile, tempfile.TemporaryDirectory(dir=scratch) as actual_profile:
        hydrogen_process, reference = start(hydrogen, Path(expected_profile), False)
        try:
            candidate_process, candidate = start_candidate(launcher, Path(actual_profile), relay, False)
            try:
                try:
                    if probe in ('all', 'errors'):
                        error_samples(reference, candidate)
                    if probe in ('all', 'inspector'):
                        expected = inspector_samples(reference, f'http://127.0.0.1:{relay}')
                        if expected:
                            raise ValueError(f'Hydrogen inspector commands failed: {expected}')
                        actual = inspector_samples(candidate, 'http://renderer.test')
                        if actual:
                            raise ValueError(f'Manganese inspector commands failed: {actual}')
                        print('All four retained V8 domains and scoped console notifications during dispatch and while idle matched Hydrogen')
                    origin = f'http://127.0.0.1:{relay}'
                    if probe in ('all', 'dom'):
                        compare_samples(dom_samples(reference, origin), dom_samples(candidate, origin))
                    if probe in ('all', 'history'):
                        try:
                            expected = history_samples(reference, origin)
                        except (OSError, CdpError) as error:
                            raise RuntimeError(f'Hydrogen history: {error}') from error
                        try:
                            actual = history_samples(candidate, origin)
                        except (OSError, CdpError) as error:
                            raise RuntimeError(f'Manganese history: {error}') from error
                        compare_samples(expected, actual)
                    if probe in ('all', 'scripts'):
                        compare_samples(script_samples(reference, origin), script_samples(candidate, origin))
                    if probe in ('all', 'input'):
                        compare_samples(input_samples(reference, origin), input_samples(candidate, origin))
                    if probe in ('all', 'emulation'):
                        compare_samples(emulation_samples(reference, origin), emulation_samples(candidate, origin))
                finally:
                    candidate.close()
            finally:
                stop(candidate_process)
        finally:
            reference.close()
            stop(hydrogen_process)
    if probe == 'all':
        compare_reopen(hydrogen, launcher, scratch, relay)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False,
        epilog=f'Example: python3 -B {sys.argv[0]} --hydrogen /browser/chrome --launcher /bin/document_service --scratch /scratch. '
               'Ctrl-C cleans up the browsers and exits 130. A second interrupt forces exit.')
    parser.add_argument('--hydrogen', type=Path, required=True, help='pinned Hydrogen executable')
    parser.add_argument('--launcher', type=Path, required=True, help='Cargo document_service with blink-renderer')
    parser.add_argument('--scratch', type=Path, required=True, help='short writable profile parent directory')
    parser.add_argument('--probe', choices=('all', 'errors', 'inspector', 'dom', 'history', 'history_reopen', 'scripts', 'input', 'emulation'), default='all',
                        help='comparison to run (default: all)')
    if len(sys.argv) == 1:
        parser.print_help()
        return
    args = parser.parse_args()
    with ThreadingHTTPServer(('127.0.0.1', 0), InventoryPage) as server:
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            compare(args.hydrogen, args.launcher, args.scratch, server.server_port, args.probe)
        finally:
            server.shutdown()
            thread.join()


if __name__ == '__main__':
    try:
        run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError) as error:
        print(error, file=sys.stderr)
        sys.exit(1)
