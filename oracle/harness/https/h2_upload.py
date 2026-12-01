"""Record an HTML form's fixed-length H2 POST through the frozen browser."""

import json
from pathlib import Path
from tempfile import TemporaryDirectory

import fixture
from h2_goaway import BODY, HEAD
from h2_navigation import PREFACE, first_headers
from netlog import NETLOG, OUT, component


def main() -> None:
    cases, policy, trust, moment = fixture.sample()
    cases[0]['path'] = '/witness'
    cases[0]['post_value'] = 'manganese h2+proof'
    cases[0]['h2_response'] = [(1, 4, HEAD.hex()), (0, 1, BODY.hex())]
    result = fixture.run(cases, policy, trust, label='https-h2-upload', pinned_time=moment,
                         http2_cases=('verified',), capture_network=True, bypass_cache=False)
    observed = json.loads(result['output'])
    methods = [
        event['params']['request']['method']
        for event in observed['network']['verified'] if event['method'] == 'Network.requestWillBeSent'
    ]
    comparison = result['evidence']['comparisons'][0]
    wire = bytes.fromhex(observed['http2']['verified'])
    if (not wire.startswith(PREFACE) or methods != ['POST'] or comparison['browser'].get('error') != 'OK'
            or len(comparison['socks_connect']) != 1):
        raise SystemExit(f'unexpected POST result: {comparison}, methods={methods}')
    frames = wire[len(PREFACE):]
    request_flags, data_frames = None, []
    while len(frames) >= 9:
        end = 9 + int.from_bytes(frames[:3], 'big')
        if end > len(frames):
            raise SystemExit('partial HTTP/2 frame')
        kind, flags = frames[3:5]
        stream = int.from_bytes(frames[5:9], 'big')
        if stream == 1 and kind == 1:
            request_flags = flags
        if stream == 1 and kind == 0:
            data_frames.append((flags, frames[9:end]))
        frames = frames[end:]
    if request_flags is None or request_flags & 1 or data_frames != [(1, b'note=manganese+h2%2Bproof')]:
        raise SystemExit(f'unexpected upload: HEADERS flags={request_flags}, DATA={data_frames}')
    body = data_frames[0][1]
    h1 = fixture.run(cases, policy, trust, label='https-h1-upload', pinned_time=moment,
                     capture_network=True, bypass_cache=False, extra=(f'--log-net-log={NETLOG}',))
    comparison = h1['evidence']['comparisons'][0]
    if comparison['browser'].get('error') != 'OK' or not comparison['socks_connect']:
        raise SystemExit(f'unexpected H1 POST result: {comparison}')
    log = json.loads((h1['run_dir'] / 'downloads' / 'netlog.json').read_text())
    types = {value: name for name, value in log['constants']['logEventTypes'].items()}
    sources = {value: name for name, value in log['constants']['logSourceType'].items()}
    for event in log['events']:
        event['type'] = types[event['type']]
        event['source']['type'] = sources[event['source']['type']]
    members = component(log['events'], 'https://verified.https.test/witness')
    requests = [event['params'] for event in log['events']
                if event['source']['id'] in members and event['type'] == 'HTTP_TRANSACTION_SEND_REQUEST_HEADERS']
    if len(requests) != 1 or requests[0]['line'] != 'POST /witness HTTP/1.1\r\n':
        raise SystemExit(f'unexpected H1 request headers: {requests}')
    head = '\n'.join([requests[0]['line'].removesuffix('\r\n'), *requests[0]['headers']]) + '\n'
    outputs = {
        'browser-h2-post.body': body,
        'browser-h2-post.headers': (first_headers(wire).hex() + '\n').encode('ascii'),
        'browser-h1-post.headers': head.encode('ascii'),
    }
    for name, data in outputs.items():
        output = OUT.parent / 'wire' / name
        with TemporaryDirectory(dir=output.parent, prefix=f'.{output.name}.') as directory:
            staged = Path(directory) / name
            staged.write_bytes(data)
            staged.replace(output)
    print(f'POST /witness: {body!r}, END_STREAM on DATA')


if __name__ == '__main__':
    main()
