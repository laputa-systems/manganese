"""Compare CDP error reply bytes and exercise all four retained V8 domains."""

import argparse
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
from renderer import Cdp, RelayPage, run_interruptible, start
from cdp import CdpError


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
    parser.add_argument('--probe', choices=('all', 'errors', 'inspector'), default='all',
                        help='comparison to run (default: all)')
    if len(sys.argv) == 1:
        parser.print_help()
        return
    args = parser.parse_args()
    with ThreadingHTTPServer(('127.0.0.1', 0), RelayPage) as server:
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
