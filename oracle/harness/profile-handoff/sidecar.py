"""Sidecar that drives the frozen browser's profile through CDP."""

from __future__ import annotations

import base64
import json
import sys
import time
import urllib.error

sys.path.insert(0, '/launch')
from cdp import Cdp

ORIGIN = 'https://profile.test/'


def connect_when_ready(deadline_seconds: float = 60.0) -> Cdp:
    deadline = time.monotonic() + deadline_seconds
    while True:
        try:
            return Cdp.connect()
        except urllib.error.URLError as error:
            if not isinstance(error.reason, ConnectionRefusedError) or time.monotonic() >= deadline:
                raise
        time.sleep(0.05)


def page_at(client: Cdp, set_cookies: tuple[str, ...] = ()) -> str:
    page = client.page()
    client.send('Fetch.enable', {'patterns': [{'urlPattern': 'https://profile.test/*'}]}, session=page)
    try:
        client.evaluate(page, f"location.href='{ORIGIN}'; 'navigating'")
        event = client.wait_event('Fetch.requestPaused', session=page)
        headers = [{'name': 'Content-Type', 'value': 'text/html'}]
        headers += [{'name': 'Set-Cookie', 'value': line} for line in set_cookies]
        client.send('Fetch.fulfillRequest', {
            'requestId': event['requestId'], 'responseCode': 200, 'responseHeaders': headers,
            'body': base64.b64encode(b'<!doctype html><title>profile handoff</title>').decode(),
        }, session=page)
    finally:
        primary = sys.exc_info()[0]
        try:
            client.send('Fetch.disable', session=page)
        except Exception as error:
            if primary is None:
                raise
            print(f'Fetch.disable cleanup: {type(error).__name__}: {error}', file=sys.stderr)
    return page


WRITE_SCRIPT = '''(async () => {
    localStorage.setItem('alpha', 'hydrogen-alpha');
    localStorage.setItem('beta', 'hydrogen-beta');
    localStorage.removeItem('removed');
    const db = await new Promise((resolve, reject) => {
      const request = indexedDB.open('handoff', 1);
      request.onupgradeneeded = () => request.result.createObjectStore('records');
      request.onsuccess = () => resolve(request.result);
      request.onerror = () => reject(request.error);
    });
    await new Promise((resolve, reject) => {
      const tx = db.transaction('records', 'readwrite');
      tx.objectStore('records').put('hydrogen-record', 'id');
      tx.oncomplete = resolve;
      tx.onerror = () => reject(tx.error);
      tx.onabort = () => reject(tx.error);
    });
    db.close();
    return {local: localStorage.length, alpha: localStorage.getItem('alpha'),
            beta: localStorage.getItem('beta'), indexed: 'hydrogen-record'};
})()'''

READ_SCRIPT = '''(async () => {
    const db = await new Promise((resolve, reject) => {
      const request = indexedDB.open('handoff', 1);
      request.onsuccess = () => resolve(request.result);
      request.onerror = () => reject(request.error);
    });
    const record = await new Promise((resolve, reject) => {
      const request = db.transaction('records', 'readonly').objectStore('records').get('id');
      request.onsuccess = () => resolve(request.result);
      request.onerror = () => reject(request.error);
    });
    db.close();
    return {local: localStorage.length, alpha: localStorage.getItem('alpha'),
            beta: localStorage.getItem('beta'), gamma: localStorage.getItem('gamma'),
            removed: localStorage.getItem('removed'), indexed: record};
})()'''

MAX_AGE = 30 * 86400

HTTP_COOKIES = (
    f'hydrogen_http=http-value; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age={MAX_AGE}',
    f'hydrogen_lax=lax-value; Path=/; SameSite=Lax; Max-Age={MAX_AGE}',
)

SCRIPT_COOKIE = f'hydrogen_script=script-value; Path=/; Secure; SameSite=None; Max-Age={MAX_AGE}'


def cdp_cookies(expires: int) -> list[dict[str, object]]:
    return [
        {'name': 'hydrogen_low', 'value': 'low-value', 'url': 'https://profile.test:8443/app', 'path': '/app',
         'secure': True, 'sameSite': 'Lax', 'priority': 'Low', 'expires': expires},
        {'name': 'hydrogen_domain', 'value': 'domain-value', 'domain': '.profile.test', 'path': '/',
         'secure': False, 'priority': 'High', 'sourceScheme': 'NonSecure', 'sourcePort': 80, 'expires': expires},
        {'name': 'hydrogen_partitioned', 'value': 'partitioned-value', 'url': 'https://profile.test/',
         'secure': True, 'sameSite': 'None', 'expires': expires,
         'partitionKey': {'topLevelSite': 'https://top.test', 'hasCrossSiteAncestor': True}},
        {'name': 'hydrogen_session', 'value': 'session-value', 'url': 'https://profile.test/', 'secure': True},
        {'name': 'elsewhere', 'value': 'other-value', 'url': 'https://other.test/', 'secure': True,
         'expires': expires},
    ]


def cookie_line(cookie: dict[str, object]) -> str:
    key = cookie.get('partitionKey')
    fields = {
        'name': cookie['name'], 'value': cookie['value'], 'domain': cookie['domain'], 'path': cookie['path'],
        'expires': 'session' if cookie['session'] else round(cookie['expires'] * 1_000_000),
        'secure': int(cookie['secure']), 'httponly': int(cookie['httpOnly']),
        'samesite': cookie.get('sameSite', 'Unspecified'), 'priority': cookie['priority'],
        'scheme': cookie['sourceScheme'], 'port': cookie['sourcePort'],
        'partition': f"{key['topLevelSite']},{int(key['hasCrossSiteAncestor'])}" if key else 'none',
    }
    return ' '.join(f'{name}={value}' for name, value in fields.items())


def observed_cookies(client: Cdp, page: str) -> dict[str, object]:
    cookies = client.send('Storage.getCookies')['cookies']
    return {'cookies': sorted(cookie_line(cookie) for cookie in cookies),
            'document': client.evaluate(page, 'document.cookie')}


def write_cookies(client: Cdp) -> dict[str, object]:
    page = page_at(client, HTTP_COOKIES)
    client.evaluate(page, f'document.cookie = {json.dumps(SCRIPT_COOKIE)}; document.cookie')
    client.send('Storage.setCookies', {'cookies': cdp_cookies(int(time.time()) + MAX_AGE)})
    return observed_cookies(client, page)


def main() -> int:
    mode = sys.argv[1]
    client = connect_when_ready()
    try:
        if mode == 'cookie-write':
            print(json.dumps(write_cookies(client)))
            return 0
        if mode == 'cookie-read':
            print(json.dumps(observed_cookies(client, page_at(client))))
            return 0
        page = page_at(client)
        if mode == 'write':
            result = client.evaluate(page, WRITE_SCRIPT, timeout=90)
        elif mode == 'read':
            result = client.evaluate(page, READ_SCRIPT, timeout=90)
        else:
            raise RuntimeError(f'unknown mode {mode}')
        print(json.dumps(result))
        if not isinstance(result, dict):
            raise RuntimeError(f'{mode} returned {type(result).__name__}, want an object')
        if len(sys.argv) == 4 and result.get(sys.argv[2]) != sys.argv[3]:
            raise RuntimeError(f'{sys.argv[2]}: expected {sys.argv[3]!r}, observed {result.get(sys.argv[2])!r}')
    finally:
        client.close()
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
