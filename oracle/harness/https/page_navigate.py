"""Compare document navigation replies with their actual request and terminal Network events."""

import json

import fixture
from h2_body_errors import PREFIX, TERMINATIONS
from network import navigation


def http1(status: str, headers: bytes, body: bytes = b'') -> bytes:
    return (f'HTTP/1.1 {status}\r\nConnection: close\r\n'.encode('ascii') + headers
            + f'Content-Length: {len(body)}\r\n\r\n'.encode('ascii') + body)


def document_cases():
    cases, policy, trust, moment = fixture.sample()
    template = cases[0]
    cases.append({**template, 'name': 'mismatch', 'host': 'mismatch.https.test'})
    intermediate = template['chain'][1]
    html = b'<!doctype html><link rel="icon" href="data:,"><p>' + b'content ' * 100 + b'</p>'
    peers = {
        'verified-h2': {},
        'reset': {'h2_response': PREFIX, 'h2_after_headers': [TERMINATIONS['reset-cancel']]},
        'no-content': {'http1_response': b'HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n'},
        'reset-content': {'http1_response': http1('205 Reset Content', b'')},
        'attachment': {'http1_response': http1('200 OK', b'Content-Type: application/octet-stream\r\n'
                                                b'Content-Disposition: attachment; filename="sample.bin"\r\n', b'probe')},
        'multiple-choices': {'http1_response': http1('300 Multiple Choices', b'Content-Type: text/html\r\n', html)},
        'missing-location': {'http1_response': http1('302 Found', b'Content-Type: text/html\r\n', html)},
        'not-modified': {'http1_response': http1('304 Not Modified', b'Content-Type: text/html\r\n')},
        'missing-document': {'http1_response': http1('404 Not Found', b'Content-Type: text/html\r\n', html)},
        'server-error': {'http1_response': http1('500 Internal Server Error', b'Content-Type: text/html\r\n', html)},
    }
    hosts = [f'{name}.https.test' for name in peers]
    leaf = fixture.issue(hosts[0], template['key'], intermediate, names=[('dns', host) for host in hosts],
                         nb=moment - fixture.DAY, na=moment + fixture.DAY)
    cases.extend({**template, 'name': name, 'host': host, 'chain': [leaf, intermediate], **response}
                 for (name, response), host in zip(peers.items(), hosts, strict=True))
    template['supersede'] = True
    return cases, policy, trust, moment


def main() -> None:
    cases, policy, trust, moment = document_cases()
    result = fixture.run(cases, policy, trust, label='https-page-navigate', pinned_time=moment,
                         capture_network=True, http2_cases=('verified-h2', 'reset'))
    raw = json.loads(result['output'])
    for case in cases:
        name = case['name']
        url = f"https://{case['host']}/"
        messages = raw['network'][name]
        request = navigation(messages, url)
        frame, loader = request['frameId'], request['loaderId']
        if not frame or not loader or frame == loader or request['requestId'] != loader:
            raise SystemExit(f'{name}: invalid document request identifiers')
        expected = {'frameId': frame, 'loaderId': loader, 'isDownload': name == 'attachment'}
        if name == 'mismatch':
            expected['errorText'] = 'net::ERR_CERT_COMMON_NAME_INVALID'
        elif name in ('no-content', 'reset-content', 'attachment', 'not-modified'):
            expected['errorText'] = 'net::ERR_ABORTED'
        if name == 'not-modified' and any(m['method'] == 'Network.responseReceived' for m in messages):
            raise SystemExit('an unsolicited 304 supplied a document response')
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
        if name != 'mismatch':
            expected_url = 'about:blank' if 'errorText' in expected else url
            actual_url = raw['observed'][name]['target_url']
            if actual_url != expected_url:
                raise SystemExit(f'{name}: expected target URL {expected_url}, received {actual_url}')
        print(f'{name}: Page.navigate {reply.get("errorText", "OK")}, network {terminal}')


if __name__ == '__main__':
    main()
