"""Measure terminal CDP transfer sizes for controlled frozen H2 responses."""

import json
from pathlib import Path
from tempfile import TemporaryDirectory

import fixture
from netlog import OUT

FIRST = b'<link rel="icon" href="data:,">'
LAST = b'<p>ok</p>'
CONTENT_LENGTH = str(len(FIRST) + len(LAST)).encode('ascii')
BLOCK = (b'\x88\x00\x0econtent-length' + bytes([len(CONTENT_LENGTH)]) + CONTENT_LENGTH
         + b'\x00\x0ccontent-type\x09text/html')
RESPONSES = {
    'plain': (111, [(1, 4, BLOCK), (0, 0, FIRST), (0, 1, LAST)]),
    'padded': (111, [(1, 4, BLOCK), (0, 8, b'\x03' + FIRST + b'\x00' * 3), (0, 1, LAST)]),
    'continued': (105, [(1, 0, BLOCK[:6]), (9, 4, BLOCK[6:]), (0, 0, FIRST), (0, 1, LAST)]),
}


def main():
    sample, policy, trust, moment = fixture.sample()
    template = sample[0]
    cases = []
    for name, (_, response) in RESPONSES.items():
        host = f'{name}.https.test'
        leaf = fixture.issue(host, template['key'], template['chain'][1], names=[('dns', host)],
                             nb=moment - fixture.DAY, na=moment + fixture.DAY)
        cases.append({**template, 'name': name, 'host': host, 'chain': [leaf, template['chain'][1]],
                      'h2_response': [(kind, flags, payload.hex()) for kind, flags, payload in response]})
    result = fixture.run(cases, policy, trust, label='https-h2-transfer', pinned_time=moment,
                         http2_cases=tuple(RESPONSES), capture_network=True, bypass_cache=False)
    observed = json.loads(result['output'])
    lines = []
    for case in result['evidence']['comparisons']:
        name = case['name']
        network = observed['network'][name]
        protocols = [event['params']['response']['protocol'] for event in network if event['method'] == 'Network.responseReceived']
        lengths = [event['params']['encodedDataLength'] for event in network if event['method'] == 'Network.loadingFinished']
        expected, _ = RESPONSES[name]
        if case['browser'].get('error') != 'OK' or protocols != ['h2'] or lengths != [expected]:
            raise SystemExit(f'unexpected result: {case}, protocols={protocols}, lengths={lengths}')
        wire = observed['http2_server'][name]['frames']
        lines.append(f'{name}|{lengths[0]}|{"".join(wire)}')
        print(f'{name}: encodedDataLength={lengths[0]}, frame bytes={[len(frame) // 2 for frame in wire]}')
    output = OUT.parent / 'cdp' / 'browser-h2-transfer.txt'
    with TemporaryDirectory(dir=output.parent, prefix=f'.{output.name}.') as directory:
        staged = Path(directory) / output.name
        staged.write_text('\n'.join(lines) + '\n', encoding='ascii')
        staged.replace(output)


if __name__ == '__main__':
    main()
