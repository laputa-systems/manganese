"""Compare live document lifecycle events with the same document's replay."""

import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import subprocess
import sys
import threading

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'launch'))
from cdp import Cdp


class Document(BaseHTTPRequestHandler):
    def do_GET(self) -> None:
        body = b'<!doctype html><title>Lifecycle</title>'
        self.send_response(200)
        self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_args: object) -> None:
        pass


def compare(client: Cdp, url: str) -> None:
    target = client.send('Target.createTarget', {'url': 'about:blank'})['targetId']
    try:
        session = client.send('Target.attachToTarget', {'targetId': target, 'flatten': True})['sessionId']
        client.send('Page.enable', session=session)
        def subscribe(enabled: bool) -> list:
            client.events.clear()
            client.send('Page.setLifecycleEventsEnabled', {'enabled': enabled}, session)
            return [event['params'] for event in client.events
                    if event.get('sessionId') == session and event['method'] == 'Page.lifecycleEvent']

        initial = subscribe(True)
        result = client.send('Page.navigate', {'url': url}, session)
        client.wait_event('Page.frameStoppedLoading', session, timeout=10)
        loader = result['loaderId']
        frame = result['frameId']
        if frame != target or any(event['loaderId'] == loader for event in initial):
            raise ValueError('navigation failed to replace the initial document')
        events = [event['params'] for event in client.events
                  if event.get('sessionId') == session and event['method'] == 'Page.lifecycleEvent'
                  and event['params']['loaderId'] == loader]
        live = {event['name']: event for event in events if event['name'] in ('init', 'DOMContentLoaded', 'load')}
        if list(live) != ['init', 'DOMContentLoaded', 'load'] or any(event['frameId'] != frame for event in live.values()):
            raise ValueError(f'unexpected live document lifecycle {events}')
        if subscribe(False):
            raise ValueError('disabling lifecycle events replayed the document')
        first = {event['name']: event for event in subscribe(True)}
        second = {event['name']: event for event in subscribe(True)}
        for name in ('commit', 'DOMContentLoaded', 'load'):
            event = first.get(name)
            if not event or event['frameId'] != frame or event['loaderId'] != loader or second.get(name) != event:
                raise ValueError(f'inconsistent replay for {name}: {first}, {second}')
    finally:
        client.send('Target.closeTarget', {'targetId': target})


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bctl-session')
    args = parser.parse_args()
    with ThreadingHTTPServer(('127.0.0.1', 0), Document) as server:
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            if args.bctl_session:
                endpoint = subprocess.check_output(['bctl', 'cdp-url', args.bctl_session], text=True).strip()
            else:
                print(f'127.0.0.1:{server.server_port}', flush=True)
                endpoint = input()
            try:
                client = Cdp.connect(endpoint)
                try:
                    compare(client, f'http://127.0.0.1:{server.server_port}/document')
                finally:
                    client.close()
            finally:
                if args.bctl_session:
                    subprocess.run(['bctl', 'cdp-revoke', args.bctl_session, '--url', endpoint],
                                   check=True, stdout=subprocess.DEVNULL)
        finally:
            server.shutdown()
            thread.join()


if __name__ == '__main__':
    main()
