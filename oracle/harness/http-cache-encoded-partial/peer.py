"""Serve encoded range responses and observe browser navigation."""

import gzip
import hashlib
import json
from pathlib import Path
import re
import socketserver
import struct
import subprocess
import sys
from time import monotonic

sys.path.insert(0, '/launch')
from cdp import Cdp

EVIDENCE = Path('/fixture')
PLAIN = b''.join(hashlib.sha256(str(index).encode()).hexdigest().encode() for index in range(4096))
MODE = (EVIDENCE / 'mode').read_text()
ENCODED = gzip.compress(PLAIN[:65536] if MODE == 'member' else PLAIN, mtime=0)
PREFIX = 65536
ETAG = '"encoded-entity"'


class Peer(socketserver.BaseRequestHandler):
    def exact(self, length: int) -> bytes:
        data = b''
        while len(data) < length:
            part = self.request.recv(length - len(data))
            if not part:
                raise ConnectionError('SOCKS stream ended')
            data += part
        return data

    def handle(self) -> None:
        version, count = self.exact(2)
        methods = self.exact(count)
        if version != 5 or 0 not in methods:
            raise ValueError('unexpected SOCKS greeting')
        self.request.sendall(b'\x05\x00')
        version, command, reserved, kind = self.exact(4)
        if (version, command, reserved, kind) != (5, 1, 0, 3):
            raise ValueError('unexpected SOCKS request')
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
                raise ConnectionError('HTTP request ended')
            request += part
        if not request.startswith(b'GET /entity HTTP/1.1\r\n'):
            raise ValueError(f'unexpected request {request!r}')
        headers = {key.lower(): value.strip() for key, value in
                   (line.split(b':', 1) for line in request.split(b'\r\n')[1:] if b':' in line)}
        with (EVIDENCE / 'requests.jsonl').open('a') as log:
            log.write(json.dumps(request.decode('latin-1')) + '\n')
        request_count = len((EVIDENCE / 'requests.jsonl').read_text().splitlines())
        value = headers.get(b'range')
        match = re.fullmatch(rb'bytes=(\d+)-(\d*)', value or b'')
        if value and match is None:
            raise ValueError(f'unexpected range {value!r}')
        if match:
            start = int(match[1])
            end = int(match[2]) if match[2] else len(ENCODED) - 1
            end = min(end, len(ENCODED) - 1)
            if not 0 <= start <= end:
                raise ValueError('range outside entity')
            body = ENCODED[start:end + 1]
            status = b'206 Partial Content'
            extra = f'Content-Range: bytes {start}-{end}/{len(ENCODED)}\r\n'.encode()
        else:
            body = ENCODED
            status = b'200 OK'
            extra = b''
        declared = len(body)
        if MODE == 'truncated' and request_count == 1:
            body = body[:PREFIX]
        response = (b'HTTP/1.1 ' + status + b'\r\nContent-Type: text/plain\r\nContent-Encoding: gzip\r\n'
                    b'Cache-Control: max-age=3600\r\nAccept-Ranges: bytes\r\n'
                    + f'ETag: {ETAG}\r\nContent-Length: {declared}\r\n'.encode() + extra
                    + b'Connection: close\r\n\r\n' + body)
        with (EVIDENCE / 'served.jsonl').open('a') as log:
            log.write(json.dumps({'status': status.decode(), 'bytes': len(body), 'declared': declared,
                                  'sha256': hashlib.sha256(body).hexdigest()}) + '\n')
        self.request.sendall(response)


def observe(*, candidate: bool = False) -> None:
    client = Cdp.connect_when_ready()
    try:
        page = client.page()
        client.send('Network.enable', session=page)
        if not candidate:
            client.send('Network.setBlockedURLs', {'urls': ['*favicon.ico']}, session=page)
        if MODE != 'truncated':
            end = len(ENCODED) - 1 if MODE == 'member' else PREFIX - 1
            client.send('Network.setExtraHTTPHeaders', {'headers': {'Range': f'bytes=0-{end}'}}, session=page)
        navigation = client.send('Page.navigate', {'url': 'http://forms.test/entity'}, session=page)
        loader = navigation['loaderId']
        deadline = monotonic() + 30
        ended = None
        while ended is None:
            for event in list(client.events):
                if event.get('sessionId') == page and event.get('method') in ('Network.loadingFailed', 'Network.loadingFinished') and event['params'].get('requestId') == loader:
                    client.events.remove(event)
                    ended = {'method': event['method'], 'params': event['params']}
                    break
            if ended is None:
                if monotonic() >= deadline:
                    raise TimeoutError('navigation did not finish')
                client.events.append(client._receive(deadline))
        response = next((event['params']['response'] for event in client.events
                         if event.get('sessionId') == page and event.get('method') == 'Network.responseReceived'
                         and event['params'].get('requestId') == loader), None)
        body = None
        if ended['method'] == 'Network.loadingFinished':
            body = client.send('Network.getResponseBody', {'requestId': loader}, session=page)
        print(json.dumps({'navigation': navigation, 'response': response, 'ended': ended, 'body': body}), flush=True)
        client.send('Browser.close', timeout=5)
    finally:
        client.close()


if __name__ == '__main__':
    if sys.argv[1] == 'serve':
        with socketserver.ThreadingTCPServer(('127.0.0.1', 1080), Peer) as server:
            (EVIDENCE / 'encoded').write_bytes(ENCODED)
            (EVIDENCE / 'ready').write_text('ready')
            server.serve_forever()
    elif sys.argv[1] == 'candidate':
        with subprocess.Popen(['/document-service', '/fixture/root.der'], stdout=subprocess.DEVNULL,
                              user=1000, group=27, extra_groups=[]) as service:
            try:
                observe(candidate=True)
                if service.wait(timeout=15) != 0:
                    raise RuntimeError('candidate did not exit cleanly')
            finally:
                if service.poll() is None:
                    service.kill()
                    service.wait()
    else:
        observe()
