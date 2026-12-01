"""Observe terminal failures after the frozen browser publishes an H2 response head."""

import json
import struct
from pathlib import Path
from tempfile import TemporaryDirectory

import fixture
from h2_goaway import BODY
from netlog import OUT

LENGTH = str(len(BODY) + 1).encode('ascii')
HEAD = (b'\x88\x00\x0econtent-length' + bytes([len(LENGTH)]) + LENGTH
        + b'\x00\x0ccontent-type\x09text/html')
PREFIX = [(1, 4, HEAD.hex()), (0, 0, BODY.hex())]
TERMINATIONS = {
    'reset-cancel': (3, 0, struct.pack('>I', 8).hex()),
    'reset-no-error': (3, 0, struct.pack('>I', 0).hex()),
    'reset-refused': (3, 0, struct.pack('>I', 7).hex()),
    'short-body': (0, 1, ''),
    'long-body': (0, 1, b'++'.hex()),
    'invalid-padding': (0, 9, b'\x01'.hex()),
}
EXPECTED = {
    'reset-cancel': ('net::ERR_HTTP2_PROTOCOL_ERROR', 0, 0),
    'reset-no-error': ('OK', 31, 93),
    'reset-refused': ('net::ERR_HTTP2_SERVER_REFUSED_STREAM', 0, 0),
    'short-body': ('OK', 31, 102),
    'long-body': ('OK', 33, 104),
    'invalid-padding': ('net::ERR_HTTP2_PROTOCOL_ERROR', 0, 0),
}


def main() -> None:
    sample, policy, trust, moment = fixture.sample()
    template = sample[0]
    cases = []
    for name, frame in TERMINATIONS.items():
        host = f'{name}.https.test'
        leaf = fixture.issue(host, template['key'], template['chain'][1], names=[('dns', host)],
                             nb=moment - fixture.DAY, na=moment + fixture.DAY)
        cases.append({**template, 'name': name, 'host': host, 'chain': [leaf, template['chain'][1]],
                      'h2_response': PREFIX, 'h2_after_headers': [frame]})
    result = fixture.run(cases, policy, trust, label='https-h2-body-errors', pinned_time=moment,
                         http2_cases=tuple(TERMINATIONS), capture_network=True, bypass_cache=False)
    observed = json.loads(result['output'])
    lines = []
    for comparison in result['evidence']['comparisons']:
        name = comparison['name']
        network = observed['network'][name]
        responses = [event['params']['response'] for event in network if event['method'] == 'Network.responseReceived']
        terminals = [event for event in network if event['method'] in ('Network.loadingFinished', 'Network.loadingFailed')]
        error = comparison['browser'].get('error')
        if (len(comparison['socks_connect']) != 1 or comparison['handshakes'] != ['handshake completed']
                or [(item['status'], item['protocol']) for item in responses] != [(200, 'h2')]
                or len(terminals) != 1):
            raise SystemExit(f'unexpected response lifecycle: {comparison}, terminal={terminals}')
        terminal = terminals[0]
        if error == 'OK':
            if terminal['method'] != 'Network.loadingFinished':
                raise SystemExit(f'{name}: the browser did not complete the response: {terminal}')
            body_size = sum(event['params']['dataLength'] for event in network if event['method'] == 'Network.dataReceived')
        else:
            if terminal['method'] != 'Network.loadingFailed' or terminal['params']['canceled']:
                raise SystemExit(f'{name}: the browser did not report a network failure: {terminal}')
            body_size = 0
        encoded_size = terminal['params'].get('encodedDataLength', 0)
        observed_result = error, body_size, encoded_size
        if observed_result != EXPECTED[name]:
            raise SystemExit(f'{name}: expected {EXPECTED[name]}, observed {observed_result}')
        wire = observed['http2_server'][name]['frames']
        lines.append(f'{name}|{error}|{body_size}|{encoded_size}|{"".join(wire)}')
        print(f'{name}: {error}, body={body_size}, encoded={encoded_size}')
    output = OUT.parent / 'cdp' / 'browser-h2-body-errors.txt'
    with TemporaryDirectory(dir=output.parent, prefix=f'.{output.name}.') as directory:
        staged = Path(directory) / output.name
        staged.write_text('\n'.join(lines) + '\n', encoding='ascii')
        staged.replace(output)


if __name__ == '__main__':
    main()
