"""Serve a held attachment and inspect browser download state."""

import json
import re
from pathlib import Path
import socketserver
import struct
import sys
from time import monotonic, sleep

sys.path.insert(0, '/launch')
from cdp import Cdp, CdpError

FILES = Path('/fixture')
DOWNLOADS = Path('/downloads')
DOWNLOAD_PATH = '/home/browser/Downloads'
ENDPOINT = 'http://127.0.0.1:9221'
VALIDATOR = 'strong'
HOLD_PREFIX = True
RESTART_LOCATION: bytes | None = None
BODY = bytes(range(251)) * 4096
PREFIX = 131072


class Peer(socketserver.BaseRequestHandler):
    def exact(self, length: int) -> bytes:
        data = b''
        while len(data) < length:
            chunk = self.request.recv(length - len(data))
            if not chunk:
                raise ConnectionError('SOCKS stream ended')
            data += chunk
        return data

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
            part = self.request.recv(4096)
            if not part:
                raise ConnectionError('request ended')
            request += part
        first_line, _, _ = request.partition(b'\r\n')
        if first_line != b'GET /attachment HTTP/1.1' and (RESTART_LOCATION is None or first_line != b'GET /asset HTTP/1.1'):
            raise ValueError(f'unexpected request: {request!r}')
        with (FILES / 'requests.jsonl').open('a') as log:
            log.write(json.dumps(request.decode('latin-1')) + '\n')
        if first_line == b'GET /attachment HTTP/1.1' and RESTART_LOCATION is not None:
            self.request.sendall(b'HTTP/1.1 302 Found\r\nLocation: ' + RESTART_LOCATION + b'\r\nContent-Length: 0\r\nConnection: close\r\n\r\n')
            return
        count = len((FILES / 'requests.jsonl').read_text().splitlines())
        held = HOLD_PREFIX and count == 1
        headers = {key.lower(): value.strip() for key, value in
                   (line.split(b':', 1) for line in request.split(b'\r\n')[1:] if b':' in line)}
        match = re.fullmatch(rb'bytes=(\d+)-', headers.get(b'range', b''))
        if match:
            offset = int(match[1])
            if headers.get(b'if-range') != b'"download-restart"' or not 0 <= offset < len(BODY):
                raise ValueError('invalid resume range or validator')
            payload = BODY[offset:]
            status = b'206 Partial Content'
            content_range = f'Content-Range: bytes {offset}-{len(BODY) - 1}/{len(BODY)}\r\n'.encode()
        else:
            payload = BODY
            status = b'200 OK'
            content_range = b''
        validators = (b'ETag: "download-restart"\r\nLast-Modified: Sat, 01 Nov 2025 00:00:00 GMT\r\n'
                      if VALIDATOR == 'strong' else b'ETag: W/"download-restart"\r\n' if VALIDATOR == 'weak' else b'')
        with (FILES / 'served.jsonl').open('a') as log:
            log.write(json.dumps({'status': status.decode('ascii'), 'declared': len(payload),
                                  'sent': min(PREFIX, len(payload)) if held else len(payload)}) + '\n')
        self.request.sendall(b'HTTP/1.1 ' + status + b'\r\nContent-Type: application/octet-stream\r\n'
                             b'Content-Disposition: attachment; filename=restart.bin\r\n'
                             b'Accept-Ranges: bytes\r\n' + validators
                             + f'Content-Length: {len(payload)}\r\n'.encode() + content_range + b'Connection: close\r\n\r\n' + (payload[:PREFIX] if held else payload))
        if not held:
            return
        (FILES / 'prefix-sent').touch()
        deadline = monotonic() + 60
        while not (FILES / 'release').exists() and monotonic() < deadline:
            sleep(0.05)


