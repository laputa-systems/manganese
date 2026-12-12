"""Compare CDP cookie mutations and observations through the live browser store."""

import json
from pathlib import Path
import time

from cdp import CdpError


def cross_site_cases(fixture, case, now):
    other = 'resource.other.test'
    intermediate = case['chain'][1]
    leaf = fixture.issue(other, case['key'], intermediate, names=[('dns', other)],
                         nb=now - fixture.DAY, na=now + fixture.DAY)

    def response(cookies=''):
        return (f'HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nCache-Control: no-store\r\nConnection: close\r\n'
                f'{cookies}Content-Length: 3\r\n\r\nhey').encode('ascii')

    def set_cookies(value):
        return ''.join(f'Set-Cookie: {name}={value}; Path=/; Secure; SameSite={same_site}\r\n'
                       for name, same_site in [('strict', 'Strict'), ('lax', 'Lax'), ('none', 'None')]) + (
                       f'Set-Cookie: chip={value}; Path=/; Secure; SameSite=None; Partitioned\r\n')

    top = dict(case, path='/cookie-top', http1_routes={
        '/cookie-top': response(set_cookies('top')),
        '/cookie-same': response(),
        '/cookie-return': response(),
    })
    resource = dict(case, name='cross-site-resource', host=other, chain=[leaf, intermediate], http1_routes={
        '/cookie-seed': response(set_cookies('cross')),
        '/cookie-echo': response(),
        '/cookie-redirect': (b'HTTP/1.1 302 Found\r\nLocation: https://verified.https.test/cookie-return\r\n'
                             b'Cache-Control: no-store\r\nContent-Length: 0\r\nConnection: close\r\n\r\n'),
        '/cookie-navigate': response(),
    })
    return [top, resource]


def observe_cross_site(client, page, candidate):
    if candidate:
        deadline = time.monotonic() + 20
        while not Path('/tmp/cookie-cross-site.complete').is_file():
            if time.monotonic() >= deadline:
                raise TimeoutError('candidate did not finish the cookie resource requests')
            time.sleep(0.02)
    else:
        for url, response_type in [('https://verified.https.test/cookie-same', 'basic'),
                                   ('https://resource.other.test/cookie-seed', 'opaque'),
                                   ('https://resource.other.test/cookie-echo', 'opaque'),
                                   ('https://resource.other.test/cookie-redirect', 'opaque')]:
            result = client.evaluate(page, f"fetch({json.dumps(url)}, {{mode:'no-cors',credentials:'include'}}).then(r=>r.type)", timeout=5)
            if result != response_type:
                raise ValueError(f'{url}: expected {response_type}, received {result}')
    stored = client.send('Storage.getCookies')['cookies']
    return sorted((cookie['name'], cookie['value'], cookie.get('partitionKey', {}).get('topLevelSite'),
                   cookie.get('partitionKey', {}).get('hasCrossSiteAncestor')) for cookie in stored)


def compare_cross_site(reference, candidate, blocked):
    expected = [
        ['verified.https.test', '/cookie-top', []],
        ['verified.https.test', '/cookie-same', ['strict=top; lax=top; none=top; chip=top']],
        ['resource.other.test', '/cookie-seed', []],
        ['resource.other.test', '/cookie-echo', ['chip=cross' if blocked else 'none=cross; chip=cross']],
        ['resource.other.test', '/cookie-redirect', ['chip=cross' if blocked else 'none=cross; chip=cross']],
        ['verified.https.test', '/cookie-return', ['strict=top; lax=top; none=top; chip=top']],
        ['resource.other.test', '/cookie-navigate', [] if blocked else ['none=cross']],
    ]
    for peer in [reference, candidate]:
        actual = [entry for entry in peer['request_cookies'] if entry[1].startswith('/cookie-')]
        if actual != expected:
            raise ValueError(f'expected cross-site cookie requests {expected}, received {actual}')
    want = reference['observed']['verified']['cookie_cross_site']
    got = candidate['observed']['verified']['cookie_cross_site']
    cross = [['chip', 'cross', 'https://https.test', True]]
    if not blocked:
        cross.append(['none', 'cross', None, None])
    if [item for item in want if item[1] == 'cross'] != cross or got != want:
        raise ValueError(f'expected stored cross-site cookies {cross}, Hydrogen returned {want}, candidate returned {got}')
    print(f'Cross-site request headers and stored cookie keys matched Hydrogen with third-party blocking {blocked}.')


