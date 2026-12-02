"""Observe a redirect during manual resume of a persisted download on Linux."""

import argparse
from contextlib import ExitStack, redirect_stdout
import json
import re
import os
from pathlib import Path
import signal
import socketserver
import struct
import subprocess
import sys
from threading import Thread
from time import monotonic, sleep
from io import StringIO
import hashlib

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
import appliance
import launch
import peer
from records import download_records
from witness import download_files, history
from witness_signals import run_interruptible


class RedirectPeer(peer.Peer):
    def handle(self) -> None:
        version, count = self.exact(2)
        methods = self.exact(count)
        if version != 5 or 0 not in methods:
            raise ValueError('invalid SOCKS greeting')
        self.request.sendall(b'\x05\x00')
        version, command, reserved, kind = self.exact(4)
        if (version, command, reserved, kind) != (5, 1, 0, 3):
            raise ValueError('invalid SOCKS request')
        host = self.exact(self.exact(1)[0]).decode('ascii')
        port = struct.unpack('!H', self.exact(2))[0]
        if (host, port) != ('forms.test', 80):
            self.request.sendall(b'\x05\x02\x00\x01\x00\x00\x00\x00\x00\x00')
            return
        self.request.sendall(b'\x05\x00\x00\x01\x7f\x00\x00\x01\x00\x00')
        request = b''
        while b'\r\n\r\n' not in request:
            data = self.request.recv(4096)
            if not data:
                raise ConnectionError('request ended')
            request += data
        with (peer.FILES / 'requests.jsonl').open('a') as log:
            log.write(json.dumps(request.decode('latin-1')) + '\n')
        count = len((peer.FILES / 'requests.jsonl').read_text().splitlines())
        if count == 1 and request.startswith(b'GET /attachment '):
            response = (b'HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n'
                        b'Content-Disposition: attachment; filename=restart.bin\r\nAccept-Ranges: bytes\r\n'
                        b'ETag: "download-restart"\r\nLast-Modified: Sat, 01 Nov 2025 00:00:00 GMT\r\n'
                        + f'Content-Length: {len(peer.BODY)}\r\nConnection: close\r\n\r\n'.encode() + peer.BODY[:peer.PREFIX])
            self.request.sendall(response)
            deadline = monotonic() + 60
            while not (peer.FILES / 'release').exists() and monotonic() < deadline:
                sleep(0.05)
        elif request.startswith(b'GET /attachment '):
            self.request.sendall(b'HTTP/1.1 302 Found\r\nLocation: /asset\r\nContent-Length: 0\r\nConnection: close\r\n\r\n')
        elif request.startswith(b'GET /asset '):
            headers = {key.lower(): value.strip() for key, value in
                       (line.split(b':', 1) for line in request.split(b'\r\n')[1:] if b':' in line)}
            match = re.fullmatch(rb'bytes=(\d+)-', headers.get(b'range', b''))
            if match:
                offset = int(match[1])
                if headers.get(b'if-range') != b'"download-restart"' or not 0 <= offset < len(peer.BODY):
                    raise ValueError('invalid forwarded range')
                payload = peer.BODY[offset:]
                status = b'206 Partial Content'
                extra = f'Content-Range: bytes {offset}-{len(peer.BODY) - 1}/{len(peer.BODY)}\r\n'.encode()
            else:
                payload = peer.BODY
                status = b'200 OK'
                extra = b''
            self.request.sendall(b'HTTP/1.1 ' + status + b'\r\nContent-Type: application/octet-stream\r\n'
                                 b'Content-Disposition: attachment; filename=restart.bin\r\n'
                                 b'ETag: "download-restart"\r\nAccept-Ranges: bytes\r\n' + extra
                                 + f'Content-Length: {len(payload)}\r\nConnection: close\r\n\r\n'.encode() + payload)
        else:
            raise ValueError(f'unexpected request: {request!r}')


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog='Example: python3 -B oracle/harness/download-restart/redirect_resume_linux.py /path/to/verified/browser. Ctrl-C stops the session and exits by SIGINT; a second Ctrl-C forces exit.')
    parser.add_argument('browser_root', type=Path, help='verified extracted Hydrogen browser root')
    parser.add_argument('--immediate', action='store_true', help='kill before the progress offset is persisted')
    args = parser.parse_args()
    browser_root = args.browser_root.resolve(strict=True)
    if browser_root.parent.name != '0103d7fded225b8c03883cb82fd15887939facafaba33d75d7831dcb2fa926e7' or not (browser_root.parent / 'verified').is_file():
        raise ValueError('browser root is not the pinned verified Hydrogen extraction')
    run_dir = launch.new_run_dir('download-redirect-resume', 'headless')
    profile, disk, downloads, files = (run_dir / name for name in ('profile', 'disk', 'downloads', 'fixture'))
    for directory in (profile, downloads, files):
        directory.mkdir()
    peer.FILES, peer.DOWNLOADS, peer.DOWNLOAD_PATH = files, downloads, str(downloads)
    process = None
    with ExitStack() as cleanup:
        server = cleanup.enter_context(socketserver.ThreadingTCPServer(('127.0.0.1', 0), RedirectPeer))
        server.daemon_threads = True
        worker = Thread(target=server.serve_forever)
        worker.start()
        cleanup.callback(worker.join)
        cleanup.callback(server.shutdown)
        cleanup.callback((files / 'release').touch)
        def start_browser():
            port_file = profile / 'DevToolsActivePort'
            port_file.unlink(missing_ok=True)
            switches = [switch for switch in appliance.HEADLESS_SWITCHES if not switch.startswith('--disk-cache-dir=')]
            command = [str(browser_root / 'chrome'), *switches, '--no-sandbox', '--no-first-run',
                       '--no-default-browser-check', '--remote-debugging-port=0', f'--user-data-dir={profile}',
                       f'--disk-cache-dir={disk}', f'--proxy-server=socks5://127.0.0.1:{server.server_address[1]}',
                       '--proxy-bypass-list=<-loopback>', 'about:blank']
            with (run_dir / 'browser.log').open('ab') as log:
                child = subprocess.Popen(command, stdout=log, stderr=log, start_new_session=True,
                                         env={**os.environ, 'LD_LIBRARY_PATH': str(browser_root / 'lib')})
            deadline = monotonic() + 20
            while monotonic() < deadline and child.poll() is None:
                if port_file.is_file() and (ports := port_file.read_text().splitlines()):
                    peer.ENDPOINT = f'http://127.0.0.1:{ports[0]}'
                    return child
                sleep(0.02)
            if child.poll() is None:
                os.killpg(child.pid, signal.SIGKILL)
                child.wait()
            raise RuntimeError('browser did not publish its endpoint')
        try:
            process = start_browser()
            output = StringIO()
            with redirect_stdout(output):
                peer.start(abrupt=True, hold_seconds=0 if args.immediate else 12)
            started = json.loads(output.getvalue())
            if os.getpgid(process.pid) != process.pid:
                raise ValueError('browser does not own its process group')
            os.killpg(process.pid, signal.SIGKILL)
            if process.wait(timeout=15) != -signal.SIGKILL:
                raise ValueError('browser did not die by SIGKILL')
            process = None
            guid = started['begin']['guid']
            log = profile / 'Default/shared_proto_db/000003.log'
            records = download_records(log, guid)
            if not records or records[-1]['received_bytes'] != (0 if args.immediate else peer.PREFIX) or records[-1]['etag'] != '"download-restart"':
                raise ValueError(f'download offset was not persisted: {records}')
            before = {'files': download_files(downloads), 'history': history(profile), 'record': records[-1]}
            process = start_browser()
            client = peer.Cdp.connect_when_ready(peer.ENDPOINT)
            try:
                client.send('Browser.setDownloadBehavior', {'behavior': 'allow', 'downloadPath': str(downloads), 'eventsEnabled': True})
                sleep(3)
                page = client.page()
                navigation = client.send('Page.navigate', {'url': 'chrome://downloads/'}, session=page)
                sleep(2)
                expression = """(() => { const i = document.querySelector('downloads-manager')?.shadowRoot?.querySelector('downloads-item'); const s = i?.shadowRoot; return {label: s?.querySelector('#tag')?.textContent.trim(), resume: i?.data?.resume, state: i?.data?.state, resumeHidden: s?.querySelector('#pause-or-resume')?.hidden, retryHidden: s?.querySelector('#retry')?.hidden}; })()"""
                ui_before = client.evaluate(page, expression)
                requests_before = len((files / 'requests.jsonl').read_text().splitlines())
                clicked = client.evaluate(page, """(() => { const r = document.querySelector('downloads-manager')?.shadowRoot?.querySelector('downloads-item')?.shadowRoot; const m = r?.querySelector('#more-actions'); const b = r?.querySelector('#pause-or-resume'); if (!m || !b || b.hidden) return false; m.click(); b.click(); return true; })()""")
                sleep(5)
                ui_after = client.evaluate(page, expression)
                during = {'files': download_files(downloads), 'history': history(profile)}
                events = [event for event in client.events if str(event.get('method', '')).startswith('Browser.download')]
                client.send('Browser.close', timeout=10)
            finally:
                client.close()
            if process.wait(timeout=15) != 0:
                raise RuntimeError('restarted browser did not exit cleanly')
            process = None
            requests = [json.loads(line) for line in (files / 'requests.jsonl').read_text().splitlines()]
            after = {'files': download_files(downloads), 'history': history(profile)}
            post_records = []
            for path in sorted((profile / 'Default/shared_proto_db').glob('*.log')):
                post_records.extend(download_records(path, guid))
            if (started['navigation'].get('errorText'), started['navigation'].get('isDownload'), requests_before, clicked) != ('net::ERR_ABORTED', True, 1, True):
                raise ValueError('initial download or resume control differs')
            expected_partial = {'name': 'restart.bin.crdownload', 'size': peer.PREFIX,
                                'sha256': hashlib.sha256(peer.BODY[:peer.PREFIX]).hexdigest()}
            if before['files'] != [expected_partial] or before['history']['downloads']:
                raise ValueError(f'unexpected crashed state: {before}')
            if (ui_before.get('label'), ui_before.get('resume'), ui_before.get('resumeHidden')) != ('Failed - Crash', True, False) or events:
                raise ValueError(f'unexpected restored item: {ui_before}, {events}')
            expected_paths = ['/attachment', '/attachment', '/asset'] if args.immediate else ['/attachment', '/attachment']
            paths = [request.split('\r\n', 1)[0].split(' ')[1] for request in requests]
            if paths != expected_paths:
                raise ValueError(f'unexpected origin sequence: {requests}')
            headers = []
            for request in requests[1:]:
                parsed = dict(line.split(':', 1) for line in request.split('\r\n')[1:] if ':' in line)
                headers.append({key.lower(): value.strip() for key, value in parsed.items()})
            for parsed in headers:
                if parsed.get('accept-encoding') != 'identity':
                    raise ValueError(f'unexpected encoding: {headers}')
            if args.immediate:
                if any('range' in item or 'if-range' in item for item in headers):
                    raise ValueError(f'full restart unexpectedly used a range: {headers}')
                complete = {'name': 'restart.bin', 'size': len(peer.BODY), 'sha256': hashlib.sha256(peer.BODY).hexdigest()}
                rows = after['history']['downloads']
                chains = after['history']['downloads_url_chains']
                if during['files'] != [complete] or after['files'] != [complete] or len(rows) != 1 or (
                    rows[0]['guid'], rows[0]['received_bytes'], rows[0]['state'], rows[0]['interrupt_reason']
                ) != (guid, len(peer.BODY), 1, 50):
                    raise ValueError(f'full redirect response differs: {after}')
                if [entry['url'] for entry in chains] != ['http://forms.test/attachment', 'http://forms.test/asset']:
                    raise ValueError(f'unexpected redirect chain: {chains}')
            else:
                if (headers[0].get('range'), headers[0].get('if-range')) != ('bytes=131072-', '"download-restart"'):
                    raise ValueError(f'unexpected partial request: {headers}')
                if (ui_after.get('label'), ui_after.get('resume'), ui_after.get('resumeHidden')) != ('Failed - Server unreachable', True, False):
                    raise ValueError(f'unexpected redirect failure: {ui_after}')
                if during['files'] != [expected_partial] or after['files'] != [expected_partial] or after['history']['downloads'] or after['history']['downloads_url_chains']:
                    raise ValueError(f'partial redirect changed file or history: {after}')
                if not post_records or (post_records[-1]['guid'], post_records[-1]['urls'], post_records[-1]['received_bytes']) != (guid, ['http://forms.test/attachment'], peer.PREFIX):
                    raise ValueError(f'partial redirect changed retained record: {post_records}')
            result = {'run_dir': str(run_dir), 'started': started, 'before': before, 'navigation': navigation,
                      'requests_before': requests_before, 'clicked': clicked, 'ui_before': ui_before, 'ui_after': ui_after,
                      'events': events, 'during': during, 'immediate': args.immediate, 'requests': requests,
                      'after': after, 'post_records': post_records}
            (files / 'result.json').write_text(json.dumps(result, indent=2))
            print(json.dumps(result, indent=2))
        finally:
            if process is not None and process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()


if __name__ == '__main__':
    run_interruptible(main)
