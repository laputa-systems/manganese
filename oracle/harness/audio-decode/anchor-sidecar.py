import base64
import json
import pathlib
import sys

sys.path.insert(0, '/launch')
from cdp import Cdp


def main() -> None:
    inputs = pathlib.Path('/inputs/inputs.json').read_text()
    program = pathlib.Path('/audio-decode/anchor.js').read_text()
    client = Cdp.connect_when_ready()
    try:
        page = client.page()
        client.send('Page.enable', session=page)
        client.send('Fetch.enable', {'patterns': [{'urlPattern': 'https://audio-decode.test/*'}]}, session=page)
        client.evaluate(page, "location.href='https://audio-decode.test/'; 'navigating'")
        event = client.wait_event('Fetch.requestPaused', session=page)
        client.send('Fetch.fulfillRequest', {
            'requestId': event['requestId'], 'responseCode': 200,
            'responseHeaders': [{'name': 'Content-Type', 'value': 'text/html'}],
            'body': base64.b64encode(b'<!doctype html><title>Audio decode</title>').decode(),
        }, session=page)
        while client.wait_event('Page.frameNavigated', session=page)['frame']['url'] != 'https://audio-decode.test/':
            pass
        print(json.dumps(client.evaluate(page, f'({program})({inputs})', timeout=100)))
    finally:
        client.close()


if __name__ == '__main__':
    main()
