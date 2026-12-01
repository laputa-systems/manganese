"""Capture the frozen browser's NetLog for one verified HTTPS navigation.

The navigation is the shared HTTPS fixture's verified case through the SOCKS5 egress, with the
browser started on --log-net-log into its writable Downloads directory. The events under the
navigation's request are normalized like the http1 capture, so one comparison reads both.
Writes crates/asm-headless-fetch/data/netlog/browser-https.netlog.
"""

import json
import pathlib
import re
import sys

root = pathlib.Path(__file__).resolve().parents[3]
sys.path.insert(0, str(root / 'oracle/harness/https'))
import fixture

OUT = root / 'crates/asm-headless-fetch/data/netlog/browser-https.netlog'
NETLOG = '/home/browser/Downloads/netlog.json'
HEADER = '# type|phase|source|order|key=value;key=value'
PORT_KEYS = ('address', 'address_list', 'proxy_info', 'proxy_chain', 'host', 'ip_end_point', 'local_address',
             'remote_address', 'transport_info')
DROP_KEYS = ('byte_count', 'bytes', 'certificate', 'certificates', 'debug', 'source_dependency',
             'source_dependency_ids', 'time', 'tick_count', 'start_time', 'end_time')
PORT = re.compile(r'(?<=:)\d{2,5}(?=[\s\],}]|$)')


def escape(text):
    return text.replace('\\', '\\\\').replace('|', '\\p').replace(';', '\\s').replace('=', '\\e').replace('\r', '\\r').replace('\n', '\\n')


def render_event(event, ordinals, counts):
    key = (event['source']['type'], event['source']['id'])
    if key not in ordinals:
        counts[event['source']['type']] = counts.get(event['source']['type'], 0) + 1
        ordinals[key] = counts[event['source']['type']]
    params = []
    for name, value in sorted((event.get('params') or {}).items()):
        if name in DROP_KEYS:
            continue
        values = value if isinstance(value, list) else [value]
        for index, item in enumerate(values):
            field = f'{name}.{index}' if isinstance(value, list) else name
            if isinstance(item, bool):
                params.append(f'{field}={"true" if item else "false"}')
            elif isinstance(item, int):
                params.append(f'{field}={item}')
            elif isinstance(item, str):
                text = PORT.sub('port', item) if name in PORT_KEYS else item
                params.append(f'{field}={escape(text)}')
    return '|'.join([event['type'], event['phase'], event['source']['type'], str(ordinals[key]), ';'.join(sorted(params))])


def component(events, url):
    controllers = [
        event['source']['id'] for event in events
        if event['type'] == 'HTTP_STREAM_JOB_CONTROLLER' and (event.get('params') or {}).get('url') == url
    ]
    if not controllers:
        raise SystemExit(f'the NetLog names no job controller for {url}')
    controller = controllers[0]
    requests = [
        event['params']['source_dependency']['id'] for event in events
        if event['type'] == 'HTTP_STREAM_JOB_CONTROLLER_BOUND'
        and event['source']['id'] == controller
        and event['params']['source_dependency']['type'] == 1
    ]
    if len(requests) != 1:
        raise SystemExit(f'{url}: the controller is bound to {len(requests)} requests')
    members = {controller, requests[0]}
    while True:
        linked = {
            event['params']['source_dependency']['id'] for event in events
            if event['source']['id'] in members
            and isinstance((event.get('params') or {}).get('source_dependency'), dict)
        } - members
        if not linked:
            break
        members |= linked
    return members


def normalize(path, url):
    log = json.loads(path.read_text())
    events = log['events']
    if events and isinstance(events[0]['type'], int):
        types = {value: name for name, value in log['constants']['logEventTypes'].items()}
        sources = {value: name for name, value in log['constants']['logSourceType'].items()}
        phases = {value: name for name, value in log['constants']['logEventPhase'].items()}
        for event in events:
            event['type'] = types[event['type']]
            event['phase'] = phases[event['phase']]
            event['source']['type'] = sources[event['source']['type']]
    members = component(events, url)
    ordinal, counts = {}, {}
    return [render_event(event, ordinal, counts) for event in events if event['source']['id'] in members]


def main():
    cases, policy, trust, moment = fixture.sample()
    result = fixture.run(cases, policy, trust, label='https-netlog', pinned_time=moment,
                         extra=(f'--log-net-log={NETLOG}',))
    url = f"https://{cases[0]['host']}{cases[0].get('path', '/')}"
    run_dir = pathlib.Path(result['evidence']['run_dir'])
    captured = run_dir / 'downloads' / 'netlog.json'
    if not captured.is_file():
        raise SystemExit(f'the browser wrote no NetLog at {NETLOG}; the run is in {run_dir}')
    lines = normalize(captured, url)
    OUT.parent.mkdir(parents=True, exist_ok=True)
    staged = OUT.with_name('.' + OUT.name)
    staged.write_text('\n'.join([HEADER, f'# case browser-https {url}', *lines]) + '\n')
    staged.replace(OUT)
    print(f'{url}: {len(lines)} events, {sum(event.startswith("SSL_") for event in lines)} SSL events')


if __name__ == '__main__':
    main()
