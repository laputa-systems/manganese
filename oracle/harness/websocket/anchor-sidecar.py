import base64
import hashlib
import json
import socketserver
import struct
import sys
import threading
import time
import zlib

sys.path.insert(0, '/launch')
from cdp import Cdp

GUID = b'258EAFA5-E914-47DA-95CA-C5AB0DC85B11'
PAGE = b'''<!doctype html><meta charset="utf-8"><title>websocket anchor</title><script>
window.result = 'pending';
const ws = new WebSocket('ws://anchor.test/ws', 'chat');
ws.binaryType = 'arraybuffer';
ws.onopen = () => { ws.send('hello'); ws.send(new Uint8Array([1, 2, 3])); ws.close(3000, 'bye'); };
ws.onclose = (event) => { window.result = 'close ' + event.code + ' ' + event.reason; };
ws.onerror = () => { window.result = 'error'; };
</script>'''
CAPTURED = {}
LOCK = threading.Lock()


def accept_key(key):
    return base64.b64encode(hashlib.sha1(key + GUID).digest())


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True


def exact(request, count):
    data = b''
    while len(data) < count:
        chunk = request.recv(count - len(data))
        if not chunk:
            raise ConnectionError('closed')
        data += chunk
    return data


def read_head(request):
    data = b''
    while b'\r\n\r\n' not in data:
        chunk = request.recv(65536)
        if not chunk:
            return None
        data += chunk
    head, rest = data.split(b'\r\n\r\n', 1)
    return head + b'\r\n\r\n', rest


def header(head, name):
    for line in head.split(b'\r\n')[1:]:
        key, _, value = line.partition(b':')
        if key.strip().lower() == name:
            return value.strip()
    return b''


def read_frames(request, rest):
    data = bytearray(rest)
    frames = []
    while True:
        while len(data) < 2:
            chunk = request.recv(65536)
            if not chunk:
                return frames
            data += chunk
        first, second = data[0], data[1]
        length = second & 0x7F
        position = 2
        if length == 126:
            while len(data) < 4:
                chunk = request.recv(65536)
                if not chunk:
                    return frames
                data += chunk
            length = struct.unpack('>H', bytes(data[2:4]))[0]
            position = 4
        elif length == 127:
            while len(data) < 10:
                chunk = request.recv(65536)
                if not chunk:
                    return frames
                data += chunk
            length = struct.unpack('>Q', bytes(data[2:10]))[0]
            position = 10
        masked = second & 0x80
        if masked:
            position += 4
        while len(data) < position + length:
            chunk = request.recv(65536)
            if not chunk:
                return frames
            data += chunk
        frames.append(bytes(data[:position + length]))
        data = data[position + length:]
        if first & 0x0F == 0x8:
            return frames


class Socks(socketserver.BaseRequestHandler):
    def handle(self):
        self.request.settimeout(30)
        try:
            version, count = exact(self.request, 2)
            exact(self.request, count)
            if version != 5:
                return
            self.request.sendall(b'\x05\x00')
            _, command, _, kind = exact(self.request, 4)
            if command != 1 or kind != 3:
                return
            exact(self.request, exact(self.request, 1)[0])
            exact(self.request, 2)
            self.request.sendall(b'\x05\x00\x00\x01\x7f\x00\x00\x01\x00\x00')
            opened = read_head(self.request)
            if opened is None:
                return
            head, rest = opened
            if b'upgrade: websocket' in head.lower():
                self.websocket(head, rest)
                return
            self.request.sendall(b'HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: %d\r\nConnection: close\r\n\r\n%s' % (len(PAGE), PAGE))
        except (OSError, ConnectionError):
            return

    def websocket(self, head, rest):
        key = header(head, b'sec-websocket-key')
        response = b'HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ' + accept_key(key) + b'\r\nSec-WebSocket-Protocol: chat\r\nSec-WebSocket-Extensions: permessage-deflate\r\n\r\n'
        self.request.sendall(response)
        stream = zlib.compressobj(level=-1, wbits=-15, memLevel=8, strategy=zlib.Z_DEFAULT_STRATEGY)
        compressed = stream.compress(b'server') + stream.flush(zlib.Z_SYNC_FLUSH)
        self.request.sendall(b'\xc1' + bytes([len(compressed) - 4]) + compressed[:-4])
        frames = read_frames(self.request, rest)
        with LOCK:
            CAPTURED['request'] = base64.b64encode(head).decode()
            CAPTURED['frames'] = base64.b64encode(b''.join(frames)).decode()
        self.request.sendall(b'\x88\x05\x0b\xb8bye')


def observe(client, page):
    deadline = time.monotonic() + 30
    client.send('Page.enable', session=page)
    client.send('Page.navigate', {'url': 'http://anchor.test/'}, session=page)
    while time.monotonic() < deadline:
        result = client.evaluate(page, 'window.result || "pending"')
        if result != 'pending':
            return result
        time.sleep(0.1)
    return 'timeout'


def main():
    server = Server(('127.0.0.1', 1080), Socks)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    client = Cdp.connect_when_ready()
    result = 'timeout'
    try:
        page = client.page()
        client.send('Network.enable', session=page)
        client.send('Network.setCacheDisabled', {'cacheDisabled': True}, session=page)
        result = observe(client, page)
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=5)
        if thread.is_alive():
            raise RuntimeError('anchor server thread did not stop')
        client.close()
    print(json.dumps({'result': result, 'captured': CAPTURED}))


if __name__ == '__main__':
    main()
