"""Serve a cacheable HTTPS document through SOCKS, or observe a browser navigation."""

import json
from pathlib import Path
import re
import socket
import socketserver
import ssl
import struct
import subprocess
import sys

sys.path.insert(0, '/launch')
from cdp import Cdp

HOST = 'verified.https.test'
BODY = 'cached TLS document'
ENTITY = ''.join(chr(33 + ((index * 37 + index // 251) % 90)) for index in range(262144))
ETAG = '"https-sparse-entity"'
EVIDENCE = Path('/fixture')


def frame(kind: int, flags: int, stream: int, payload: bytes) -> bytes:
    return len(payload).to_bytes(3, 'big') + bytes([kind, flags]) + struct.pack('>I', stream) + payload


def h2_exchange(stream: ssl.SSLSocket) -> None:
    def exact(length: int) -> bytes:
        result = b''
        while len(result) < length:
            part = stream.recv(length - len(result))
            if not part:
                raise ConnectionError('HTTP/2 stream ended')
            result += part
        return result

    if exact(24) != b'PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n':
        raise ValueError('invalid HTTP/2 preface')
    stream.sendall(frame(4, 0, 0, b''))
    stream.settimeout(30)
    served = False
    while True:
        try:
            header = exact(9)
        except (ConnectionError, socket.timeout):
            if served:
                return
            raise
        length = int.from_bytes(header[:3], 'big')
        kind, flags = header[3:5]
        stream_id = int.from_bytes(header[5:9], 'big') & 0x7fffffff
        payload = exact(length)
        if kind == 4 and not flags & 1:
            stream.sendall(frame(4, 1, 0, b''))
        if kind == 1:
            if stream_id == 0 or flags & 5 != 5:
                raise ValueError('unexpected HTTP/2 request headers')
            with (EVIDENCE / 'requests.jsonl').open('a') as log:
                log.write(json.dumps({'stream': stream_id, 'hpack': payload.hex()}) + '\n')
            if served:
                raise ValueError('unexpected second HTTP/2 request')
            data = BODY.encode('ascii')
            block = (b'\x88\x00\x0ccontent-type\x0atext/plain'
                     b'\x00\x0dcache-control\x0cmax-age=3600'
                     + b'\x00\x0econtent-length' + bytes([len(str(len(data)))]) + str(len(data)).encode('ascii'))
            stream.sendall(frame(1, 4, stream_id, block) + frame(0, 1, stream_id, data))
            served = True


class Peer(socketserver.BaseRequestHandler):
    def exact(self, length: int) -> bytes:
        result = b''
        while len(result) < length:
            part = self.request.recv(length - len(result))
            if not part:
                raise ConnectionError('SOCKS stream ended')
            result += part
        return result

    def handle(self) -> None:
        version, count = self.exact(2)
        methods = self.exact(count)
        if version != 5 or 0 not in methods:
            raise ValueError('unexpected SOCKS greeting')
        self.request.sendall(b'\x05\x00')
        version, command, reserved, address_type = self.exact(4)
        if (version, command, reserved, address_type) != (5, 1, 0, 3):
            raise ValueError('unexpected SOCKS request')
        host = self.exact(self.exact(1)[0]).decode('ascii')
        port = struct.unpack('!H', self.exact(2))[0]
        if (host, port) != (HOST, 443):
            self.request.sendall(b'\x05\x02\x00\x01\x00\x00\x00\x00\x00\x00')
            return
        with (EVIDENCE / 'connections.jsonl').open('a') as log:
            log.write(json.dumps({'host': host, 'port': port}) + '\n')
        self.request.sendall(b'\x05\x00\x00\x01\x7f\x00\x00\x01\x00\x00')
        server = self.server
        if not isinstance(server, Server):
            raise TypeError('the TLS peer requires a server with a certificate context')
        with server.context.wrap_socket(self.request, server_side=True) as stream:
            if stream.selected_alpn_protocol() == 'h2':
                h2_exchange(stream)
                return
            request = b''
            while b'\r\n\r\n' not in request:
                part = stream.recv(4096)
                if not part:
                    raise ConnectionError('TLS request ended')
                request += part
            with (EVIDENCE / 'requests.jsonl').open('a') as log:
                log.write(json.dumps(request.decode('latin-1')) + '\n')
            if not request.startswith(b'GET /document HTTP/1.1\r\n'):
                raise ValueError(f'unexpected request: {request!r}')
            if server.truncated:
                headers = {key.lower(): value.strip() for key, value in
                           (line.split(b':', 1) for line in request.split(b'\r\n')[1:] if b':' in line)}
                requests = (EVIDENCE / 'requests.jsonl').read_text().splitlines()
                data = ENTITY.encode('ascii')
                etag = ETAG if not (EVIDENCE / 'changed').exists() or len(requests) == 1 else '"changed-entity"'
                if etag != ETAG:
                    data = data[::-1]
                value = headers.get(b'range')
                if len(requests) == 1:
                    payload = data[:65536]
                    status = b'200 OK'
                    extra = b''
                    length = len(data)
                elif value and headers.get(b'if-range') == etag.encode('ascii'):
                    match = re.fullmatch(rb'bytes=(\d+)-(\d*)', value)
                    if match is None:
                        raise ValueError(f'unexpected range: {value!r}')
                    start = int(match[1])
                    end = int(match[2]) if match[2] else len(data) - 1
                    payload = data[start:end + 1]
                    status = b'206 Partial Content'
                    extra = f'Content-Range: bytes {start}-{end}/{len(data)}\r\n'.encode('ascii')
                    length = len(payload)
                else:
                    payload = data
                    status = b'200 OK'
                    extra = b''
                    length = len(data)
                with (EVIDENCE / 'served.jsonl').open('a') as log:
                    log.write(json.dumps({'status': status.decode('ascii'), 'length': len(payload),
                                          'first_byte': payload[0], 'last_byte': payload[-1]}) + '\n')
                stream.sendall(b'HTTP/1.1 ' + status + b'\r\nContent-Type: text/plain\r\n'
                               b'Cache-Control: max-age=3600\r\nAccept-Ranges: bytes\r\n'
                               + f'ETag: {etag}\r\nContent-Length: {length}\r\n'.encode('ascii')
                               + extra + b'Connection: close\r\n\r\n' + payload)
                if len(requests) == 1:
                    stream.unwrap().close()
                return
            if server.sparse:
                headers = dict(line.split(b':', 1) for line in request.split(b'\r\n')[1:] if b':' in line)
                value = next((value.strip() for key, value in headers.items() if key.lower() == b'range'), None)
                match = re.fullmatch(rb'bytes=(\d+)-(\d+)', value or b'')
                if match is None:
                    raise ValueError(f'unexpected sparse request: {request!r}')
                start, end = (int(value) for value in match.groups())
                if not 0 <= start <= end < len(ENTITY):
                    raise ValueError(f'invalid sparse range {value!r}')
                data = ENTITY[start:end + 1].encode('ascii')
                stream.sendall(b'HTTP/1.1 206 Partial Content\r\nContent-Type: text/plain\r\n'
                               b'Cache-Control: max-age=3600\r\nAccept-Ranges: bytes\r\n'
                               + f'ETag: {ETAG}\r\nContent-Range: bytes {start}-{end}/{len(ENTITY)}\r\n'
                                 f'Content-Length: {len(data)}\r\nConnection: close\r\n\r\n'.encode('ascii') + data)
                return
            data = BODY.encode('ascii')
            stream.sendall(b'HTTP/1.1 200 Fine\r\nContent-Type: text/plain\r\nCache-Control: max-age=3600\r\n'
                           + f'Content-Length: {len(data)}\r\nConnection: close\r\n\r\n'.encode('ascii') + data)


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True
    context: ssl.SSLContext
    sparse: bool
    truncated: bool


def serve(*, http2: bool = False, sparse: bool = False, truncated: bool = False) -> None:
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain('/fixture/chain.pem', '/fixture/key.pem')
    context.set_alpn_protocols(['h2'] if http2 else ['http/1.1'])
    with Server(('127.0.0.1', 1080), Peer) as server:
        server.context = context
        server.sparse = sparse
        server.truncated = truncated
        (EVIDENCE / 'ready').write_text('ready')
        server.serve_forever()


def observe(*, block_favicon: bool = True, requested_range: str | None = None) -> None:
    client = Cdp.connect_when_ready()
    try:
        page = client.page()
        client.send('Network.enable', session=page)
        if requested_range is not None:
            client.send('Network.setExtraHTTPHeaders', {'headers': {'Range': requested_range}}, session=page)
        if block_favicon:
            client.send('Network.setBlockedURLs', {'urls': ['*favicon.ico']}, session=page)
        navigation = client.send('Page.navigate', {'url': f'https://{HOST}/document'}, session=page)
        response = client.wait_event('Network.responseReceived', session=page)
        finished = client.wait_event('Network.loadingFinished', session=page)
        loader = navigation['loaderId']
        if response['requestId'] != loader or finished['requestId'] != loader:
            raise ValueError(f'navigation and response request IDs differ: {navigation}, {response.get("requestId")}, {finished.get("requestId")}')
        body = client.send('Network.getResponseBody', {'requestId': loader}, session=page)
        certificates = client.send('Network.getCertificate', {'origin': f'https://{HOST}'}, session=page)
        print(json.dumps({'response': response['response'], 'body': body, 'certificates': certificates}), flush=True)
        client.send('Browser.close', timeout=5)
    finally:
        client.close()


def observe_truncated(*, block_favicon: bool = True) -> None:
    client = Cdp.connect_when_ready()
    try:
        page = client.page()
        client.send('Network.enable', session=page)
        if block_favicon:
            client.send('Network.setBlockedURLs', {'urls': ['*favicon.ico']}, session=page)
        navigation = client.send('Page.navigate', {'url': f'https://{HOST}/document'}, session=page)
        response = client.wait_event('Network.responseReceived', session=page)
        failed = client.wait_event('Network.loadingFailed', session=page)
        if response['requestId'] != navigation['loaderId'] or failed['requestId'] != navigation['loaderId']:
            raise ValueError('navigation identifiers differ')
        print(json.dumps({'response': response['response'], 'failed': failed}), flush=True)
        client.send('Browser.close', timeout=5)
    finally:
        client.close()


def candidate(*, requested_range: str | None = None, truncated: bool = False) -> None:
    with subprocess.Popen(['/document-service', '/fixture/root.der'], stdout=subprocess.DEVNULL,
                          user=1000, group=27, extra_groups=[]) as service:
        try:
            if truncated:
                observe_truncated(block_favicon=False)
            else:
                observe(block_favicon=False, requested_range=requested_range)
            if service.wait(timeout=15) != 0:
                raise RuntimeError('candidate did not exit cleanly')
        finally:
            if service.poll() is None:
                service.kill()
                service.wait()


if __name__ == '__main__':
    requested_range = sys.argv[2] if len(sys.argv) > 2 else None
    {'serve-truncated': lambda: serve(truncated=True), 'observe-truncated': observe_truncated, 'serve': serve, 'serve-h2': lambda: serve(http2=True), 'serve-sparse': lambda: serve(sparse=True),
     'observe': lambda: observe(requested_range=requested_range),
     'candidate': lambda: candidate(requested_range=requested_range),
     'candidate-truncated': lambda: candidate(truncated=True)}[sys.argv[1]]()
