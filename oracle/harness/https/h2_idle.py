"""Observe the frozen browser's connection frames at idle shutdown."""

import json

import fixture


def main():
    cases, policy, trust, moment = fixture.sample()
    result = fixture.run(cases, policy, trust, label='https-h2-idle', pinned_time=moment,
                         http2_cases=('verified',), bypass_cache=False, observe_idle_shutdown=True)
    comparison = result['evidence']['comparisons'][0]
    observed = json.loads(result['output'])['idle_shutdown']
    if comparison['browser'].get('error') != 'OK' or len(comparison['socks_connect']) != 1:
        raise SystemExit(f'expected a single completed H2 navigation: {comparison}')
    if (not observed['closed'] or not observed['ping_ack'] or not observed['during_shutdown']
            or {1, 3, 7}.intersection(observed['frames'])):
        raise SystemExit(f'unexpected frames before idle close: {observed}')
    print('H2 navigation -> PING ACK -> idle socket EOF, no RST_STREAM or GOAWAY')


if __name__ == '__main__':
    main()
