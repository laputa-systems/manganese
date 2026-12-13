"""Observe cache recovery after killing a browser during an open response."""

import argparse
import base64
from collections.abc import Iterator
from contextlib import ExitStack, contextmanager
import hashlib
import json
import os
from pathlib import Path
import selectors
import signal
import struct
import subprocess
import sys
from threading import Event, Thread
from time import monotonic, sleep

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'devtools-endpoint'))
from document_cache_restart import Cdp, browser_session, fixture, run_interruptible
import appliance

ENTITY = ''.join(chr(33 + ((index * 37 + index // 251) % 90)) for index in range(262144)).encode('ascii')
PREFIX = 65536
ETAG = '"crash-entity"'


@contextmanager
def killable_browser(browser, profile, disk, relay):
    switches = [switch for switch in appliance.HEADLESS_SWITCHES if not switch.startswith('--disk-cache-dir=')]
    args = [browser, *switches, '--no-sandbox', '--no-first-run', '--no-default-browser-check',
            '--remote-debugging-port=0', f'--user-data-dir={profile}', f'--disk-cache-dir={disk}',
            f'--proxy-server=socks5://{relay}', '--proxy-bypass-list=<-loopback>', 'about:blank']
    active_port = profile / 'DevToolsActivePort'
    active_port.unlink(missing_ok=True)
    process = subprocess.Popen(args, stdout=subprocess.DEVNULL, start_new_session=True,
                               env={**os.environ, 'LD_LIBRARY_PATH': str(browser.parent / 'lib')})
    client = None
    try:
        deadline = monotonic() + 20
        while monotonic() < deadline and process.poll() is None:
            if active_port.is_file() and (ports := active_port.read_text().splitlines()):
                client = Cdp.connect_when_ready(f'http://127.0.0.1:{ports[0]}', deadline_seconds=5)
                yield client
                return
            sleep(0.02)
        raise RuntimeError('browser did not publish its DevTools port')
    finally:
        if process.poll() is None:
            os.killpg(process.pid, signal.SIGKILL)
        process.wait(timeout=10)
        if client is not None:
            client.close()


@contextmanager
def candidate_browser(binary: Path, profile: Path, disk: Path, relay: str, *, separate_process: bool, abrupt: bool) -> Iterator[Cdp]:
    mode = '--browser-process' if separate_process else '--browser-local'
    with subprocess.Popen([binary, mode, relay, profile, disk], stdout=subprocess.PIPE, start_new_session=True) as process:
        client = None
        try:
            output = process.stdout
            if output is None:
                raise RuntimeError('the candidate endpoint is unavailable')
            with selectors.DefaultSelector() as events:
                events.register(output, selectors.EVENT_READ)
                if not events.select(15):
                    raise TimeoutError('candidate did not publish its DevTools endpoint')
                endpoint = output.readline().decode('ascii').strip()
            if not endpoint.startswith('http://127.0.0.1:'):
                raise ValueError('the candidate did not publish a loopback endpoint')
            client = Cdp.connect_when_ready(endpoint, deadline_seconds=5)
            yield client
            if not abrupt:
                client.send('Browser.close', timeout=5)
                if process.wait(timeout=10) != 0:
                    raise RuntimeError('candidate did not shut down cleanly')
        finally:
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)
            process.wait(timeout=10)
            if client is not None:
                client.close()


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog='Example: python3 -B oracle/harness/http-cache-crash/witness.py .work/tmp/crash --frozen-browser /path/to/chrome. Ctrl-C closes the browser and exits by SIGINT.')
    parser.add_argument('root', type=Path, help='fresh scratch directory')
    parser.add_argument('--frozen-browser', type=Path, help='extracted Hydrogen chrome executable')
    parser.add_argument('--candidate', type=Path, help='network-role-witness executable')
    parser.add_argument('--candidate-first', action='store_true', help='kill Manganese and reopen in Hydrogen when both are supplied')
    parser.add_argument('--separate-process', action='store_true', help='run the candidate network transport in its child process')
    parser.add_argument('--complete', action='store_true', help='kill after the full transfer completes')
    args = parser.parse_args()
    if args.frozen_browser is None and args.candidate is None:
        parser.error('supply --frozen-browser, --candidate, or both')
    if args.candidate_first and (args.frozen_browser is None or args.candidate is None):
        parser.error('--candidate-first requires both browser executables')
    if args.separate_process and args.candidate is None:
        parser.error('--separate-process requires --candidate')
    root = args.root.resolve(strict=True)
    profile, disk = root / 'profile', root / 'disk'
    if profile.exists() or disk.exists():
        raise ValueError('profile and disk must not already exist')
    if args.candidate:
        profile.mkdir()
    writing_candidate = args.candidate if args.frozen_browser is None or args.candidate_first else None
    reading_candidate = args.candidate if args.frozen_browser is None or not args.candidate_first else None
    fixture.LOG = root / 'relays.jsonl'
    requests = []
    release = Event()

    class Origin(fixture.HTTP):
        protocol_version = 'HTTP/1.1'

        def do_GET(self):
            if self.path != '/entity':
                self.send_error(404)
                return
            requests.append({'path': self.path, 'range': self.headers.get('Range'),
                             'if_range': self.headers.get('If-Range'),
                             'if_none_match': self.headers.get('If-None-Match')})
            self.send_response(200, 'OK')
            self.send_header('Content-Type', 'text/plain')
            self.send_header('Cache-Control', 'max-age=3600')
            self.send_header('ETag', ETAG)
            self.send_header('Accept-Ranges', 'bytes')
            self.send_header('Content-Length', str(len(ENTITY)))
            self.send_header('Connection', 'close')
            self.end_headers()
            if len(requests) == 1 and not args.complete:
                self.wfile.write(ENTITY[:PREFIX])
                self.wfile.flush()
                release.wait(30)
            else:
                self.wfile.write(ENTITY)
                self.wfile.flush()
            self.close_connection = True

    def stop_server(server, worker):
        server.shutdown()
        worker.join()

    with ExitStack() as cleanup:
        origin = cleanup.enter_context(fixture.Server(('127.0.0.1', 0), Origin))
        socks = cleanup.enter_context(fixture.Server(('127.0.0.1', 0), fixture.Socks))
        fixture.Socks.http_address = origin.server_address
        for server in (origin, socks):
            worker = Thread(target=server.serve_forever)
            worker.start()
            cleanup.callback(stop_server, server, worker)
        cleanup.callback(release.set)
        relay = f'127.0.0.1:{socks.server_address[1]}'
        def open_browser(*, abrupt: bool):
            candidate = writing_candidate if abrupt else reading_candidate
            if candidate is not None:
                return candidate_browser(candidate.resolve(strict=True), profile, disk, relay,
                                         separate_process=args.separate_process, abrupt=abrupt)
            browser = args.frozen_browser.resolve(strict=True)
            return killable_browser(browser, profile, disk, relay) if abrupt else browser_session(browser, profile, disk, relay)

        with open_browser(abrupt=True) as client:
            page = client.page()
            client.send('Network.enable', session=page)
            nav = client.send('Page.navigate', {'url': 'http://forms.test/entity'}, session=page)
            response = client.wait_event('Network.responseReceived', session=page)
            loader = nav['loaderId']
            if response['requestId'] != loader or response['response']['status'] != 200:
                raise ValueError(f'unexpected initial response: {response}')
            if args.complete:
                ended = client.wait_event('Network.loadingFinished', session=page)
                body = client.send('Network.getResponseBody', {'requestId': loader}, session=page)
                if ended['requestId'] != loader or body != {'body': ENTITY.decode('ascii'), 'base64Encoded': False}:
                    raise ValueError('completed transfer differed')
                received = len(ENTITY)
            else:
                stream = client.send('Network.streamResourceContent', {'requestId': loader}, session=page)
                data = base64.b64decode(stream['bufferedData'])
                while len(data) < PREFIX:
                    event = client.wait_event('Network.dataReceived', session=page)
                    if event['requestId'] != loader:
                        raise ValueError(f'unexpected data event: {event}')
                    if 'data' in event:
                        data += base64.b64decode(event['data'])
                if data != ENTITY[:PREFIX]:
                    raise ValueError(f'initial prefix differed: {len(data)} bytes')
                received = len(data)
            print(f'confirmed {received} received bytes; killing browser', file=sys.stderr, flush=True)
        release.set()
        files = []
        for path in sorted(disk.rglob('*')):
            if path.is_file():
                content = path.read_bytes()
                files.append({'path': str(path.relative_to(disk)), 'size': len(content),
                              'sha256': hashlib.sha256(content).hexdigest(),
                              'contains_key': b'http://forms.test/entity' in content,
                              'prefix_offset': content.find(ENTITY[:PREFIX])})
        streams = [path for path in disk.rglob('*_0') if b'http://forms.test/entity' in path.read_bytes()]
        expected_streams = 0 if writing_candidate is not None and not args.complete else 1
        if len(streams) != expected_streams:
            raise ValueError(f'expected {expected_streams} cache streams, got {streams}')
        layout = None
        if streams:
            stream_data = streams[0].read_bytes()
            (root / 'stream-after-kill').write_bytes(stream_data)
            header = struct.unpack_from('<QII', stream_data)
            footer = struct.unpack_from('<QIIII', stream_data, len(stream_data) - 24)
            layout = {'header': list(header), 'footer': list(footer)}
        with open_browser(abrupt=False) as client:
            page = client.page()
            client.send('Network.enable', session=page)
            nav = client.send('Page.navigate', {'url': 'http://forms.test/entity'}, session=page)
            response = client.wait_event('Network.responseReceived', session=page)
            ended = client.wait_event('Network.loadingFinished', session=page)
            loader = nav['loaderId']
            body = client.send('Network.getResponseBody', {'requestId': loader}, session=page)
            if response['requestId'] != loader or ended['requestId'] != loader:
                raise ValueError('restart navigation identifiers differ')
            result = {'complete_before_kill': args.complete, 'initial_received': received,
                      'files_after_kill': files, 'stream_layout': layout, 'requests': requests,
                      'response': response['response'], 'body_length': len(body['body']),
                      'body_sha256': hashlib.sha256(body['body'].encode('ascii')).hexdigest(),
                      'body_matches': body == {'body': ENTITY.decode('ascii'), 'base64Encoded': False}}
            expected_request = {'path': '/entity', 'range': None, 'if_range': None, 'if_none_match': None}
            expected_requests = [expected_request] * (1 if args.complete else 2)
            if (not result['body_matches'] or requests != expected_requests
                    or response['response']['status'] != 200
                    or response['response']['fromDiskCache'] != args.complete):
                raise ValueError('restart response or origin sequence differed')
            (root / 'result.json').write_text(json.dumps(result, indent=2))
            print(json.dumps(result, indent=2), flush=True)


if __name__ == '__main__':
    run_interruptible(main)
