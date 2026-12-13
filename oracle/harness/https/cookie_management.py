"""Compare CDP cookie mutations and observations through the live browser store."""

from collections.abc import Iterator
import json
from pathlib import Path
import time

from cdp import Cdp, CdpError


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


def malformed_cases(url: str, host: str, now: float) -> Iterator[tuple[str, str, object]]:
    cookie = {'name': 'sentinel', 'value': 'changed', 'url': url}
    partition = {'topLevelSite': 'https://https.test', 'hasCrossSiteAncestor': False}
    fields: dict[str, dict[str, object]] = {
        'name_type': {'name': 7},
        'value_type': {'value': []},
        'url_type': {'url': False},
        'domain_type': {'domain': []},
        'path_type': {'path': {}},
        'secure_type': {'secure': 'true'},
        'http_only_type': {'httpOnly': 1},
        'same_site_type': {'sameSite': 1},
        'expiry_type': {'expires': 'tomorrow'},
        'priority_type': {'priority': True},
        'source_scheme_type': {'sourceScheme': []},
        'source_port_type': {'sourcePort': 3.5},
        'same_site_enum': {'sameSite': 'strict'},
        'same_site_none_insecure': {'sameSite': 'None', 'url': f'http://{host}/app/read'},
        'priority_enum': {'priority': 'urgent'},
        'source_scheme_enum': {'sourceScheme': 'unknown'},
        'insecure_source_scheme': {'sourceScheme': 'NonSecure'},
        'source_port_low': {'sourcePort': -2},
        'source_port_high': {'sourcePort': 65536},
        'source_port_mismatch': {'url': f'https://{host}:444/', 'sourcePort': 443},
        'source_port_unspecified': {'url': f'https://{host}:444/', 'sourcePort': -1},
        'expiry_negative': {'expires': -1e100},
        'expiry_zero': {'expires': 0},
        'expiry_past': {'expires': now - 86400},
        'expiry_huge': {'expires': 1e100},
        'url_invalid': {'url': 'not a URL'},
        'url_scheme': {'url': 'file:///tmp/cookie'},
        'url_host_missing': {'url': 'https://'},
        'url_explicit_port': {'url': f'https://{host}:444/'},
        'location_empty': {'url': '', 'domain': ''},
        'domain_space': {'domain': 'bad domain.test'},
        'domain_slash': {'domain': 'bad.test/path'},
        'domain_dot_slash': {'domain': '.bad.test/path'},
        'domain_port': {'domain': 'bad.test:444'},
        'domain_credentials': {'domain': 'user@bad.test'},
        'domain_unrelated': {'domain': '.unrelated.test'},
        'name_oversized': {'name': 'n' * 4097},
        'value_oversized': {'value': 'v' * 4097},
        'size_boundary': {'value': 'v' * (4096 - len(cookie['name']))},
        'name_control': {'name': 'bad\u0001name'},
        'value_control': {'value': 'bad\r\nvalue'},
        'value_nul': {'value': 'bad\u0000value'},
        'path_control': {'path': '/bad\tpath'},
        'path_newline': {'path': '/bad\npath'},
        'path_nul': {'path': '/bad\u0000path'},
        'path_semicolon': {'path': '/bad;path'},
        'expiry_null': {'expires': None},
        'partition_type': {'partitionKey': []},
        'partition_empty': {'partitionKey': {}},
        'partition_no_ancestor': {'partitionKey': {'topLevelSite': partition['topLevelSite']}},
        'partition_no_site': {'partitionKey': {'hasCrossSiteAncestor': False}},
        'partition_site_type': {'partitionKey': dict(partition, topLevelSite=7)},
        'partition_ancestor_type': {'partitionKey': dict(partition, hasCrossSiteAncestor=0)},
        'partition_site_invalid': {'partitionKey': dict(partition, topLevelSite='bogus')},
        'partition_site_opaque': {'partitionKey': dict(partition, topLevelSite='data:text/plain,x')},
        'partition_site_file': {'partitionKey': dict(partition, topLevelSite='file:///tmp')},
        'partition_site_file_host': {'partitionKey': dict(partition, topLevelSite='file://server/path')},
        'partition_site_ftp': {'partitionKey': dict(partition, topLevelSite='ftp://sub.top.test/path')},
        'partition_site_websocket': {'partitionKey': dict(partition, topLevelSite='wss://top.test')},
        'partition_site_filesystem': {'partitionKey': dict(partition, topLevelSite=f'filesystem:https://{host}/temporary/file')},
        'partition_site_filesystem_invalid': {'partitionKey': dict(partition, topLevelSite=f'filesystem:https://{host}/')},
        'partition_site_blob': {'partitionKey': dict(partition, topLevelSite=f'blob:https://{host}/token')},
        'partition_site_empty': {'partitionKey': dict(partition, topLevelSite='')},
        'partition_site_path': {'partitionKey': dict(partition, topLevelSite=f'https://{host}/path')},
    }
    inputs = {label: {**cookie, **field} for label, field in fields.items()}
    inputs.update(no_name={'value': cookie['value'], 'url': url}, no_value={'name': cookie['name'], 'url': url})
    for label, params in inputs.items():
        yield f'network_set_{label}', 'Network.setCookie', params
    for domain in ('Network', 'Storage'):
        method = f'{domain}.setCookies'
        prefix = f'{domain.lower()}_batch'
        for label, params in [('no_cookies', {}), ('cookies_type', {'cookies': 'bad'}),
                              ('item_type', {'cookies': [cookie, 'bad']})]:
            yield f'{prefix}_{label}', method, params
        for label, params in inputs.items():
            yield f'{prefix}_{label}', method, {'cookies': [cookie, params]}
        yield f'{prefix}_invalid_last', method, {'cookies': [
            *(dict(cookie, name=f'batch_{index}') for index in range(33)), inputs['value_control'],
        ]}
    for label, params in [('type', {'urls': url}), ('item_type', {'urls': [url, 7]}),
                          ('invalid', {'urls': ['not a URL']}), ('mixed', {'urls': [url, 'file:///tmp/cookie']}),
                          ('empty', {'urls': []})]:
        yield f'network_get_urls_{label}', 'Network.getCookies', params
    for label, params in [('no_name', {'url': url}), ('name_type', {'name': 7, 'url': url}),
                          ('url_only', {'name': cookie['name'], 'url': url}),
                          ('no_location', {'name': cookie['name']}), ('location_empty', {'name': cookie['name'], 'url': '', 'domain': ''}),
                          ('url_invalid', {'name': cookie['name'], 'url': 'bad URL'}),
                          ('url_scheme', {'name': cookie['name'], 'url': 'file:///tmp/cookie'}),
                          ('domain_type', {'name': cookie['name'], 'domain': []}),
                          ('domain_invalid', {'name': cookie['name'], 'domain': 'bad domain.test'}),
                          ('path_type', {'name': cookie['name'], 'url': url, 'path': 0})]:
        yield f'network_delete_{label}', 'Network.deleteCookies', params
    for label, field in fields.items():
        if label.startswith('partition_'):
            yield f'network_delete_{label}', 'Network.deleteCookies', {'name': cookie['name'], 'url': url, **field}
    for method in ('Network.getAllCookies', 'Network.clearBrowserCookies'):
        yield f'{method}_unknown_parameter', method, {'unknown': {'cookies': 7}}
    for method in ('Storage.getCookies', 'Storage.setCookies', 'Storage.clearCookies'):
        for label, context in [('context_type', 7), ('context_unknown', 'missing'), ('context_empty', '')]:
            params: dict[str, object] = {'browserContextId': context}
            if method == 'Storage.setCookies':
                params['cookies'] = [cookie]
            yield f'{method}_{label}', method, params
    for method in ('Network.setCookie', 'Network.setCookies', 'Network.getCookies', 'Network.getAllCookies',
                   'Network.deleteCookies', 'Network.clearBrowserCookies',
                   'Storage.getCookies', 'Storage.setCookies', 'Storage.clearCookies'):
        yield f'{method}_params_array', method, [7]
        yield f'{method}_params_scalar', method, 7


