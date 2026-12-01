"""Compare document navigation replies with their actual request and terminal Network events."""

import json

import fixture
from h2_body_errors import PREFIX, TERMINATIONS
from network import navigation


def main() -> None:
    cases, policy, trust, moment = fixture.sample()
    template = cases[0]
    cases.append({**template, 'name': 'mismatch', 'host': 'mismatch.https.test'})
    host = 'reset.https.test'
    intermediate = template['chain'][1]
    leaf = fixture.issue(host, template['key'], intermediate, names=[('dns', host)],
                         nb=moment - fixture.DAY, na=moment + fixture.DAY)
    cases.append({**template, 'name': 'reset', 'host': host, 'chain': [leaf, intermediate],
                  'h2_response': PREFIX, 'h2_after_headers': [TERMINATIONS['reset-cancel']]})
    template['supersede'] = True
    result = fixture.run(cases, policy, trust, label='https-page-navigate', pinned_time=moment,
                         capture_network=True, http2_cases=('reset',))
    raw = json.loads(result['output'])
    for case in cases:
        name = case['name']
        url = f"https://{case['host']}/"
        messages = raw['network'][name]
        request = navigation(messages, url)
        frame, loader = request['frameId'], request['loaderId']
        if not frame or not loader or frame == loader or request['requestId'] != loader:
            raise SystemExit(f'{name}: invalid document request identifiers')
        expected = {'frameId': frame, 'loaderId': loader, 'isDownload': False}
        if name == 'mismatch':
            expected['errorText'] = 'net::ERR_CERT_COMMON_NAME_INVALID'
        reply = raw['observed'][name]['navigate']
        if reply != expected:
            raise SystemExit(f'{name}: expected navigation reply {expected}, received {reply}')
        if case.get('supersede'):
            aborted = raw['observed'][name]['superseded']['result']
            previous = aborted.get('loaderId')
            if (not previous or previous == loader or aborted !=
                    {'frameId': frame, 'loaderId': previous, 'isDownload': False, 'errorText': 'net::ERR_ABORTED'}):
                raise SystemExit(f'{name}: unexpected reply for the replaced navigation: {aborted}')
        terminal = raw['observed'][name]['error']
        expected_error = 'net::ERR_HTTP2_PROTOCOL_ERROR' if name == 'reset' else expected.get('errorText', 'OK')
        if terminal != expected_error:
            raise SystemExit(f'{name}: expected network result {expected_error}, received {terminal}')
        print(f'{name}: Page.navigate {reply.get("errorText", "OK")}, network {terminal}')


if __name__ == '__main__':
    main()
