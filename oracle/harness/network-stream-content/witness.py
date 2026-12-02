"""Observe Network.streamResourceContent on controlled document responses."""

import argparse
import base64
from contextlib import ExitStack
import http.server
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
from threading import Event, Thread
from time import monotonic, sleep

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
from cdp import Cdp, CdpError
from witness_signals import run_interruptible

PREFIX = b'buffered prefix: alpha beta gamma\n'
SUFFIX = b'live suffix: delta epsilon zeta\n'
TAIL = b'final tail\n'


class Streaming:
    def __init__(self, truncated: bool = False) -> None:
        self.prefix = Event()
        self.suffix = Event()
        self.finish = Event()
        self.truncated = truncated


class Origin(http.server.ThreadingHTTPServer):
    def __init__(self) -> None:
        super().__init__(('127.0.0.1', 0), Handler)
        self.streams: dict[str, Streaming] = {}


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'

    def do_GET(self) -> None:
        stream = self.server.streams.get(self.path)
        if stream is None:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header('Content-Type', 'text/plain')
        self.send_header('X-Content-Type-Options', 'nosniff')
        self.send_header('Cache-Control', 'no-store')
        self.send_header('Content-Length', str(len(PREFIX) + len(SUFFIX) + len(TAIL) + (1 if stream.truncated else 0)))
        self.send_header('Connection', 'close')
        self.end_headers()
        self.wfile.flush()
        if not stream.prefix.wait(10):
            return
        self.wfile.write(PREFIX)
        self.wfile.flush()
        if not stream.suffix.wait(10):
            return
        self.wfile.write(SUFFIX)
        self.wfile.flush()
        if not stream.finish.wait(10):
            return
        self.wfile.write(TAIL)
        self.wfile.flush()
        self.close_connection = True

    def log_message(self, *_args: object) -> None:
        pass


def call(client: Cdp, session: str, request: str) -> dict[str, object]:
    try:
        return client.send('Network.streamResourceContent', {'requestId': request}, session, timeout=5)
    except CdpError as error:
        return {'error': error.error}


def data_phase(client: Cdp, session: str, request: str, expected: bytes, streamed: bool) -> None:
    length = 0
    data = bytearray()
    while length < len(expected):
        event = client.wait_event('Network.dataReceived', session, timeout=5)
        if event['requestId'] != request:
            continue
        chunk_length = event['dataLength']
        if chunk_length <= 0 or event['encodedDataLength'] != 0:
            raise ValueError(f'unexpected data lengths: {event}')
        if streamed:
            chunk = base64.b64decode(event['data'], validate=True)
            if len(chunk) != chunk_length:
                raise ValueError(f'data length differs: {event}')
            data.extend(chunk)
        elif 'data' in event:
            raise ValueError(f'unexpected streamed data: {event}')
        length += chunk_length
    if length != len(expected) or (streamed and data != expected):
        raise ValueError(f'data phase differs: length={length}, data={data!r}')


def expect_call(client: Cdp, session: str, request: str, expected: dict[str, object]) -> None:
    actual = call(client, session, request)
    if actual != expected:
        raise ValueError(f'stream call: expected {expected}, got {actual}')


def buffered(data: bytes) -> dict[str, object]:
    return {'bufferedData': base64.b64encode(data).decode('ascii')}