def cookie_rows(result: dict[str, object]) -> list[dict[str, object]]:
    rows = result.get('cookies')
    if not isinstance(rows, list) or any(not isinstance(row, dict) for row in rows):
        raise ValueError('expected a cookie list in the CDP reply')
    return rows


def observe_malformed(client: Cdp, page: str, url: str, host: str, now: float) -> dict[str, object]:
    observed = {}
    for label, method, params in malformed_cases(url, host, now):
        client.send('Network.clearBrowserCookies', session=page)
        client.send('Network.setCookie', {'name': 'sentinel', 'value': 'original', 'url': url}, session=page)
        if method == 'Network.deleteCookies':
            client.send('Network.setCookie', {'name': 'sentinel', 'value': 'partitioned', 'url': url,
                        'partitionKey': {'topLevelSite': 'https://https.test', 'hasCrossSiteAncestor': False}}, session=page)
        before = client.send('Storage.getCookies')
        start = time.time()
        try:
            reply = client.send(method, params, session=None if method.startswith('Storage.') else page)
        except CdpError as exc:
            reply = {'error': exc.error}
        end = time.time()
        if method == 'Network.getCookies' and 'error' not in reply:
            cookie_rows(reply).sort(key=lambda cookie: (str(cookie['name']), str(cookie['domain']), str(cookie['path'])))
        after = client.send('Storage.getCookies')
        if 'error' in reply and after != before:
            raise ValueError(f'{label}: rejected command changed the cookie store')
        if label.endswith('_expiry_huge'):
            for cookie in cookie_rows(after):
                expiry = cookie['expires']
                if cookie['session'] is False and isinstance(expiry, (int, float)) and start + 400 * 86400 <= expiry <= end + 400 * 86400:
                    cookie['expires'] = '400 days after setting'
        observed[label] = {'reply': reply, 'store': after}
    return observed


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
    results.update(observe_malformed(client, page, url, host, now))
    return results
