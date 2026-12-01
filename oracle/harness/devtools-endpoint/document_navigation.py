"""Navigate through the browser WebSocket using the appliance contract's CDP client."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'launch'))
from cdp import Cdp


def navigate(endpoint: str, url: str, status: int, protocol: str, document_url: str | None = None) -> str:
    client = Cdp.connect(endpoint)
    try:
        page = client.page()
        client.send('Network.enable', session=page)
        reply = client.send('Page.navigate', {'url': url}, session=page)
        if reply.get('isDownload') or 'errorText' in reply:
            raise ValueError(f'unexpected navigation reply: {reply}')
        expected, delimiter, fragment = (document_url or url).partition('#')
        request = client.wait_event('Network.requestWillBeSent', session=page)
        response = client.wait_event('Network.responseReceived', session=page)
        terminal = client.wait_event('Network.loadingFinished', session=page)
        loader = reply['loaderId']
        if (request['request']['url'] != expected or request['documentURL'] != expected
                or request['request'].get('urlFragment') != (delimiter + fragment or None)
                or request['request']['method'] != 'GET' or response['response']['url'] != expected
                or response['response']['status'] != status or response['response']['protocol'] != protocol):
            raise ValueError(f'unexpected document navigation: {reply}, {request}, {response}')
        if (not loader or any(event['requestId'] != loader for event in (request, response, terminal))
                or any(event['frameId'] != reply['frameId'] or event['loaderId'] != loader
                       for event in (request, response))
                or terminal['encodedDataLength'] <= 0):
            raise ValueError(f'uncorrelated document events: {reply}, {request}, {response}, {terminal}')
        discovered = client.send('Target.getTargetInfo', {'targetId': reply['frameId']})['targetInfo']
        if discovered['url'] != (document_url or url):
            raise ValueError(f'unexpected committed target URL: {discovered}')
        return reply['frameId']
    finally:
        client.close()


if __name__ == '__main__':
    print(navigate(sys.argv[1], sys.argv[2], int(sys.argv[3]), sys.argv[4], *sys.argv[5:]))
