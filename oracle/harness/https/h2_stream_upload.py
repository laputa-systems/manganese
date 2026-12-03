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


def check_redirect_and_early_response() -> None:
    for status in (301, 302):
        cases, policy, trust, moment = fixture.sample()
        block = b'\x00\x07:status\x03' + str(status).encode() + b'\x00\x08location\x06/after'
        cases[0].update(path=PATH, stream_chunks=CHUNKS, stream_bootstrap_default=True,
                        h2_response=[(1, 5, block.hex())])
        result = fixture.run(cases, policy, trust, label=f'https-h2-stream-redirect-{status}', pinned_time=moment,
                             http2_cases=('verified',), capture_network=True, bypass_cache=False)
        observed = json.loads(result['output'])
        network = observed['network']['verified']
        methods = [event['params']['request']['method'] for event in network if event['method'] == 'Network.requestWillBeSent']
        error = observed['observed']['verified'].get('error')
        if error != 'net::ERR_INVALID_ARGUMENT' or methods != ['POST']:
            raise SystemExit(f'unexpected {status} streamed redirect: error={error}, methods={methods}')
        print(f'{status} streamed POST: {error}, no redirected request')

    for close_after, drain, expected in ((35, False, 'timeout'), (2, False, 'net::ERR_CONNECTION_RESET'),
                                         (2, True, 'net::ERR_CONNECTION_CLOSED')):
        cases, policy, trust, moment = fixture.sample()
        cases[0].update(path=PATH, stream_chunks=['first'], stream_pending=True,
                        stream_early_close_secs=close_after, stream_early_drain=drain)
        result = fixture.run(cases, policy, trust, label=f'https-h2-stream-early-{close_after}-{drain}', pinned_time=moment,
                             http2_cases=('verified',), capture_network=True, bypass_cache=False)
        observed = json.loads(result['output'])
        browser = observed['observed']['verified']
        methods = [event['method'] for event in observed['network']['verified']]
        actual = 'timeout' if browser.get('timeout') else browser.get('error')
        peer = observed['http2_server']['verified']
        if (actual != expected or 'Network.responseReceived' in methods
                or not peer.get('early') or peer.get('stream', 0) <= 0 or peer['stream'] % 2 != 1
                or (close_after == 2 and (peer.get('peeked', 0) <= 0 or peer.get('upload') != b'first'.hex()
                                         or peer.get('prior_upload') != ''))
                or (drain and peer.get('drained', 0) < peer.get('peeked', 0))):
            raise SystemExit(f'unexpected early response: browser={browser}, methods={methods}, peer={peer}')
        print(f'early H2 response with upload pending, peer closes after {close_after}s, drained={drain}: {actual}')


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
    check_redirect_and_early_response()


if __name__ == '__main__':
    main()
