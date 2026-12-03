"""Open a Manganese session in frozen Hydrogen and verify windows and selection."""

import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import signal
import sys
import threading
import time
from urllib.parse import urlsplit

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
from cdp import CdpError
from restore import start


class Page(BaseHTTPRequestHandler):
    def do_GET(self) -> None:
        body = b'<!doctype html><title>Hydrogen window handoff</title>'
        self.send_response(200)
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, _format: str, *_args: object) -> None:
        pass


def main() -> None:
    browser, profile, origin = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve(), sys.argv[3]
    sessions = sorted((profile / 'Default/Sessions').glob('Session_*'))
    if not sessions:
        raise RuntimeError('Manganese did not publish a session file')
    urls = []
    # These four URLs are recorded by the ordinary-launch roundtrip fixture.
    for suffix in ('A', 'C', 'D2', 'E'):
        urls.append(suffix)
    # Keep the profile's original local server port alive while Hydrogen restores pages.
    address = urlsplit(origin)
    if address.hostname != '127.0.0.1' or address.port is None:
        raise ValueError('the fixture origin must be loopback')
    server = ThreadingHTTPServer(('127.0.0.1', address.port), Page)
    thread = threading.Thread(target=server.serve_forever)
    thread.start()
    process = client = None
    try:
        process, client = start(browser, profile, True)
        deadline = time.monotonic() + 30
        observed = []
        while time.monotonic() < deadline:
            targets = [target for target in client.send('Target.getTargets')['targetInfos']
                       if target['type'] == 'page' and target['url'].startswith(origin)]
            by_suffix = {str(target['url']).removeprefix(origin): target for target in targets}
            if all('/' + suffix in by_suffix for suffix in urls):
                break
            time.sleep(.05)
        else:
            raise RuntimeError(f'Hydrogen did not restore all candidate tabs: {targets}')

        groups: dict[int, set[str]] = {}
        visible: dict[int, set[str]] = {}
        for suffix in urls:
            target = by_suffix['/' + suffix]
            target_id = str(target['targetId'])
            window = int(client.send('Browser.getWindowForTarget', {'targetId': target_id})['windowId'])
            bounds = client.send('Browser.getWindowForTarget', {'targetId': target_id})['bounds']
            session = client.send('Target.attachToTarget', {'targetId': target_id, 'flatten': True})['sessionId']
            deadline = time.monotonic() + 15
            while time.monotonic() < deadline:
                try:
                    state = client.evaluate(session, '[location.href, document.visibilityState]')
                    if state[0] == origin + '/' + suffix:
                        break
                except CdpError:
                    pass
                time.sleep(.05)
            else:
                raise RuntimeError(f'Hydrogen did not commit {suffix}: {state}')
            groups.setdefault(window, set()).add(suffix)
            if state[1] == 'visible':
                visible.setdefault(window, set()).add(suffix)
            if bounds['left'] not in (10, 20):
                raise AssertionError(f'unexpected Hydrogen window position: {bounds}')
            observed.append((suffix, window, bounds['left'], state[1]))
        if sorted(map(sorted, groups.values())) != [['A'], ['C', 'D2', 'E']]:
            raise AssertionError(f'Hydrogen flattened or reordered Manganese windows: {groups}')
        if sorted(map(sorted, visible.values())) != [['A'], ['D2']]:
            raise AssertionError(f'Hydrogen restored the wrong selected tabs: {visible}')
        client.send('Browser.close')
        if process.wait(timeout=20) != 0:
            raise RuntimeError('Hydrogen did not shut down cleanly')
        print(json.dumps(sorted(observed)), flush=True)
    finally:
        if client is not None:
            client.close()
        if process is not None and process.poll() is None:
            import os
            os.killpg(process.pid, signal.SIGKILL)
            process.wait()
        server.shutdown()
        thread.join()
        server.server_close()


if __name__ == '__main__':
    main()
