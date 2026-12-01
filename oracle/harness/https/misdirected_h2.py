"""Verify that the frozen browser retries an HTTP/1.1 421 over HTTP/2."""

import json

import fixture
from h2_navigation import first_headers


def main():
    cases, policy, trust, moment = fixture.sample()
    cases[0]['misdirected_h2'] = True
    result = fixture.run(cases, policy, trust, label='https-misdirected-h2', pinned_time=moment,
                         capture_network=True, bypass_cache=False)
    comparison = result['evidence']['comparisons'][0]
    observed = json.loads(result['output'])
    events = observed['network']['verified']
    responses = [
        (event['params']['response']['status'], event['params']['response']['protocol'])
        for event in events if event['method'] == 'Network.responseReceived'
    ]
    if (comparison['browser'].get('error') != 'OK' or len(comparison['socks_connect']) != 2
            or comparison['handshakes'] != ['handshake completed'] * 2 or responses != [(200, 'h2')]):
        raise SystemExit(f'unexpected retry: {comparison}, responses={responses}')
    first_headers(bytes.fromhex(observed['http2']['verified']))
    print('HTTP/1.1 421 -> fresh verified TLS -> H2 200, two SOCKS CONNECTs')


if __name__ == '__main__':
    main()
