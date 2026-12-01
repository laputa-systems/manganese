"""Drive the frozen browser's history and session storage over CDP."""

import base64
import hashlib
import json
import sys

from sidecar import connect_when_ready, page_at
from cdp import Cdp


def open_source(client: Cdp, page: str) -> None:
    client.send('Fetch.enable', {'patterns': [{'urlPattern': 'https://profile.test/*'}]}, session=page)
    client.evaluate(page, "location.href='https://profile.test/articles/start'; 'navigating'")
    event = client.wait_event('Fetch.requestPaused', session=page)
    client.send('Fetch.fulfillRequest', {
        'requestId': event['requestId'], 'responseCode': 200,
        'responseHeaders': [{'name': 'Content-Type', 'value': 'text/html'}],
        'body': base64.b64encode(b'<!doctype html><title>history source</title>').decode(),
    }, session=page)
    client.send('Fetch.disable', session=page)


def main() -> None:
    client = connect_when_ready()
    try:
        page = page_at(client)
        open_source(client, page)
        if sys.argv[1] == 'write':
            value = client.evaluate(page, "sessionStorage.setItem('r2-session', 'hydrogen-session'); sessionStorage.getItem('r2-session')")
            client.send('Fetch.enable', {'patterns': [{'urlPattern': 'https://profile.test/*'}]}, session=page)
            client.evaluate(page, "document.body.innerHTML='<a href=\"/hydrogen-visit\" id=visit>visit</a>'; document.querySelector('#visit').click(); true")
            event = client.wait_event('Fetch.requestPaused', session=page)
            client.send('Fetch.fulfillRequest', {
                'requestId': event['requestId'], 'responseCode': 200,
                'responseHeaders': [{'name': 'Content-Type', 'value': 'text/html'}],
                'body': base64.b64encode(b'<!doctype html><title>hydrogen history visit</title>').decode(),
            }, session=page)
            client.send('Fetch.disable', session=page)
            value = client.evaluate(page, "sessionStorage.getItem('r2-session')")
            print(json.dumps({'session': value}))
            return
        if sys.argv[1] != 'read':
            raise ValueError('unknown history probe mode')
        session = client.evaluate(page, "sessionStorage.getItem('r2-session')")
        client.evaluate(page, "document.body.innerHTML = '<style>body{margin:0} a{display:block;width:200px;height:200px} a:link{background:red} a:visited{background:green}</style><a id=probe>probe</a>'; true")
        captures = {}
        for path in ('/hydrogen-visit', '/not-visited', '/rust-visit'):
            client.evaluate(page, f"(async () => {{ document.querySelector('#probe').href = {json.dumps('https://profile.test' + path)}; await new Promise(requestAnimationFrame); await new Promise(requestAnimationFrame); return true; }})()")
            result = client.send('Page.captureScreenshot', {'format': 'png'}, session=page)
            captures[path] = hashlib.sha256(result['data'].encode('ascii')).hexdigest()
        print(json.dumps({'session': session, 'captures': captures}))
    finally:
        primary = sys.exc_info()[0]
        try:
            client.close()
        except Exception as error:
            if primary is None:
                raise
            print(f'CDP cleanup: {type(error).__name__}: {error}', file=sys.stderr)


if __name__ == '__main__':
    main()
