"""Capture a streaming Fetch upload through the frozen browser's H2 client."""

import json
from pathlib import Path
from tempfile import TemporaryDirectory

import fixture
from h2_goaway import BODY, HEAD
from h2_navigation import PREFACE
from netlog import OUT, normalize

CHUNKS = ['first streamed bytes\n', 'second streamed bytes']
PATH = '/witness'
LOG = 'h2-stream-upload-netlog.json'


def main() -> None:
    cases, policy, trust, moment = fixture.sample()
    cases[0].update(path=PATH, stream_chunks=CHUNKS, h2_response=[(1, 4, HEAD.hex()), (0, 1, BODY.hex())])
    result = fixture.run(cases, policy, trust, label='https-h2-stream-upload', pinned_time=moment,
                         http2_cases=('verified',), capture_network=True, bypass_cache=False,
                         extra=(f'--log-net-log=/profile/{LOG}', '--net-log-capture-mode=Everything'))
    observed = json.loads(result['output'])
    comparison = result['evidence']['comparisons'][0]
    network = observed['network']['verified']
    methods = [event['params']['request']['method'] for event in network if event['method'] == 'Network.requestWillBeSent']
    protocols = [event['params']['response']['protocol'] for event in network if event['method'] == 'Network.responseReceived']
    uploads = observed.get('h2_uploads', {}).get('verified')
    expected = ''.join(CHUNKS).encode('utf-8')
    if (comparison['browser'].get('error') != 'OK' or methods != ['POST'] or protocols != ['h2']
            or uploads != [{'stream': 3, 'body': expected.hex()}] or len(comparison['socks_connect']) != 1):
        raise SystemExit(f'unexpected streamed POST: {comparison}, methods={methods}, protocols={protocols}, uploads={uploads}')

    wire = bytes.fromhex(observed['http2']['verified'])
    if not wire.startswith(PREFACE):
        raise SystemExit('no HTTP/2 preface')
    frames = wire[len(PREFACE):]
    data_flags = []
    while len(frames) >= 9:
        end = 9 + int.from_bytes(frames[:3], 'big')
        if end > len(frames):
            raise SystemExit('partial HTTP/2 frame')
        if frames[3] == 0 and int.from_bytes(frames[5:9], 'big') == 3:
            data_flags.append(frames[4])
        frames = frames[end:]
    if not data_flags or data_flags[-1] & 1 == 0:
        raise SystemExit(f'the upload did not end on DATA: {data_flags}')

    log = result['run_dir'] / 'profile' / LOG
    lines = normalize(log, f'https://verified.https.test{PATH}')
    sent = [line for line in lines
            if line.startswith('HTTP_TRANSACTION_HTTP2_SEND_REQUEST_HEADERS|') and 'headers.0=:method: POST;' in line]
    if len(sent) != 1 or 'content-length' in sent[0].lower():
        raise SystemExit(f'unexpected outgoing POST HEADERS: {sent}')
    print(f'POST {PATH}: {expected!r}, DATA flags={data_flags}, no Content-Length')

    page = (b'HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: '
            + str(len(BODY)).encode('ascii') + b'\r\n\r\n' + BODY)
    for http1_alpn in (False, True):
        cases[0]['http1_alpn'] = http1_alpn
        result = fixture.run(cases, policy, trust, label='https-h1-stream-upload', pinned_time=moment,
                             capture_network=True, bypass_cache=False, page=page)
        comparison = result['evidence']['comparisons'][0]
        error = comparison['browser'].get('error')
        if error != 'net::ERR_ALPN_NEGOTIATION_FAILED':
            raise SystemExit(f'unexpected streaming result over HTTP/1.1: {comparison}')
        if http1_alpn:
            negotiated = json.loads(result['output']).get('http1_alpn', {}).get('verified', [])
            if not negotiated or any(protocol != 'http/1.1' for protocol in negotiated):
                raise SystemExit(f'expected verified HTTP/1.1 ALPN, observed {negotiated}')
        print(f'HTTP/1.1 with {"explicit" if http1_alpn else "absent"} ALPN: {error}')
    output = OUT.parent / 'wire' / 'browser-h2-stream-upload.body'
    with TemporaryDirectory(dir=output.parent, prefix=f'.{output.name}.') as directory:
        staged = Path(directory) / output.name
        staged.write_bytes(bytes.fromhex(uploads[0]['body']))
        staged.replace(output)


if __name__ == '__main__':
    main()
