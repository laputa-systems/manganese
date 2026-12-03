"""Drive ordinary Manganese launch/restore and report persisted browser window groups."""

import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import sys
import threading
import time

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
from cdp import Cdp


class Page(BaseHTTPRequestHandler):
    def do_GET(self) -> None:
        body = b'<!doctype html><title>window restore</title>'
        self.send_response(200)
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, _format: str, *_args: object) -> None:
        pass


def pages(client: Cdp, origin: str) -> list[dict[str, object]]:
    return [target for target in client.send('Target.getTargets')['targetInfos']
            if target['type'] == 'page' and target['url'].startswith(origin)]


def wait_pages(client: Cdp, origin: str, expected: set[str]) -> list[dict[str, object]]:
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        current = pages(client, origin)
        if {str(target['url']).removeprefix(origin) for target in current} >= expected:
            return current
        time.sleep(.05)
    raise RuntimeError(f'pages did not appear: {pages(client, origin)}')


def groups(client: Cdp, targets: list[dict[str, object]]) -> dict[int, set[str]]:
    result: dict[int, set[str]] = {}
    for target in targets:
        window = client.send('Browser.getWindowForTarget', {'targetId': target['targetId']})['windowId']
        result.setdefault(window, set()).add(str(target['url']).rsplit('/', 1)[-1])
    return result


def phase_create(client: Cdp, origin: str) -> None:
    initial = next(target for target in client.send('Target.getTargets')['targetInfos']
                   if target['type'] == 'page' and target['url'] == 'about:blank')
    first = client.send('Target.createTarget', {'url': origin + '/A'})['targetId']
    second = client.send('Target.createTarget', {'url': origin + '/B'})['targetId']
    third = client.send('Target.createTarget', {'url': origin + '/C', 'newWindow': True})['targetId']
    fourth = client.send('Target.createTarget', {'url': origin + '/D'})['targetId']
    targets = wait_pages(client, origin, {'/A', '/B', '/C', '/D'})
    observed = groups(client, targets)
    if sorted(map(sorted, observed.values())) != [['A', 'B'], ['C', 'D']]:
        raise AssertionError(f'newWindow did not separate the expected tabs: {observed}')
    positions = sorted({client.send('Browser.getWindowForTarget', {'targetId': target['targetId']})['bounds']['left']
                        for target in targets})
    if positions != [10, 20]:
        raise AssertionError(f'new windows did not use Chromium cascade positions: {positions}')
    client.send('Target.activateTarget', {'targetId': first})
    client.send('Target.activateTarget', {'targetId': third})
    client.send('Target.closeTarget', {'targetId': initial['targetId']})


def phase_restore(client: Cdp, origin: str) -> None:
    targets = wait_pages(client, origin, {'/A', '/B', '/C', '/D'})
    observed = groups(client, targets)
    if sorted(map(sorted, observed.values())) != [['A', 'B'], ['C', 'D']]:
        raise AssertionError(f'restored windows were flattened or reordered: {observed}')
    positions = sorted({client.send('Browser.getWindowForTarget', {'targetId': target['targetId']})['bounds']['left']
                        for target in targets})
    if positions != [10, 20]:
        raise AssertionError(f'restored windows lost their saved bounds: {positions}')
    by_path = {str(target['url']).removeprefix(origin): target['targetId'] for target in targets}
    first, second = by_path['/A'], by_path['/C']
    client.send('Target.activateTarget', {'targetId': first})
    client.send('Target.activateTarget', {'targetId': second})
    client.send('Target.closeTarget', {'targetId': by_path['/B']})
    session = client.send('Target.attachToTarget', {'targetId': by_path['/D'], 'flatten': True})['sessionId']
    client.send('Page.enable', session=session)
    client.send('Page.navigate', {'url': origin + '/D2'}, session=session)
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        current = pages(client, origin)
        if any(target['targetId'] == by_path['/D'] and target['url'] == origin + '/D2' for target in current):
            break
        time.sleep(.05)
    else:
        raise RuntimeError('navigation to D2 did not commit')
    client.send('Target.createTarget', {'url': origin + '/E'})
    wait_pages(client, origin, {'/A', '/C', '/D2', '/E'})


def main() -> None:
    server = ThreadingHTTPServer(('127.0.0.1', 0), Page)
    thread = threading.Thread(target=server.serve_forever)
    thread.start()
    try:
        origin = f'http://127.0.0.1:{server.server_port}'
        print(server.server_port, flush=True)
        for phase in ('create', 'restore'):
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
    finally:
        server.shutdown()
        thread.join()
        server.server_close()


if __name__ == '__main__':
    main()
