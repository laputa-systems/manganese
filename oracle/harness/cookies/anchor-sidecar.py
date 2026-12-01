import base64
import json
import sys
import time

sys.path.insert(0, '/launch')
sys.path.insert(0, '/cookies')
from cdp import Cdp

import anchor_case

PAGE = b'<!doctype html><title>cookies anchor</title>'

client = Cdp.connect_when_ready()
try:
    page = client.page()
    client.send('Fetch.enable', {'patterns': [{'urlPattern': 'https://cookies.test/*'}]}, session=page)

    def fulfill(event):
        headers = [{'name': 'Content-Type', 'value': 'text/html'}]
        if event['request']['url'] == anchor_case.ORIGIN:
            headers += [{'name': 'Set-Cookie', 'value': line} for line in anchor_case.HTTP_COOKIES]
        client.send('Fetch.fulfillRequest', {'requestId': event['requestId'], 'responseCode': 200,
                                             'responseHeaders': headers,
                                             'body': base64.b64encode(PAGE).decode()}, session=page)

    client.evaluate(page, f'location.href={json.dumps(anchor_case.ORIGIN)}; "navigating"')
    while True:
        event = client.wait_event('Fetch.requestPaused', session=page, timeout=30)
        fulfill(event)
        if event['request']['url'] == anchor_case.ORIGIN:
            break
    deadline = time.monotonic() + 1
    while time.monotonic() < deadline:
        try:
            fulfill(client.wait_event('Fetch.requestPaused', session=page, timeout=deadline - time.monotonic()))
        except TimeoutError:
            break
    client.send('Fetch.disable', session=page)
    client.evaluate(page, f'document.cookie = {json.dumps(anchor_case.SCRIPT_COOKIE)}; document.cookie')
    cookies = [{name: value for name, value in cookie.items() if name != 'line'}
               for cookie in anchor_case.cdp_cookies(int(time.time()) + anchor_case.MAX_AGE)]
    client.send('Storage.setCookies', {'cookies': cookies})
    observed = client.send('Storage.getCookies')['cookies']
    document = client.evaluate(page, 'document.cookie')
    print(json.dumps({'cookies': sorted(anchor_case.browser_line(cookie) for cookie in observed),
                      'document': document}))
finally:
    client.close()
