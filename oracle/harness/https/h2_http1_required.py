"""Verify the frozen browser's HTTPS fallback after an HTTP_1_1_REQUIRED reset."""

import json

import fixture


def verify_fallback(ending):
    cases, policy, trust, moment = fixture.sample()
    cases[0]['h2_end'] = ending
    cases[0]['path'] = '/witness'
    result = fixture.run(cases, policy, trust, label='https-h2-' + ending.replace('_', '-'), pinned_time=moment,
                         http2_cases=('verified',), capture_network=True, bypass_cache=False)
    observed = json.loads(result['output'])
    comparison = result['evidence']['comparisons'][0]
    responses = [
        (event['params']['response']['status'], event['params']['response']['protocol'])
        for event in observed['network']['verified'] if event['method'] == 'Network.responseReceived'
    ]
    fallback = observed.get('http1_fallback', {}).get('verified')
    if (comparison['browser'].get('error') != 'OK' or len(comparison['socks_connect']) != 2
            or comparison['handshakes'] != ['handshake completed'] * 2
            or responses != [(200, 'http/1.1')] or fallback is None
            or fallback.get('alpn') != 'http/1.1'
            or fallback.get('request_line') != 'GET /witness HTTP/1.1'):
        raise SystemExit(f'unexpected {ending} fallback: {comparison}, responses={responses}, fallback={fallback}')
    print(f'{ending}: fresh verified TLS, ALPN={fallback["alpn"]}, HTTP/1.1 200')


if __name__ == '__main__':
    for ending in ('http1_required', 'goaway_http1_required'):
        verify_fallback(ending)
