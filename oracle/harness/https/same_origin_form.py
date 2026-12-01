"""Capture a user-activated same-origin form submission through the frozen browser."""

import json
from pathlib import Path
from tempfile import TemporaryDirectory

import fixture
from h2_navigation import PREFACE
from netlog import NETLOG, OUT, component


def main() -> None:
    cases, policy, trust, moment = fixture.sample()
    cases[0].update(path='/witness', post_value='manganese h2+proof', same_origin_form=True)
    outputs = {}
    for protocol in ('h1', 'h2'):
        result = fixture.run(cases, policy, trust, label=f'https-{protocol}-same-origin-form',
                             pinned_time=moment, http2_cases=('verified',) if protocol == 'h2' else (),
                             capture_network=True, bypass_cache=False, extra=(f'--log-net-log={NETLOG}',))
        observed = json.loads(result['output'])
        comparison = result['evidence']['comparisons'][0]
        network = observed['network']['verified']
        methods = [event['params']['request']['method'] for event in network if event['method'] == 'Network.requestWillBeSent']
        gestures = [event['params']['hasUserGesture'] for event in network if event['method'] == 'Network.requestWillBeSent']
        protocols = [event['params']['response']['protocol'] for event in network if event['method'] == 'Network.responseReceived']
        if (comparison['browser'].get('error') != 'OK' or methods != ['POST'] or gestures != [True]
                or protocols != [('h2' if protocol == 'h2' else 'http/1.1')]):
            raise SystemExit(f'unexpected {protocol} form: {comparison}, methods={methods}, gestures={gestures}, protocols={protocols}')
        log = json.loads((result['run_dir'] / 'downloads' / 'netlog.json').read_text())
        types = {value: name for name, value in log['constants']['logEventTypes'].items()}
        sources = {value: name for name, value in log['constants']['logSourceType'].items()}
        for event in log['events']:
            event['type'] = types[event['type']]
            event['source']['type'] = sources[event['source']['type']]
        members = component(log['events'], 'https://verified.https.test/witness')
        requests = [event['params'] for event in log['events'] if event['source']['id'] in members
                    and event['type'] == ('HTTP_TRANSACTION_HTTP2_SEND_REQUEST_HEADERS' if protocol == 'h2'
                                          else 'HTTP_TRANSACTION_SEND_REQUEST_HEADERS')
                    and (event['params']['headers'][0] == ':method: POST' if protocol == 'h2'
                         else event['params']['line'] == 'POST /witness HTTP/1.1\r\n')]
        if len(requests) != 1:
            raise SystemExit(f'unexpected {protocol} request headers: {requests}')
        if protocol == 'h2':
            uploads = observed.get('h2_uploads', {}).get('verified')
            if uploads != [{'stream': 3, 'body': b'note=manganese+h2%2Bproof'.hex()}] or len(comparison['socks_connect']) != 1:
                raise SystemExit(f'unexpected H2 upload or connection: {uploads}, {comparison}')
            wire = bytes.fromhex(observed['http2']['verified'])
            if not wire.startswith(PREFACE):
                raise SystemExit('missing H2 preface')
            frames = wire[len(PREFACE):]
            streams = []
            while frames:
                if len(frames) < 9:
                    raise SystemExit('partial H2 frame header')
                end = 9 + int.from_bytes(frames[:3], 'big')
                if end > len(frames):
                    raise SystemExit('partial H2 frame')
                if frames[3] == 1:
                    if not frames[4] & 4:
                        raise SystemExit('continued H2 headers')
                    streams.append(int.from_bytes(frames[5:9], 'big'))
                frames = frames[end:]
            if streams != [1, 3]:
                raise SystemExit(f'unexpected H2 request streams: {streams}')
            outputs['browser-h2-same-origin-form.headers'] = '\n'.join(requests[0]['headers']) + '\n'
            outputs['browser-h2-same-origin-form.wire'] = observed['http2']['verified'] + '\n'
        else:
            outputs['browser-h1-same-origin-form.headers'] = requests[0]['line'].removesuffix('\r\n') + '\n' + '\n'.join(requests[0]['headers']) + '\n'
    for name, content in outputs.items():
        output = OUT.parent / 'wire' / name
        with TemporaryDirectory(dir=output.parent, prefix=f'.{output.name}.') as directory:
            staged = Path(directory) / name
            staged.write_bytes(content.encode('ascii'))
            staged.replace(output)
    print('Same-origin form: H1 and H2 POST headers and live H2 connection captured')


if __name__ == '__main__':
    main()
