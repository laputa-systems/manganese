"""Observe frozen Hydrogen socket groups for top-frame and privacy changes."""

import json
import os
from contextlib import ExitStack
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread

from document_cache_restart import browser_session, fixture
from document_referrer import stop
from witness_signals import run_interruptible


def observe(root: Path, browser: Path) -> None:
    fixture.LOG = root / 'relays.jsonl'
    fixture.READY = root / 'unused-readiness'

    class Origin(fixture.HTTP):
        protocol_version = 'HTTP/1.1'

        def do_GET(self) -> None:
            self.send_response(200)
            self.send_header('Content-Type', 'text/html')
            self.send_header('Content-Length', '2')
            self.send_header('Cache-Control', 'no-store')
            self.end_headers()
            self.wfile.write(b'ok')

    log = root / 'netlog.json'
    with ExitStack() as cleanup:
        origin = cleanup.enter_context(fixture.Server(('127.0.0.1', 0), Origin))
        relay = cleanup.enter_context(fixture.Server(('127.0.0.1', 0), fixture.Socks))
        fixture.Socks.http_address = origin.server_address
        for server in (origin, relay):
            worker = Thread(target=server.serve_forever)
            worker.start()
            cleanup.callback(stop, server, worker)
        with browser_session(browser, root / 'profile', root / 'disk', f'127.0.0.1:{relay.server_address[1]}',
                             disable_features=('HttpsUpgrades',), net_log=log) as client:
            pages = []
            for host in ('forms.test', 'frame.test'):
                page = client.page()
                pages.append(page)
                client.send('Page.enable', session=page, timeout=5)
                client.send('Page.navigate', {'url': f'http://{host}/'}, session=page, timeout=5)
                client.wait_event('Page.loadEventFired', session=page, timeout=5)
            for index, (page, credentials) in enumerate(((0, 'omit'), (0, 'omit'), (1, 'omit'), (0, 'include'))):
                expression = f"fetch('http://frame.test/pool-{index}', {{mode: 'no-cors', credentials: '{credentials}'}}).then(async r => {{ await r.text(); return r.type; }})"
                response_type = client.evaluate(pages[page], expression, timeout=10)
                if response_type != ('basic' if page else 'opaque'):
                    raise ValueError(response_type)
    data = json.loads(log.read_text())
    event_types = data['constants']['logEventTypes']
    expected = {
        'pm/http://frame.test <http://forms.test same_site>': (2, 1, 1),
        'pm/http://frame.test <http://frame.test same_site>': (1, 1, 0),
        'pmpsa/http://frame.test <http://forms.test same_site>': (1, 1, 0),
    }
    for group, counts in expected.items():
        events = [event for event in data['events'] if event.get('params', {}).get('group_id') == group]
        requests = [event['source']['id'] for event in events if event['type'] == event_types['TCP_CLIENT_SOCKET_POOL_REQUESTED_SOCKET']]
        connects = sum(event['type'] == event_types['SOCKET_POOL_CONNECT_JOB_CREATED'] for event in events)
        reuses = sum(event['type'] == event_types['SOCKET_POOL_REUSED_AN_EXISTING_SOCKET'] and event['source']['id'] in requests
                     for event in data['events'])
        observed = (len(requests), connects, reuses)
        if observed != counts:
            raise ValueError(f'{group}: expected {counts}, observed {observed}')
        print(f'{group}: requests={observed[0]} connect_jobs={observed[1]} socket_reuses={observed[2]}')


def main() -> None:
    with TemporaryDirectory(prefix='network-pool-') as scratch:
        observe(Path(scratch), Path(os.environ['MANGANESE_FROZEN_BROWSER']))


if __name__ == '__main__':
    run_interruptible(main)
