"""Pin terminal H2 errors reported by the frozen browser."""

import fixture


def main():
    sample, policy, trust, moment = fixture.sample()
    template = sample[0]
    cases = []
    expected = {'cancel': 'net::ERR_HTTP2_PROTOCOL_ERROR', 'eof': 'net::ERR_CONNECTION_CLOSED'}
    for name in expected:
        host = f'{name}.https.test'
        leaf = fixture.issue(host, template['key'], template['chain'][1], names=[('dns', host)],
                             nb=moment - fixture.DAY, na=moment + fixture.DAY)
        cases.append({**template, 'name': name, 'host': host, 'chain': [leaf, template['chain'][1]], 'h2_end': name})
    result = fixture.run(cases, policy, trust, label='https-h2-errors', pinned_time=moment,
                         http2_cases=tuple(expected), bypass_cache=False)
    for case in result['evidence']['comparisons']:
        error = case['browser'].get('error')
        if (error != expected[case['name']] or len(case['socks_connect']) != 1
                or case['handshakes'] != ['handshake completed']):
            raise SystemExit(f'unexpected H2 result: {case}')
        print(f"{case['name']}: {error}")


if __name__ == '__main__':
    main()
