"""Compare document Fetch interception with the pinned Hydrogen browser."""

from __future__ import annotations

import argparse
import base64
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread

from document_cache_restart import Cdp, browser_session, fixture, run_interruptible
from document_https_upgrades import ProbeSocks

ORIGIN = 'https://audio.test'
BODY = b'<!doctype html><title>Intercepted document</title>'


def begin(client: Cdp, page: str, path: str) -> tuple[int, dict[str, object]]:
    client.next_id += 1
    call = client.next_id
    url = ORIGIN + path
    client.socket.send_text(json.dumps({'id': call, 'method': 'Page.navigate', 'params': {'url': url}, 'sessionId': page}))
    request = client.wait_event('Network.requestWillBeSent', page, timeout=5)
    paused = client.wait_event('Fetch.requestPaused', page, timeout=5)
    if paused['request']['url'] != url or paused['request']['method'] != 'GET' or paused['resourceType'] != 'Document':
        raise ValueError(f'unexpected pause: {paused}')
    if (paused['networkId'], paused['frameId']) != (request['requestId'], request['frameId']):
        raise ValueError(f'Fetch and Network disagree: {paused}, {request}')
    return call, paused


def finish(client: Cdp, call: int, loader: str, error: str | None = None) -> None:
    nav = next((event['result'] for event in client.events if event.get('id') == call), None)
    if nav is None or (nav.get('loaderId'), nav.get('errorText')) != (loader, error):
        raise ValueError(f'unexpected navigation reply: {nav}')


def exercise(client: Cdp) -> None:
    page = client.page()
    client.send('Network.enable', session=page)
    client.send('Fetch.enable', {'patterns': [{'urlPattern': f'{ORIGIN}/fixture-*', 'resourceType': 'Document'}]}, page)
    call, paused = begin(client, page, '/fixture-redirect')
    loader = paused['networkId']
    client.send('Fetch.fulfillRequest', {'requestId': paused['requestId'], 'responseCode': 302,
                'responseHeaders': [{'name': 'Location', 'value': f'{ORIGIN}/fixture-document'}]}, page)
    redirected = client.wait_event('Network.requestWillBeSent', page, timeout=5)
    final_pause = client.wait_event('Fetch.requestPaused', page, timeout=5)
    if (redirected['requestId'], redirected['redirectResponse']['status'], final_pause['networkId'],
            final_pause['request']['url']) != (loader, 302, loader, f'{ORIGIN}/fixture-document'):
        raise ValueError(f'intercepted redirect lost its request: {redirected}, {final_pause}')
    client.send('Fetch.fulfillRequest', {'requestId': final_pause['requestId'], 'responseCode': 201,
                'responsePhrase': 'Fixture Response', 'responseHeaders': [{'name': 'Content-Type', 'value': 'text/html'},
                                                                        {'name': 'X-Witness', 'value': 'fixture'}],
                'body': base64.b64encode(BODY).decode('ascii')}, page)
    response = client.wait_event('Network.responseReceived', page, timeout=5)
    terminal = client.wait_event('Network.loadingFinished', page, timeout=5)
    captured = client.send('Network.getResponseBody', {'requestId': loader}, page, timeout=5)
    finish(client, call, loader)
    head = response['response']
    headers = {key.lower(): value for key, value in head['headers'].items()}
    body = base64.b64decode(captured['body']) if captured['base64Encoded'] else captured['body'].encode()
    if (response['requestId'], terminal['requestId'], head['status'], head['statusText'], headers.get('x-witness'), body) != (
            loader, loader, 201, 'Fixture Response', 'fixture', BODY):
        raise ValueError(f'unexpected fulfilled response: {response}, {terminal}, {captured}')

    for reason, code, canceled in [('Aborted', 'net::ERR_ABORTED', True), ('BlockedByClient', 'net::ERR_BLOCKED_BY_CLIENT', False)]:
        call, paused = begin(client, page, f'/fixture-{reason}')
        loader = paused['networkId']
        client.send('Fetch.failRequest', {'requestId': paused['requestId'], 'errorReason': reason}, page)
        failed = client.wait_event('Network.loadingFailed', page, timeout=5)
        if (failed['requestId'], failed['errorText'], failed['canceled']) != (loader, code, canceled):
            raise ValueError(f'unexpected failed request: {failed}')
        client.send('Page.getFrameTree', session=page, timeout=5)
        finish(client, call, loader, code)

    client.send('Page.navigate', {'url': f'{ORIGIN}/unmatched'}, page, timeout=5)
    client.wait_event('Network.loadingFailed', page, timeout=5)
    if any(event.get('method') == 'Fetch.requestPaused' for event in client.events):
        raise ValueError('the unmatched URL paused')


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('scratch', type=Path)
    parser.add_argument('--frozen-browser', type=Path, required=True)
    args = parser.parse_args()
    with TemporaryDirectory(prefix='fetch-policy-', dir=args.scratch.absolute()) as scratch:
        root = Path(scratch)
        print(root, flush=True)
        fixture.LOG = root / 'relay.jsonl'
        with fixture.Server(('127.0.0.1', 0), ProbeSocks) as relay:
            address = f'127.0.0.1:{relay.server_address[1]}'
            print(address, flush=True)
            thread = Thread(target=relay.serve_forever)
            thread.start()
            try:
                for browser, profile in [(args.frozen_browser.resolve(strict=True), 'native'), (None, 'candidate')]:
                    with browser_session(browser, root / profile, root / 'disk', address) as client:
                        exercise(client)
            finally:
                relay.shutdown()
                thread.join()
        attempts = [json.loads(line) for line in fixture.LOG.read_text().splitlines()]
        if attempts != [{'host': 'audio.test', 'port': 443}] * 2:
            raise ValueError(f'only the two unmatched requests should reach SOCKS: {attempts}')


if __name__ == '__main__':
    run_interruptible(main)
