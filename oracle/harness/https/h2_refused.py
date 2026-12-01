"""Pin the frozen browser's retry limit and stream reuse after REFUSED_STREAM."""

import json

import fixture
from h2_navigation import PREFACE


def request_streams(wire: bytes) -> list[int]:
    if not wire.startswith(PREFACE):
        raise SystemExit('the connection did not send an H2 preface')
    frames, streams = wire[len(PREFACE):], []
    while frames:
        end = 9 + int.from_bytes(frames[:3], 'big')
        if len(frames) < 9 or end > len(frames):
            raise SystemExit('received a partial H2 frame')
        if frames[3] == 1:
            streams.append(int.from_bytes(frames[5:9], 'big'))
        frames = frames[end:]
    return streams


def main():
    sample, policy, trust, moment = fixture.sample()
    template = sample[0]
    tests = {'refused-twice': (2, 'OK'), 'refused-thrice': (3, 'net::ERR_HTTP2_SERVER_REFUSED_STREAM')}
    cases = []
    for name, (refusals, _) in tests.items():
        host = f'{name}.https.test'
        leaf = fixture.issue(host, template['key'], template['chain'][1], names=[('dns', host)],
                             nb=moment - fixture.DAY, na=moment + fixture.DAY)
        cases.append({**template, 'name': name, 'host': host, 'chain': [leaf, template['chain'][1]], 'h2_refusals': refusals})
    result = fixture.run(cases, policy, trust, label='https-h2-refused', pinned_time=moment,
                         http2_cases=tuple(tests), capture_network=True, bypass_cache=False)
    observed = json.loads(result['output'])
    for comparison in result['evidence']['comparisons']:
        name = comparison['name']
        expected = tests[name][1]
        received = comparison['browser'].get('error')
        streams = request_streams(bytes.fromhex(observed['http2'][name]))
        responses = [
            (event['params']['response']['status'], event['params']['response']['protocol'])
            for event in observed['network'][name] if event['method'] == 'Network.responseReceived'
        ]
        if (received != expected or streams != [1, 3, 5] or len(comparison['socks_connect']) != 1
                or comparison['handshakes'] != ['handshake completed']
                or responses != ([(200, 'h2')] if expected == 'OK' else [])):
            raise SystemExit(f'unexpected refusal result: {comparison}, streams={streams}, responses={responses}')
        print(f'{name}: one verified connection, streams {streams}, {received}')


if __name__ == '__main__':
    main()
