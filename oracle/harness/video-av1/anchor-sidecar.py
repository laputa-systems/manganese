import base64
import json
import sys
from pathlib import Path

sys.path.insert(0, '/launch')
from cdp import Cdp


def main() -> None:
    inputs = Path('/inputs/inputs.json').read_text()
    program = Path('/video-av1/anchor.js').read_text()
    client = Cdp.connect_when_ready()
    try:
        page = client.page()
        client.send('Fetch.enable', {'patterns': [{'urlPattern': 'https://video-av1.test/*'}]}, session=page)
        client.evaluate(page, "location.href='https://video-av1.test/'; 'navigating'")
        event = client.wait_event('Fetch.requestPaused', session=page)
        client.send('Fetch.fulfillRequest', {
            'requestId': event['requestId'], 'responseCode': 200,
            'responseHeaders': [{'name': 'Content-Type', 'value': 'text/html'}],
            'body': base64.b64encode(b'<!doctype html><title>AV1 WebCodecs</title>').decode('ascii'),
        }, session=page)
        client.send('Fetch.disable', session=page)
        result = client.evaluate(page, f'({program})({inputs})', timeout=100)
        print(json.dumps(result))
    finally:
        client.close()


if __name__ == '__main__':
    main()
