"""Record an HTML form's fixed-length H2 POST through the frozen browser."""

import json
from pathlib import Path
from tempfile import TemporaryDirectory

import fixture
from h2_navigation import PREFACE
from netlog import OUT


def main():
    cases, policy, trust, moment = fixture.sample()
    cases[0]['path'] = '/witness'
    cases[0]['post_value'] = 'manganese h2+proof'
    result = fixture.run(cases, policy, trust, label='https-h2-upload', pinned_time=moment,
                         http2_cases=('verified',), capture_network=True, bypass_cache=False)
    observed = json.loads(result['output'])
    methods = [
        event['params']['request']['method']
        for event in observed['network']['verified'] if event['method'] == 'Network.requestWillBeSent'
    ]
    comparison = result['evidence']['comparisons'][0]
    wire = bytes.fromhex(observed['http2']['verified'])
    if not wire.startswith(PREFACE) or methods != ['POST'] or comparison['browser'].get('error') != 'OK':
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
    output = OUT.parent / 'wire' / 'browser-h2-post.body'
    with TemporaryDirectory(dir=output.parent, prefix=f'.{output.name}.') as directory:
        staged = Path(directory) / output.name
        staged.write_bytes(body)
        staged.replace(output)
    print(f'POST /witness: {body!r}, END_STREAM on DATA')


if __name__ == '__main__':
    main()
