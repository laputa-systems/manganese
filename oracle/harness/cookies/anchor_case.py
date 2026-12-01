"""The fixed cookie set the frozen-browser anchor and the source-harness record share.

Persistent cookies are classified as persistent rather than compared by expiry instant because
the browser runs on the host clock while the harness runs from the Unix epoch. Every cookie names
its SameSite value because the DevTools protocol cannot report the unspecified value.
"""

import wire

ORIGIN = 'https://cookies.test/'
MAX_AGE = 30 * 86400

HTTP_COOKIES = (
    'anchor_http=alpha; Path=/; Secure; HttpOnly; SameSite=Lax',
    f'anchor_persist=beta; Path=/; Secure; SameSite=Strict; Max-Age={MAX_AGE}',
    f'anchor_domain=gamma; Domain=cookies.test; Path=/; SameSite=Lax; Max-Age={MAX_AGE}',
)

SCRIPT_COOKIE = f'anchor_script=delta; Path=/; SameSite=Lax; Max-Age={MAX_AGE}'

SAME_SITE = {-1: 'Unspecified', 0: 'None', 1: 'Lax', 2: 'Strict'}
PRIORITY = {0: 'Low', 1: 'Medium', 2: 'High'}
SCHEME = {0: 'Unset', 1: 'NonSecure', 2: 'Secure'}


def cdp_cookies(expires):
    return [
        {'name': 'anchor_low', 'value': 'one', 'url': 'https://cookies.test:8443/app', 'path': '/app',
         'secure': True, 'httpOnly': False, 'sameSite': 'Lax', 'priority': 'Low', 'expires': expires,
         'sourceScheme': 'Secure', 'sourcePort': 8443,
         'line': f'anchor_low=one; Path=/app; Secure; SameSite=Lax; Priority=Low; Max-Age={MAX_AGE}'},
        {'name': 'anchor_cdp_domain', 'value': 'two', 'domain': '.cookies.test', 'path': '/',
         'secure': False, 'httpOnly': False, 'sameSite': 'Lax', 'priority': 'High', 'expires': expires,
         'sourceScheme': 'NonSecure', 'sourcePort': 80,
         'line': f'anchor_cdp_domain=two; Domain=.cookies.test; Path=/; SameSite=Lax; Priority=High; Max-Age={MAX_AGE}'},
        {'name': 'anchor_partitioned', 'value': 'three', 'url': ORIGIN,
         'secure': True, 'httpOnly': False, 'sameSite': 'None', 'priority': 'Medium', 'expires': expires,
         'sourceScheme': 'Secure', 'sourcePort': 443,
         'partitionKey': {'topLevelSite': 'https://top.test', 'hasCrossSiteAncestor': True},
         'line': f'anchor_partitioned=three; Path=/; Secure; SameSite=None; Partitioned; Max-Age={MAX_AGE}'},
        {'name': 'anchor_cdp_session', 'value': 'four', 'url': ORIGIN,
         'secure': True, 'httpOnly': False, 'sameSite': 'Lax', 'priority': 'Medium',
         'sourceScheme': 'Secure', 'sourcePort': 443,
         'line': 'anchor_cdp_session=four; Path=/; Secure; SameSite=Lax'},
        {'name': 'anchor_elsewhere', 'value': 'five', 'url': 'https://other.test/',
         'secure': True, 'httpOnly': False, 'sameSite': 'Lax', 'priority': 'Medium', 'expires': expires,
         'sourceScheme': 'Secure', 'sourcePort': 443,
         'line': f'anchor_elsewhere=five; Path=/; Secure; SameSite=Lax; Max-Age={MAX_AGE}'},
    ]


def browser_line(cookie):
    key = cookie.get('partitionKey')
    fields = {
        'name': cookie['name'], 'value': cookie['value'], 'domain': cookie['domain'], 'path': cookie['path'],
        'expires': 'session' if cookie['session'] else 'persistent',
        'secure': int(cookie['secure']), 'httponly': int(cookie['httpOnly']),
        'samesite': cookie.get('sameSite', 'Unspecified'), 'priority': cookie['priority'],
        'scheme': cookie['sourceScheme'], 'port': cookie['sourcePort'],
        'partition': f"{key['topLevelSite']},{int(key['hasCrossSiteAncestor'])}" if key else 'none',
    }
    return ' '.join(f'{name}={value}' for name, value in fields.items())


def harness_line(text):
    fields = {}
    for part in text.split(' '):
        name, _, value = part.partition('=')
        fields[name] = value
    partition = fields['partition']
    if partition != '-':
        site, _, ancestor = partition.rpartition(':')
        partition = f'{bytes.fromhex(site).decode()},{ancestor}'
    else:
        partition = 'none'
    fields = {
        'name': bytes.fromhex(fields['name']).decode(), 'value': bytes.fromhex(fields['value']).decode(),
        'domain': bytes.fromhex(fields['domain']).decode(), 'path': bytes.fromhex(fields['path']).decode(),
        'expires': 'session' if fields['expiry'] == '0' else 'persistent',
        'secure': fields['secure'], 'httponly': fields['httponly'],
        'samesite': SAME_SITE[int(fields['samesite'])], 'priority': PRIORITY[int(fields['priority'])],
        'scheme': SCHEME[int(fields['scheme'])], 'port': fields['port'], 'partition': partition,
    }
    return ' '.join(f'{name}={value}' for name, value in fields.items())


def record():
    operations = [wire.insert(ORIGIN, line, 'http', None, 0, 3) for line in HTTP_COOKIES]
    operations.append(wire.insert(ORIGIN, SCRIPT_COOKIE, 'script', None, 0, 3))
    for cookie in cdp_cookies(0):
        key = None
        if 'partitionKey' in cookie:
            partition = cookie['partitionKey']
            key = (partition['topLevelSite'], partition['hasCrossSiteAncestor'])
        url = cookie.get('url', 'http://cookies.test/' if cookie['sourceScheme'] == 'NonSecure' else ORIGIN)
        operations.append(wire.insert(url, cookie['line'], 'other', key, 0, 3))
    operations.append(wire.get(ORIGIN, 1, 3, 0))
    operations.append(wire.get_all())
    return wire.record(operations)
