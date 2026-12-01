"""Check what the frozen browser replays after a fixed-body H2 POST."""

import json

import fixture
from h2_goaway import BODY, HEAD


TESTS = {
    'post-refused': ({'h2_refusals': 1}, [1, 3], 1, 'h2', 'OK'),
    'post-goaway': ({'h2_goaways': 1}, [1, 1], 2, 'h2', 'OK'),
    'post-http1-required': ({'h2_end': 'http1_required'}, [1], 2, 'http/1.1', 'OK'),
    'post-eof': ({'h2_end': 'eof'}, [1], 1, None, 'net::ERR_CONNECTION_CLOSED'),
}
FORM_VALUE = 'manganese h2+proof'
FORM_BODY = b'note=manganese+h2%2Bproof'
PAGE = (b'HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: '
        + str(len(BODY)).encode('ascii') + b'\r\n\r\n' + BODY)


def main():
    sample, policy, trust, moment = fixture.sample()
    template = sample[0]
    cases = []
    for name, (script, _, _, _, _) in TESTS.items():
        host = f'{name}.https.test'
        leaf = fixture.issue(host, template['key'], template['chain'][1], names=[('dns', host)],
                             nb=moment - fixture.DAY, na=moment + fixture.DAY)
        cases.append({**template, **script, 'name': name, 'host': host, 'path': '/witness',
                      'chain': [leaf, template['chain'][1]], 'post_value': FORM_VALUE,
                      'h2_response': [(1, 4, HEAD.hex()), (0, 1, BODY.hex())]})
    result = fixture.run(cases, policy, trust, label='https-h2-upload-replay', pinned_time=moment,
                         http2_cases=tuple(TESTS), capture_network=True, bypass_cache=False, page=PAGE)
    observed = json.loads(result['output'])
    for comparison in result['evidence']['comparisons']:
        name = comparison['name']
        _, streams, connects, protocol, error = TESTS[name]
        uploads = observed['h2_uploads'][name]
        expected = [{'stream': stream, 'body': FORM_BODY.hex()} for stream in streams]
        responses = [
            (event['params']['response']['status'], event['params']['response']['protocol'])
            for event in observed['network'][name] if event['method'] == 'Network.responseReceived'
        ]
        if (comparison['browser'].get('error') != error or uploads != expected
                or len(comparison['socks_connect']) != connects
                or comparison['handshakes'] != ['handshake completed'] * connects
                or responses != ([(200, protocol)] if protocol else [])):
            raise SystemExit(f'unexpected POST replay: {comparison}, uploads={uploads}, responses={responses}')
        if protocol == 'http/1.1':
            fallback = observed['http1_fallback'][name]
            expected_fallback = {'alpn': 'http/1.1', 'request_line': 'POST /witness HTTP/1.1', 'body': FORM_BODY.hex()}
            if fallback != expected_fallback:
                raise SystemExit(f'unexpected HTTP/1.1 replay: {fallback}')
        print(f'{name}: {connects} verified connections, H2 upload streams {streams}, {error}')


if __name__ == '__main__':
    main()