def observe(client, page, host, now):
    results = {}
    url = f'https://{host}/app/read'
    partition = {'topLevelSite': 'https://https.test', 'hasCrossSiteAncestor': False}

    def call(label, method, params=None, session=page, *, error=False):
        try:
            result = client.send(method, params, session=session)
        except CdpError as exc:
            if not error:
                raise
            result = exc.error
        else:
            if error:
                raise ValueError(f'{label}: expected a protocol error, received {result}')
        results[label] = result
        return result

    def names(label, method, expected, params=None, session=page):
        result = call(label, method, params, session)
        if method == 'Network.getCookies':
            result['cookies'].sort(key=lambda cookie: (cookie['name'], cookie['domain'], cookie['path']))
        actual = [cookie['name'] for cookie in result['cookies']]
        if actual != expected:
            raise ValueError(f'{label}: expected cookie names {expected}, received {actual}')

    call('clear_initial', 'Network.clearBrowserCookies')
    plain = {'name': 'root', 'value': 'alive', 'url': url, 'httpOnly': True, 'expires': now + 86400}
    if call('set_one', 'Network.setCookie', plain) != {'success': True}:
        raise ValueError('setCookie did not set the persistent cookie')
    call('set_two', 'Network.setCookies', {'cookies': [
        {'name': 'scoped', 'value': 'path', 'url': url, 'path': '/app', 'sameSite': 'Strict', 'priority': 'High'},
        {'name': 'chip', 'value': 'partition', 'url': url, 'partitionKey': partition, 'sameSite': 'None'},
    ]})
    names('all_network', 'Network.getAllCookies', ['scoped', 'root', 'chip'])
    names('all_storage', 'Storage.getCookies', ['scoped', 'root', 'chip'], session=None)
    names('matching_urls', 'Network.getCookies', ['chip', 'root', 'scoped'], {'urls': [url, url]})
    names('other_path', 'Network.getCookies', ['chip', 'root'], {'urls': [f'https://{host}/outside']})
    call('no_location', 'Network.setCookie', {'name': 'bad', 'value': 'bad'}, error=True)
    call('wrong_name_type', 'Network.setCookie', {'name': 5, 'value': 'bad', 'url': url}, error=True)
    call('wrong_expiry_type', 'Network.setCookie', dict(plain, expires='tomorrow'), error=True)
    call('invalid_port', 'Network.setCookie', {'name': 'bad', 'value': 'bad', 'url': url, 'sourcePort': 0}, error=True)
    call('invalid_batch', 'Storage.setCookies', {'cookies': [dict(plain, name='must_not_leak'),
         {'name': 'bad', 'value': 'bad'}]}, session=None, error=True)
    call('invalid_delete', 'Network.deleteCookies', {'name': 'bad'}, error=True)
    call('unknown_context', 'Storage.getCookies', {'browserContextId': 'missing'}, session=None, error=True)
    call('delete_partition', 'Network.deleteCookies', {'name': 'chip', 'url': url, 'partitionKey': partition})
    names('after_delete', 'Network.getAllCookies', ['scoped', 'root'])
    call('storage_set', 'Storage.setCookies', {'cookies': [dict(plain, name='replacement', value='storage')]}, session=None)
    names('storage_read', 'Storage.getCookies', ['scoped', 'root', 'replacement'], session=None)
    call('storage_clear', 'Storage.clearCookies', session=None)
    names('empty', 'Network.getAllCookies', [])
    batch = [dict(plain, name=f'bundle_{index:03}') for index in range(160)]
    call('large_batch', 'Storage.setCookies', {'cookies': batch}, session=None)
    names('large_batch_read', 'Storage.getCookies', [cookie['name'] for cookie in batch], session=None)
    call('network_clear', 'Network.clearBrowserCookies')
    names('empty_again', 'Storage.getCookies', [], session=None)
    return results
