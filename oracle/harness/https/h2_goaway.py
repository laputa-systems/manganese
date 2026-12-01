"""Verify the frozen browser's retry policy for H2 GOAWAY(NO_ERROR)."""

import json

import fixture

REFUSED = 'net::ERR_HTTP2_SERVER_REFUSED_STREAM'
BODY = b'<link rel="icon" href="data:,">'
LENGTH = str(len(BODY)).encode('ascii')
HEAD = b'\x88\x00\x0econtent-length' + bytes([len(LENGTH)]) + LENGTH + b'\x00\x0ccontent-type\x09text/html'
TESTS = {
    'goaway-twice': (2, 0, [1, 1], 3, 'OK'),
    'goaway-thrice': (3, 0, [1, 1, 1], 3, REFUSED),
    'refused-then-goaway': (2, 1, [3, 1], 2, REFUSED),
}


def main():
    sample, policy, trust, moment = fixture.sample()
    template = sample[0]
    cases = []
    for name, (goaways, refusals, _, _, _) in TESTS.items():
        host = f'{name}.https.test'
        leaf = fixture.issue(host, template['key'], template['chain'][1], names=[('dns', host)],
                             nb=moment - fixture.DAY, na=moment + fixture.DAY)
        cases.append({**template, 'name': name, 'host': host, 'chain': [leaf, template['chain'][1]],
                      'h2_goaways': goaways, 'h2_refusals': refusals,
                      'h2_response': [(1, 4, HEAD.hex()), (0, 1, BODY.hex())]})
    result = fixture.run(cases, policy, trust, label='https-h2-goaway', pinned_time=moment,
                         http2_cases=tuple(TESTS), capture_network=True, bypass_cache=False)
    observed = json.loads(result['output'])
    for comparison in result['evidence']['comparisons']:
        name = comparison['name']
        _, _, expected_streams, connections, expected = TESTS[name]
        received = comparison['browser'].get('error')
        streams = observed['h2_goaway_streams'][name]
        responses = [
            (event['params']['response']['status'], event['params']['response']['protocol'])
            for event in observed['network'][name] if event['method'] == 'Network.responseReceived'
        ]
        if (received != expected or streams != expected_streams or len(comparison['socks_connect']) != connections
                or comparison['handshakes'] != ['handshake completed'] * connections
                or responses != ([(200, 'h2')] if expected == 'OK' else [])):
            raise SystemExit(f'unexpected GOAWAY result: {comparison}, streams={streams}, responses={responses}')
        print(f'{name}: {connections} verified connections, GOAWAY on {streams}, {received}')


if __name__ == '__main__':
    main()
