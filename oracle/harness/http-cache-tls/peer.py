"""Serve a cacheable HTTPS document through SOCKS, or observe a browser navigation."""

import json
from pathlib import Path
import socketserver
import ssl
import struct
import subprocess
import sys

sys.path.insert(0, '/launch')
from cdp import Cdp

HOST = 'verified.https.test'
BODY = 'cached TLS document'
EVIDENCE = Path('/fixture')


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
            data = BODY.encode('ascii')
            stream.sendall(b'HTTP/1.1 200 Fine\r\nContent-Type: text/plain\r\nCache-Control: max-age=3600\r\n'
                           + f'Content-Length: {len(data)}\r\nConnection: close\r\n\r\n'.encode('ascii') + data)


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True
    context: ssl.SSLContext


def serve() -> None:
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain('/fixture/chain.pem', '/fixture/key.pem')
    context.set_alpn_protocols(['http/1.1'])
    with Server(('127.0.0.1', 1080), Peer) as server:
        server.context = context
        (EVIDENCE / 'ready').write_text('ready')
        server.serve_forever()


def observe(*, block_favicon: bool = True) -> None:
    client = Cdp.connect_when_ready()
    try:
        page = client.page()
        client.send('Network.enable', session=page)
        if block_favicon:
            client.send('Network.setBlockedURLs', {'urls': ['*favicon.ico']}, session=page)
        navigation = client.send('Page.navigate', {'url': f'https://{HOST}/document'}, session=page)
        response = client.wait_event('Network.responseReceived', session=page)
        finished = client.wait_event('Network.loadingFinished', session=page)
        loader = navigation['loaderId']
        if response['requestId'] != loader or finished['requestId'] != loader:
            raise ValueError('navigation and response request IDs differ')
        body = client.send('Network.getResponseBody', {'requestId': loader}, session=page)
        certificates = client.send('Network.getCertificate', {'origin': f'https://{HOST}'}, session=page)
        print(json.dumps({'response': response['response'], 'body': body, 'certificates': certificates}), flush=True)
        client.send('Browser.close', timeout=5)
    finally:
        client.close()


def candidate() -> None:
    with subprocess.Popen(['/document-service', '/fixture/root.der'], stdout=subprocess.DEVNULL,
                          user=1000, group=27, extra_groups=[]) as service:
        try:
            observe(block_favicon=False)
            if service.wait(timeout=15) != 0:
                raise RuntimeError('candidate did not exit cleanly')
        finally:
            if service.poll() is None:
                service.kill()
                service.wait()


if __name__ == '__main__':
    {'serve': serve, 'observe': observe, 'candidate': candidate}[sys.argv[1]]()
