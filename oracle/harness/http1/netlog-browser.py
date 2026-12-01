"""Capture the frozen browser's NetLog for one SOCKS5 HTTP/1 navigation.

The navigation is the http1 anchor's basic case, run by anchor-sidecar.py, and the browser is
launched with --log-net-log into its writable Downloads directory, which needs no extra mount. The
events under the navigation's URL_REQUEST are normalized like the source harness's capture, so one
comparison reads both. Writes crates/asm-headless-fetch/data/netlog/browser-http1.netlog.
"""

import base64
import json
import pathlib
import sys

root = pathlib.Path(__file__).resolve().parents[3]
sys.path.insert(0, str(root / 'oracle/launch'))
import launch

OUT = root / 'crates/asm-headless-fetch/data/netlog/browser-http1.netlog'
NETLOG = '/home/browser/Downloads/netlog.json'
HEADER = '# type|phase|source|order|key=value;key=value'
RESPONSE = b'HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 5\r\n\r\nhello'
PORT_KEYS = ('address', 'address_list', 'proxy_info', 'proxy_chain', 'host', 'ip_end_point', 'local_address',
             'remote_address', 'transport_info')
DROP_KEYS = ('byte_count', 'bytes', 'certificate', 'certificates', 'debug', 'source_dependency',
             'source_dependency_ids', 'time', 'tick_count', 'start_time', 'end_time')


def case():
    return {
        'name': 'basic', 'kind': 'navigate', 'host': 'c01.http1.test', 'port': 80, 'path': '/',
        'response': base64.b64encode(RESPONSE).decode(), 'end': 'hang', 'body': 'payload', 'page': None,
    }


PORT = __import__('re').compile(r'(?<=:)\d{2,5}(?=[\s\],}]|$)')


def strip_port(text):
    return PORT.sub('port', text)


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
                params.append(f'{field}={escape(strip_port(item) if name in PORT_KEYS else item)}')
    return '|'.join([event['type'], event['phase'], event['source']['type'], str(ordinals[key]), ';'.join(sorted(params))])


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
    ordinal, counts = {}, {}
    return [render_event(event, ordinal, counts) for event in events if event['source']['id'] in members]


def main():
    sidecar_cases = [case()]
    url = f"http://{sidecar_cases[0]['host']}{sidecar_cases[0]['path']}"
    run_dir = launch.new_run_dir('http1-netlog', 'headless')
    archive = launch.resolve_archive(run_dir, 'x86_64', None, None)
    session = launch.open_session(run_dir, archive)
    browser = None
    try:
        _, browser = session.start_browser('headless', extra=(f'--log-net-log={NETLOG}',))
        session.sidecar(['python3', '-B', '/http1/anchor-sidecar.py', json.dumps(sidecar_cases)], {root / 'oracle/harness/http1': '/http1:ro'}, timeout=300)
        shutdown = session.probe('--close')
        if not shutdown.get('shutdown', {}).get('ok') or browser.wait(timeout=15) != 0:
            raise SystemExit('browser shutdown failed')
    finally:
        if browser is not None and browser.poll() is None:
            browser.kill()
            browser.wait()
        session.close()
    captured = run_dir / 'downloads' / 'netlog.json'
    if not captured.is_file():
        raise SystemExit(f'the browser wrote no NetLog at {NETLOG}; the run left {sorted(p.name for p in (run_dir / "downloads").iterdir())}')
    lines = normalize(captured, url)
    OUT.parent.mkdir(parents=True, exist_ok=True)
    staged = OUT.with_name('.' + OUT.name)
    staged.write_text('\n'.join([HEADER, f'# case browser-http1 {url}', *lines]) + '\n')
    staged.replace(OUT)
    print(f'{url}: {len(lines)} events, {sum(event.startswith("HTTP_TRANSACTION") for event in lines)} transaction events')


if __name__ == '__main__':
    main()
