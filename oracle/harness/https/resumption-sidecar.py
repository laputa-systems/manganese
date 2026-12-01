import json
import socketserver
import ssl
import sys
import threading
import time

sys.path.insert(0, '/launch')
from cdp import Cdp


def exact(sock, size):
    data = b''
    while len(data) < size:
        part = sock.recv(size - len(data))
        if not part:
            raise EOFError('SOCKS request ended')
        data += part
    return data


tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
tls.minimum_version = ssl.TLSVersion.TLSv1_2
tls.maximum_version = ssl.TLSVersion.TLSv1_2
tls.load_cert_chain('/fixture/verified.chain.pem', '/fixture/verified.key.pem')
tls.set_alpn_protocols(['http/1.1'])
connections = []


class Socks(socketserver.BaseRequestHandler):
    def handle(self):
        sock = self.request
        version, count = exact(sock, 2)
        if version != 5 or 0 not in exact(sock, count):
            raise RuntimeError('unexpected SOCKS greeting')
        sock.sendall(b'\x05\x00')
        version, command, _, kind = exact(sock, 4)
        if version != 5 or command != 1 or kind != 3:
            raise RuntimeError('unexpected SOCKS destination')
        host = exact(sock, exact(sock, 1)[0]).decode('ascii')
        port = int.from_bytes(exact(sock, 2), 'big')
        if host != 'verified.https.test' or port != 443:
            raise RuntimeError(f'unexpected destination {host}:{port}')
        sock.sendall(b'\x05\x00\x00\x01\x7f\x00\x00\x01\x00\x00')
        with tls.wrap_socket(sock, server_side=True) as stream:
            connection = {'resumed': stream.session_reused, 'version': stream.version()}
            connections.append(connection)
            head = b''
            while b'\r\n\r\n' not in head:
                part = stream.recv(4096)
                if not part:
                    raise EOFError('HTTP request ended')
                head += part
            connection['path'] = head.split(b' ', 2)[1].decode('ascii')
            stream.sendall(b'HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\nCache-Control: no-store\r\n\r\nok')


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True


server = Server(('127.0.0.1', 1080), Socks)
thread = threading.Thread(target=server.serve_forever, daemon=True)
thread.start()
client = Cdp.connect_when_ready()
observed = []
try:
    page = client.page()
    client.send('Network.enable', session=page)
    client.send('Network.setCacheDisabled', {'cacheDisabled': True}, session=page)
    for path in ('/first', '/second'):
        url = 'https://verified.https.test' + path
        client.send('Page.navigate', {'url': url}, session=page)
        deadline = time.monotonic() + 10
        response = None
        while time.monotonic() < deadline:
            event = client.wait_event('Network.responseReceived', session=page)
            if event['response']['url'] == url:
                response = event['response']
                break
        if response is None:
            raise RuntimeError(f'no response for {url}')
        details = response['securityDetails']
        chain = client.send('Network.getCertificate', {'origin': url}, session=page)['tableNames']
        observed.append({'ct': details['certificateTransparencyCompliance'], 'chain': chain})
finally:
    client.close()
    server.shutdown()
    server.server_close()
    thread.join(timeout=5)
print(json.dumps({'connections': connections, 'observed': observed}))
