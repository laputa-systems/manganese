"""Compare document redirect hops, request identity and the committed target with the frozen browser."""

import json

import fixture


def redirect(status: str, location: str) -> bytes:
    return f'HTTP/1.1 {status}\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n'.encode('ascii')


def main() -> None:
    cases, policy, trust, moment = fixture.sample()
    template = cases[0]
    first = template['host']
    second = 'destination.https.test'
    intermediate = template['chain'][1]
    invalid, disallowed = 'invalid.https.test', 'disallowed.https.test'
    leaf = fixture.issue(second, template['key'], intermediate, names=[('dns', host) for host in (second, invalid, disallowed)],
                         nb=moment - fixture.DAY, na=moment + fixture.DAY)
    start, middle, final = f'https://{first}/dir/start', f'https://{first}/step?q=1', f'https://{second}/done'
    template.update(path='/dir/start', http1_routes={
        '/dir/start': redirect('302 Found', '../step?q=1'),
        '/step?q=1': redirect('307 Temporary Redirect', final),
    })
    cases.append({**template, 'name': 'loop', 'host': second, 'chain': [leaf, intermediate],
                  'path': '/loop', 'http1_routes': {'/loop': redirect('301 Moved Permanently', '/loop')}})
    for name, host, location in [('invalid', invalid, 'http://['), ('disallowed', disallowed, 'file:///document')]:
        cases.append({**template, 'name': name, 'host': host, 'chain': [leaf, intermediate],
                      'path': '/start', 'http1_routes': {'/start': redirect('302 Found', location)}})
    result = fixture.run(cases, policy, trust, label='document-redirects', pinned_time=moment, capture_network=True)
    raw = json.loads(result['output'])
    for name in ('verified', 'loop', 'invalid', 'disallowed'):
        obs = raw['observed'][name]
        messages = raw['network'][name]
        requests = [m['params'] for m in messages if m['method'] == 'Network.requestWillBeSent']
        heads = [m['params']['response'] for m in messages if m['method'] == 'Network.responseReceived']
        reply = obs['navigate']
        if not requests or not reply.get('frameId') or not reply.get('loaderId') or reply['isDownload']:
            raise ValueError(f'{name}: invalid navigation result {reply}')
        if any(r['frameId'] != reply['frameId'] or r['loaderId'] != reply['loaderId']
               or r['requestId'] != reply['loaderId'] for r in requests):
            raise ValueError(f'{name}: request identity changed across a redirect')
        if name == 'verified':
            hops = [(r['request']['url'], r.get('redirectResponse', {}).get('url'),
                     r.get('redirectResponse', {}).get('status')) for r in requests]
            expected = [(start, None, None), (middle, start, 302), (final, middle, 307)]
            if (hops != expected or [(h['url'], h['status']) for h in heads] != [(final, 200)]
                    or obs['target_url'] != final or obs['error'] != 'OK' or 'errorText' in reply):
                raise ValueError(f'{name}: {hops}, {heads}, {obs}')
        else:
            count, error = {'loop': (20, 'net::ERR_TOO_MANY_REDIRECTS'), 'invalid': (1, 'net::ERR_INVALID_REDIRECT'),
                            'disallowed': (1, 'net::ERR_UNSAFE_REDIRECT')}[name]
            terminal = [m['params'] for m in messages if m['method'] == 'Network.loadingFailed']
            if (reply.get('errorText') != error or obs['error'] != error or len(requests) != count or heads
                    or len(terminal) != 1 or terminal[0]['requestId'] != reply['loaderId']
                    or terminal[0]['errorText'] != error or terminal[0]['canceled']):
                raise ValueError(f'{name}: {len(requests)} requests, {heads}, {obs}, {terminal}')
        print(f'{name}: {len(requests)} document requests, {obs["error"]}')


if __name__ == '__main__':
    main()