def start(*, abrupt: bool = False, hold_seconds: float = 0) -> None:
    client = Cdp.connect_when_ready(ENDPOINT)
    try:
        client.send('Browser.setDownloadBehavior', {'behavior': 'allow', 'downloadPath': DOWNLOAD_PATH, 'eventsEnabled': True})
        page = client.page()
        navigation = client.send('Page.navigate', {'url': 'http://forms.test/attachment'}, session=page)
        begin = client.wait_event('Browser.downloadWillBegin', timeout=15)
        events = []
        deadline = monotonic() + 15
        path = None
        while monotonic() < deadline:
            events.append(client.wait_event('Browser.downloadProgress', timeout=10))
            paths = list(DOWNLOADS.glob('*.crdownload'))
            if len(paths) == 1 and paths[0].stat().st_size == PREFIX:
                path = paths[0]
                break
        if path is None or path.read_bytes() != BODY[:PREFIX]:
            raise ValueError('download did not flush the exact held prefix')
        if hold_seconds:
            sleep(hold_seconds)
        result = {'navigation': navigation, 'begin': begin, 'progress': events,
                  'partial_name': path.name, 'partial_size': path.stat().st_size}
        (FILES / 'started.json').write_text(json.dumps(result, indent=2))
        if not abrupt:
            client.send('Browser.close', timeout=10)
        print(json.dumps(result), flush=True)
    finally:
        client.close()


def restart(*, resume: bool = False, expected_body: bytes = BODY) -> None:
    client = Cdp.connect_when_ready(ENDPOINT)
    try:
        client.send('Browser.setDownloadBehavior', {'behavior': 'allow', 'downloadPath': DOWNLOAD_PATH, 'eventsEnabled': True})
        sleep(3)
        page = client.page()
        nav = client.send('Page.navigate', {'url': 'chrome://downloads/'}, session=page)
        sleep(2)
        expression = """(() => { const root = document.querySelector('downloads-manager')?.shadowRoot; const item = root?.querySelector('downloads-item'); const ir = item?.shadowRoot; return {url: location.href, title: document.title, state: item?.data?.state, resume: item?.data?.resume, fileName: item?.data?.fileName, label: ir?.querySelector('#tag')?.textContent.trim(), resumeHidden: ir?.querySelector('#pause-or-resume')?.hidden, retryHidden: ir?.querySelector('#retry')?.hidden}; })()"""
        try:
            ui = client.evaluate(page, expression)
        except CdpError as error:
            ui = {'error': str(error)}
        events = [event for event in client.events if str(event.get('method', '')).startswith('Browser.download')]
        requests_before_retry = len((FILES / 'requests.jsonl').read_text().splitlines())
        action = 'pause-or-resume' if resume else 'retry'
        clicked = client.evaluate(page, """((action) => { const item = document.querySelector('downloads-manager')?.shadowRoot?.querySelector('downloads-item'); const root = item?.shadowRoot; const menu = root?.querySelector('#more-actions'); const button = root?.querySelector('#' + action); if (!menu || !button || button.hidden) return false; menu.click(); button.click(); return true; })(""" + json.dumps(action) + ')')
        retry_events = []
        if clicked and resume:
            retry_begin = None
            deadline = monotonic() + 15
            path = DOWNLOADS / 'restart.bin'
            while monotonic() < deadline and not path.is_file():
                sleep(0.05)
            if not path.is_file() or path.read_bytes() != expected_body:
                raise ValueError('resumed file differs')
            client.send('Browser.getVersion')
            retry_events = [event for event in client.events if str(event.get('method', '')).startswith('Browser.download')]
        elif clicked:
            retry_begin = client.wait_event('Browser.downloadWillBegin', timeout=15)
            while True:
                event = client.wait_event('Browser.downloadProgress', timeout=15)
                if event['guid'] != retry_begin['guid']:
                    raise ValueError('retry progress belongs to another download')
                retry_events.append(event)
                if event['state'] != 'inProgress':
                    break
        else:
            retry_begin = None
        result = {'navigation': nav, 'ui': ui, 'events': events, 'requests_before_retry': requests_before_retry,
                  'retry_clicked': clicked, 'retry_begin': retry_begin, 'retry_events': retry_events}
        (FILES / 'restarted.json').write_text(json.dumps(result, indent=2))
        client.send('Browser.close', timeout=10)
        print(json.dumps(result), flush=True)
    finally:
        client.close()


if __name__ == '__main__':
    if sys.argv[1] == 'serve':
        with socketserver.ThreadingTCPServer(('127.0.0.1', 1080), Peer) as server:
            (FILES / 'ready').touch()
            server.serve_forever()
    elif sys.argv[1] == 'start':
        start()
    else:
        restart()
