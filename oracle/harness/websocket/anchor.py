import base64
import json
import pathlib
import struct
import subprocess
import sys

root = pathlib.Path(__file__).resolve().parents[3]
sys.path.insert(0, str(root / 'oracle/launch'))
sys.path.insert(0, str(root / 'oracle/harness/websocket'))
import launch
from cases import accept, close_frame, compressor, deflate, frame
from observation import canonical_frames, canonical_head, field, parse_request
from wire import encode

ORACLE = root / '.work/tmp/websocket/oracle'
NET_HEADERS = {'host', 'connection', 'pragma', 'cache-control', 'upgrade', 'origin', 'sec-websocket-version', 'user-agent',
               'accept-encoding', 'accept-language', 'sec-websocket-key', 'sec-websocket-extensions', 'sec-websocket-protocol'}


def harness(record):
    process = subprocess.Popen([str(ORACLE)], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    process.stdin.write(b'MGB1')
    process.stdin.flush()
    if process.stdout.read(4) != b'MGB1':
        raise RuntimeError('harness wrote an invalid protocol header')
    process.stdin.write(struct.pack('>I', len(record)) + record)
    process.stdin.flush()
    output = process.stdout.read(struct.unpack('>I', process.stdout.read(4))[0])
    process.stdin.close()
    if process.wait():
        raise RuntimeError('harness failed')
    return output


def parse_output(output):
    result = {'lines': [], 'head': b'', 'frames': []}
    rest = output
    while rest:
        line, _, rest = rest.partition(b'\n')
        if line.startswith(b'head '):
            size = int(line.split()[1])
            result['head'] = rest[:size]
            rest = rest[size + 1:]
        elif line.startswith(b'frame ') or line.startswith(b'payload ') or line.startswith(b'badframe '):
            result['frames'].append(line.decode('latin-1'))
        else:
            result['lines'].append(line.decode('latin-1'))
    return result


def main():
    if not ORACLE.is_file():
        raise SystemExit(f'{ORACLE} is missing; run make websocket-harness')
    run_dir = launch.new_run_dir('websocket-anchor', 'headless')
    archive = launch.resolve_archive(run_dir, 'x86_64', None, None)
    session = launch.open_session(run_dir, archive)
    browser = None
    try:
        _, browser = session.start_browser('headless')
        output = session.sidecar(['python3', '-B', '/websocket/anchor-sidecar.py'], {root / 'oracle/harness/websocket': '/websocket:ro'}, timeout=600)
        (run_dir / 'observed.json').write_text(output)
        shutdown = session.probe('--close')
        if not shutdown.get('shutdown', {}).get('ok') or browser.wait(timeout=15) != 0:
            raise RuntimeError('browser shutdown failed')
    finally:
        if browser is not None and browser.poll() is None:
            browser.kill()
            browser.wait()
        session.close()
    observed = json.loads(output)
    captured = observed['captured']
    if 'request' not in captured or 'frames' not in captured:
        raise SystemExit('the frozen browser completed no WebSocket handshake')
    request = base64.b64decode(captured['request'])
    frames = base64.b64decode(captured['frames'])
    method, target, headers, _ = parse_request(request)
    host = field(headers, b'host').decode('latin-1')
    protocols = [value.strip() for value in field(headers, b'sec-websocket-protocol').decode('latin-1').split(',') if value.strip()]
    caller = [(key.decode('latin-1'), value.decode('latin-1')) for key, value in headers if key.decode('latin-1') not in NET_HEADERS]
    record = encode({
        'url': f'ws://{host}{target}',
        'origin': field(headers, b'origin').decode('latin-1'),
        'user_agent': '',
        'accept_language': field(headers, b'accept-language').decode('latin-1'),
        'subprotocols': protocols,
        'headers': [('User-Agent', field(headers, b'user-agent').decode('latin-1'))] + caller,
        'segments': [accept([('Sec-WebSocket-Extensions', 'permessage-deflate')] + ([('Sec-WebSocket-Protocol', protocols[0])] if protocols else [])),
                     frame(True, 1, deflate(b'server', compressor()), rsv1=True), close_frame(3000, b'bye')],
        'actions': [('send', True, 1, b'hello'), ('send', True, 2, b'\x01\x02\x03'), ('close', 3000, b'bye')],
        'end': 'close',
    })
    harnessed = parse_output(harness(record))
    failures = []
    expected_head = canonical_head(request)
    if harnessed['head'] != expected_head:
        failures.append(f'opening request differs\n  browser {expected_head!r}\n  harness {harnessed["head"]!r}')
    expected_frames = canonical_frames(frames)
    if harnessed['frames'] != expected_frames:
        failures.append(f'client frames differ\n  browser {expected_frames!r}\n  harness {harnessed["frames"]!r}')
    if observed['result'] != 'close 3000 bye':
        failures.append(f'page close result is {observed["result"]!r}, not close 3000 bye')
    drop = [line for line in harnessed['lines'] if line.startswith('drop ')]
    if drop != ['drop 1 3000']:
        failures.append(f'harness close result is {drop!r}, not [drop 1 3000]')
    for failure in failures:
        print(failure, file=sys.stderr)
    if failures:
        raise SystemExit(f'anchor {len(failures)} checks failed')
    print('anchor 1/1: opening request, client frames and close result through the SOCKS5 egress agree with the source harness')


if __name__ == '__main__':
    main()
