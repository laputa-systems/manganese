"""Compare CDP errors, inspector domains and browser navigation against Hydrogen."""

import argparse
from collections.abc import Callable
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
        if self.path != '/third':
            return super().do_GET()
        body = b'<!doctype html><title>Third document</title><p>Third</p>'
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


def compare_samples(expected, actual) -> None:
    if expected.keys() != actual.keys():
        raise ValueError(f'Observation keys differ: Hydrogen {list(expected)}, Manganese {list(actual)}')
    mismatches = [f'{name}: Hydrogen {expected[name]!r}, Manganese {actual[name]!r}'
                  for name in expected if expected[name] != actual[name]]
    if mismatches:
        raise ValueError('\n'.join(mismatches))
    print(f'{len(expected)} replies, notifications and cross-domain observations matched Hydrogen', flush=True)


def compare(hydrogen: Path, launcher: Path, scratch: Path, relay: int, probe: str) -> None:
    with tempfile.TemporaryDirectory(dir=scratch) as expected_profile, tempfile.TemporaryDirectory(dir=scratch) as actual_profile:
        hydrogen_process, reference = start(hydrogen, Path(expected_profile), False)
        try:
            with socket.socket() as reservation:
                reservation.bind(('127.0.0.1', 0))
                port = reservation.getsockname()[1]
            candidate_process = subprocess.Popen([
                launcher, ROOT / 'crates/asm-headless-fetch/data/root.der',
                f'--user-data-dir={actual_profile}', f'--disk-cache-dir={actual_profile}/cache',
                f'--remote-debugging-port={port}', f'--proxy-server=socks5://127.0.0.1:{relay}',
            ], start_new_session=True)
            try:
                candidate = Cdp.connect_when_ready(f'http://127.0.0.1:{port}', deadline_seconds=10)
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
                finally:
                    candidate.close()
            finally:
                stop(candidate_process)
        finally:
            reference.close()
            stop(hydrogen_process)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False,
        epilog=f'Example: python3 -B {sys.argv[0]} --hydrogen /browser/chrome --launcher /bin/document_service --scratch /scratch. '
               'Ctrl-C cleans up the browsers and exits 130. A second interrupt forces exit.')
    parser.add_argument('--hydrogen', type=Path, required=True, help='pinned Hydrogen executable')
    parser.add_argument('--launcher', type=Path, required=True, help='Cargo document_service with blink-renderer')
    parser.add_argument('--scratch', type=Path, required=True, help='short writable profile parent directory')
    parser.add_argument('--probe', choices=('all', 'errors', 'inspector', 'dom', 'history', 'scripts'), default='all',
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
