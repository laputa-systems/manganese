"""Qualify CDP document head and body delivery through the network child."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'launch'))
from cdp import Cdp


def navigate(client: Cdp, page: str, url: str, status: int) -> str:
    result = client.send('Page.navigate', {'url': url}, session=page, timeout=5)
    head = client.wait_event('Network.responseReceived', session=page, timeout=5)
    loader = result.get('loaderId')
    if ('errorText' in result or not isinstance(loader, str) or head.get('loaderId') != loader
            or head['response']['status'] != status or head['response']['protocol'] != 'http/1.1'):
        raise ValueError(f'unexpected document and head: {result}, {head}')
    return loader


def body(client: Cdp, page: str, loader: str, expected: str) -> None:
    finished = client.wait_event('Network.loadingFinished', session=page, timeout=5)
    result = client.send('Network.getResponseBody', {'requestId': loader}, session=page, timeout=5)
    if finished.get('requestId') != loader or result != {'body': expected, 'base64Encoded': False}:
        raise ValueError(f'unexpected response body: {finished}, {result}')


def probe(endpoint: str) -> None:
    client = Cdp.connect(endpoint)
    try:
        page = client.page()
        client.send('Network.enable', session=page, timeout=5)
        origin = 'https://verified.https.test'
        first = navigate(client, page, origin + '/held', 201)
        print('head', flush=True)
        if input() != 'body released':
            raise ValueError('the test must release the body after it observes the head')
        body(client, page, first, 'ok')
        second = navigate(client, page, origin + '/reopen', 200)
        body(client, page, second, 'again')
        client.send('Browser.close', timeout=5)
    finally:
        client.close()


if __name__ == '__main__':
    probe(sys.argv[1])