def expect_end(client: Cdp, session: str, request: str, failed: bool) -> None:
    method = 'Network.loadingFailed' if failed else 'Network.loadingFinished'
    while True:
        event = client.wait_event(method, session, timeout=5)
        if event['requestId'] == request:
            break
    if failed and (event['errorText'], event['canceled'], event['type']) != ('net::ERR_CONTENT_LENGTH_MISMATCH', False, 'Document'):
        raise ValueError(f'unexpected failure: {event}')


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog='Example: python3 -B oracle/harness/network-stream-content/witness.py /path/to/browser/chrome. Ctrl-C releases peers and exits by SIGINT.')
    parser.add_argument('chrome', type=Path, nargs='?', help='pinned Hydrogen browser executable')
    parser.add_argument('--candidate', action='store_true', help='read the candidate DevTools address from stdin')
    args = parser.parse_args()
    if args.candidate == (args.chrome is not None):
        parser.error('supply a Hydrogen browser or --candidate')
    with ExitStack() as cleanup:
        origin = Origin()
        cleanup.callback(origin.server_close)
        worker = Thread(target=origin.serve_forever)
        worker.start()
        cleanup.callback(worker.join)
        cleanup.callback(origin.shutdown)
        if args.candidate:
            print(origin.server_port, flush=True)
            client = Cdp.connect(sys.stdin.readline().strip())
            cleanup.callback(client.close)
            exercise(client, origin, cleanup)
            return
        browser = args.chrome.resolve(strict=True)
        profile = cleanup.enter_context(tempfile.TemporaryDirectory(dir=ROOT / '.work/tmp'))
        process = subprocess.Popen([browser, '--headless', '--no-sandbox', '--disable-gpu', '--no-proxy-server',
                                    '--remote-debugging-port=0', f'--user-data-dir={profile}', 'about:blank'],
                                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True,
                                   env={**os.environ, 'LD_LIBRARY_PATH': str(browser.parent / 'lib')})
        def stop_browser() -> None:
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGTERM)
            process.wait(timeout=10)
        cleanup.callback(stop_browser)
        active = Path(profile) / 'DevToolsActivePort'
        deadline = monotonic() + 20
        while not active.exists():
            if process.poll() is not None or monotonic() >= deadline:
                raise RuntimeError('browser did not start')
            sleep(.05)
        port, path = active.read_text().splitlines()[:2]
        client = Cdp(f'ws://127.0.0.1:{port}{path}')
        cleanup.callback(client.close)
        exercise(client, origin, cleanup)


def exercise(client: Cdp, origin: Origin, cleanup: ExitStack) -> None:
    page = client.page()
    client.send('Network.enable', session=page)
    missing = {'error': {'code': -32602, 'message': 'Request with the provided ID does not exists'}}
    finished = {'error': {'code': -32602, 'message': 'Request with the provided ID has already finished loading'}}
    expect_call(client, page, 'unknown', missing)
    target = client.send('Target.getTargetInfo', session=page)['targetInfo']['targetId']
    second = client.send('Target.attachToTarget', {'targetId': target, 'flatten': True})['sessionId']
    client.send('Network.enable', session=second)
    for name in ['early', 'buffered', 'failure', 'multi']:
        stream = Streaming(truncated=name == 'failure')
        cleanup.callback(stream.prefix.set)
        cleanup.callback(stream.suffix.set)
        cleanup.callback(stream.finish.set)
        origin.streams['/' + name] = stream
        navigation = client.send('Page.navigate', {'url': f'http://127.0.0.1:{origin.server_port}/{name}'}, page, timeout=5)
        request = navigation['loaderId']
        while True:
            response = client.wait_event('Network.responseReceived', page, timeout=5)
            if response['requestId'] == request:
                break
        if name == 'early':
            expect_call(client, page, request, buffered(b''))
            expect_call(client, page, request, buffered(b''))
            stream.prefix.set()
            data_phase(client, page, request, PREFIX, True)
        else:
            stream.prefix.set()
            data_phase(client, page, request, PREFIX, False)
            if name == 'multi':
                data_phase(client, second, request, PREFIX, False)
            expect_call(client, page, request, buffered(PREFIX))
            expect_call(client, page, request, buffered(PREFIX))
        stream.suffix.set()
        data_phase(client, page, request, SUFFIX, True)
        if name == 'multi':
            data_phase(client, second, request, SUFFIX, False)
            expect_call(client, second, request, buffered(PREFIX + SUFFIX))
        expect_call(client, page, request, buffered(PREFIX + SUFFIX))
        stream.finish.set()
        data_phase(client, page, request, TAIL, True)
        if name == 'multi':
            data_phase(client, second, request, TAIL, True)
        expect_end(client, page, request, stream.truncated)
        expect_call(client, page, request, buffered(PREFIX + SUFFIX + TAIL) if stream.truncated else finished)
        print(json.dumps({'case': name, 'result': 'matched'}), flush=True)
    client.send('Browser.close', timeout=5)


if __name__ == '__main__':
    run_interruptible(main)
