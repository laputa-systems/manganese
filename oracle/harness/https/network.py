"""Capture the frozen browser's CDP Network events for one verified HTTPS navigation.

The navigation is the shared HTTPS fixture's verified case through the SOCKS5 egress. The sidecar
records every Network.* message for the page's document request when the run sets its capture flag,
and this script reduces that list to the event model the assembly emits: the request line, the
response head, body completion and failure, with ids, timestamps, headers, security details and
dataReceived chunk boundaries dropped. Writes
crates/asm-headless-fetch/data/cdp/browser-https.json.

Run without arguments to reproduce the capture and fail if it differs from the checked-in file; pass
--write to replace the checked-in file.
"""

import difflib
import json
import pathlib
import sys

root = pathlib.Path(__file__).resolve().parents[3]
sys.path.insert(0, str(root / 'oracle/harness/https'))
import fixture

OUT = root / 'crates/asm-headless-fetch/data/cdp/browser-https.json'
HEADER = ('# case browser-https kind=kind|method=request method|url=request url|type=resource type; '
          'responseReceived adds status|mimeType|protocol|fromDiskCache, loadingFinished adds '
          'encodedDataLength, loadingFailed adds errorText|canceled')
KINDS = ('Network.requestWillBeSent', 'Network.responseReceived', 'Network.loadingFinished', 'Network.loadingFailed')


def navigation(messages, url):
    selected = [message for message in messages
                if message['method'] == 'Network.requestWillBeSent'
                and message['params']['request']['url'] == url
                and message['params'].get('type') == 'Document']
    if len(selected) != 1:
        raise SystemExit(f'{url}: {len(selected)} document requests, want 1')
    return selected[0]['params']


def normalize(messages, url):
    request = navigation(messages, url)
    request_id = request['requestId']
    events = []
    for message in messages:
        method, params = message['method'], message['params']
        if params.get('requestId') != request_id or method not in KINDS:
            continue
        event = {'kind': method, 'method': request['request']['method'], 'url': request['request']['url'],
                 'type': request['type']}
        if method == 'Network.responseReceived':
            response = params['response']
            event.update(status=response['status'], mimeType=response['mimeType'], protocol=response['protocol'],
                         fromDiskCache=response['fromDiskCache'])
        elif method == 'Network.loadingFinished':
            event['encodedDataLength'] = params['encodedDataLength']
        elif method == 'Network.loadingFailed':
            event.update(errorText=params['errorText'], canceled=params['canceled'])
        events.append(event)
    if not events or events[0]['kind'] != 'Network.requestWillBeSent':
        raise SystemExit(f'{url}: the capture does not open with requestWillBeSent')
    return events


def render(events, url):
    lines = [HEADER, f'# case browser-https {url}']
    lines += [json.dumps(event, separators=(',', ':')) for event in events]
    return '\n'.join(lines) + '\n'


def main():
    cases, policy, trust, moment = fixture.sample()
    result = fixture.run(cases, policy, trust, label='https-network', pinned_time=moment, capture_network=True)
    url = f"https://{cases[0]['host']}{cases[0].get('path', '/')}"
    captured = json.loads(result['output'])
    events = normalize(captured['network'][cases[0]['name']], url)
    text = render(events, url)
    kinds = ', '.join(event['kind'].split('.', 1)[1] for event in events)
    if '--write' in sys.argv[1:]:
        OUT.parent.mkdir(parents=True, exist_ok=True)
        staged = OUT.with_name('.' + OUT.name)
        staged.write_text(text)
        staged.replace(OUT)
        print(f'{url}: {len(events)} events written to {OUT.relative_to(root)}: {kinds}')
        return
    checked = OUT.read_text() if OUT.is_file() else ''
    if text != checked:
        diff = difflib.unified_diff(checked.splitlines(True), text.splitlines(True),
                                    fromfile=str(OUT.relative_to(root)), tofile='reproduced')
        sys.stderr.writelines(diff)
        raise SystemExit(f'{url}: the reproduced capture differs from {OUT.relative_to(root)}')
    print(f'{url}: {len(events)} events reproduce {OUT.relative_to(root)}: {kinds}')


if __name__ == '__main__':
    main()
