"""Check the CDP redirect that precedes an HSTS-upgraded navigation."""

from __future__ import annotations

import json
import sys
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread

from document_cache_restart import Cdp, browser_session, fixture


def check(client: Cdp, host: str, *, seed: bool) -> None:
    page = client.page()
    if seed:
        learned = client.send('Page.navigate', {'url': f'https://{host}/learn'}, session=page, timeout=5)
        if 'errorText' in learned:
            raise ValueError(f'could not learn the authenticated rule: {learned}')
    client.send('Network.enable', session=page, timeout=5)
    initial = f'http://{host}/hsts-probe'
    upgraded = f'https://{host}/hsts-probe'
    result = client.send('Page.navigate', {'url': initial}, session=page, timeout=5)
    expected_error = None if seed else 'net::ERR_SOCKS_CONNECTION_FAILED'
    if result.get('errorText') != expected_error:
        raise ValueError(f'expected {expected_error}, got {result}')
    requests = [event['params'] for event in client.events
                if event.get('method') == 'Network.requestWillBeSent' and event.get('sessionId') == page]
    if [event['request']['url'] for event in requests] != [initial, upgraded]:
        raise ValueError(f'expected both HSTS navigation requests, got {requests}')
    if requests[0].get('loaderId') != result['loaderId'] or requests[1].get('loaderId') != result['loaderId']:
        raise ValueError('the HSTS redirect must retain the navigation loader')
    redirect = requests[1].get('redirectResponse')
    expected = {
        'status': 307, 'statusText': 'Internal Redirect', 'protocol': 'http/1.1', 'mimeType': '',
        'headers': {'Cross-Origin-Resource-Policy': 'Cross-Origin', 'Location': upgraded, 'Non-Authoritative-Reason': 'HSTS'},
    }
    if not isinstance(redirect, dict) or any(redirect.get(key) != value for key, value in expected.items()):
        raise ValueError(f'wrong HSTS redirect: {redirect}')


def probe_frozen(chrome: Path, scratch: Path) -> None:
    with TemporaryDirectory(prefix='hsts-frozen-', dir=scratch) as directory:
        root = Path(directory)
        fixture.LOG = root / 'relay.jsonl'
        fixture.READY = root / 'unused-readiness'
        with fixture.Server(('127.0.0.1', 0), fixture.Socks) as relay:
            worker = Thread(target=relay.serve_forever)
            worker.start()
            try:
                with browser_session(chrome, root / 'profile', root / 'disk', f'127.0.0.1:{relay.server_address[1]}') as client:
                    check(client, 'github.com', seed=False)
            finally:
                relay.shutdown()
                worker.join()
        requests = [json.loads(line) for line in fixture.LOG.read_text().splitlines()]
        endpoints = [(row['host'], row['port']) for row in requests]
        if endpoints != [('github.com', 443)]:
            raise ValueError(f'the relay should only receive the upgraded HTTPS address: {endpoints}')


if __name__ == '__main__':
    if len(sys.argv) != 3:
        raise SystemExit('usage: document_hsts.py HYDROGEN_CHROME SCRATCH_DIRECTORY | --candidate CDP_ENDPOINT')
    if sys.argv[1] == '--candidate':
        client = Cdp.connect(sys.argv[2])
        try:
            check(client, 'verified.https.test', seed=True)
        finally:
            client.close()
    else:
        probe_frozen(Path(sys.argv[1]).resolve(strict=True), Path(sys.argv[2]).resolve(strict=True))
