"""Check inspector world state across same-document and full navigation."""
import argparse
from pathlib import Path
import sys

import journey
import renderer_pool


def check(client: journey.capture.Cdp) -> None:
    html = b'<!doctype html><link rel=icon href=data:,><title>worlds</title>'
    assets = {'/menu': ('text/html', html), '/menu?next': ('text/html', html)}
    with journey.application('', assets=assets) as (url, requests, _, _), journey.capture.visit(client, url) as page:
        frame = client.send('Page.getFrameTree', session=page)['frameTree']['frame']['id']
        client.send('Runtime.enable', session=page)
        root = client.wait_event('Runtime.executionContextCreated', session=page, timeout=6)['context']['id']
        client.send('Page.enable', session=page)

        def create(name: str) -> int:
            return client.send('Page.createIsolatedWorld', {'frameId': frame, 'worldName': name}, session=page)['executionContextId']

        def evaluate(context: int, expression: str) -> object:
            reply = client.send('Runtime.evaluate', {
                'contextId': context, 'expression': expression, 'returnByValue': True,
            }, session=page)
            if 'exceptionDetails' in reply:
                raise ValueError(f'evaluation threw in {context}: {reply!r}')
            return reply['result']['value']

        first = create('sdk-orders')
        second = create('sdk-receipts')
        contexts = (root, first, second)
        if len(set(contexts)) != 3:
            raise ValueError(f'world contexts are not distinct: {contexts!r}')
        for context, value in zip(contexts, ('page', 'orders', 'receipts'), strict=True):
            if evaluate(context, f'globalThis.sdkWorld = {value!r}; sdkWorld') != value:
                raise ValueError(f'failed to set world {context}')
        client.events.clear()
        reply = client.send('Page.navigate', {'url': url + '#same'}, session=page)
        if reply.get('frameId') != frame or 'loaderId' in reply or 'errorText' in reply:
            raise journey.capture.NavigationError(reply)
        event = client.wait_event('Page.navigatedWithinDocument', session=page, timeout=6)
        if event.get('frameId') != frame or event.get('url') != url + '#same':
            raise ValueError(f'unexpected same-document navigation: {event!r}')
        for context, value in zip(contexts, ('page', 'orders', 'receipts'), strict=True):
            if evaluate(context, 'globalThis.sdkWorld') != value:
                raise ValueError(f'world state changed after same-document navigation: {context}')
        if create('sdk-orders') != first or create('sdk-receipts') != second:
            raise ValueError('named contexts changed during same-document navigation')
        client.send('Page.navigate', {'url': url + '?next'}, session=page)
        client.wait_event('Page.loadEventFired', session=page, timeout=6)
        for context in contexts:
            try:
                evaluate(context, 'globalThis.sdkWorld')
            except journey.CdpError:
                continue
            raise ValueError(f'discarded context still evaluates: {context}')
        current = create('sdk-orders')
        if current in contexts or evaluate(current, 'typeof globalThis.sdkWorld') != 'undefined':
            raise ValueError('new document retained a discarded world')
        journey.expect_paths(requests, '/menu', '/menu?next')
        print('isolated worlds preserved through same-document navigation and retired on replacement', flush=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--browser', type=Path, required=True)
    args = parser.parse_args()
    journey.prepare_loopback()
    with renderer_pool.delegated(), journey.connected(args.browser.resolve(strict=True)) as client:
        check(client)


if __name__ == '__main__':
    try:
        journey.capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError) as error:
        sys.exit(f'sdk_worlds.py: {error}')
