"""Loopback WebSocket peer for the embedded page and direct host comparison."""

import base64
import hashlib
from http.server import BaseHTTPRequestHandler
from queue import SimpleQueue
from threading import Event


def frame(handler: BaseHTTPRequestHandler) -> tuple[int, bytes]:
    header = handler.rfile.read(2)
    if len(header) != 2 or not 128 <= header[1] <= 254:
        raise ValueError(f'missing, unmasked or oversized test frame: {header!r}')
    length = header[1] - 128
    if length == 126:
        extended = handler.rfile.read(2)
        length = int.from_bytes(extended, 'big')
        if len(extended) != 2 or not 126 <= length <= 4096:
            raise ValueError('invalid extended frame size')
    mask = handler.rfile.read(4)
    data = handler.rfile.read(length)
    if len(mask) != 4 or len(data) != length:
        raise ValueError('truncated client frame')
    return header[0], bytes(byte ^ mask[i % 4] for i, byte in enumerate(data))


class Relay:
    """Terminate the appliance SOCKS5 handshake before the loopback HTTP fixture."""

    def __init__(self) -> None:
        self.destinations: list[tuple[str, int]] = []

    def accept(self, request: BaseHTTPRequestHandler) -> bool:
        if request.rfile.read(3) != b'\x05\x01\x00':
            return False
        request.wfile.write(b'\x05\x00')
        header = request.rfile.read(5)
        if len(header) != 5 or header[:4] != b'\x05\x01\x00\x03':
            return False
        host = request.rfile.read(header[4]).decode('ascii')
        port = int.from_bytes(request.rfile.read(2), 'big')
        self.destinations.append((host, port))
        allowed = (host, port) in [('forms.test', 80), ('127.0.0.1', 8081), ('100.96.0.1', 8080)]
        request.wfile.write(bytes([5, 0 if allowed else 2, 0, 1, 127, 0, 0, 1, 0, 0]))
        return allowed


class Peer:
    def __init__(self, *, origin: str | None = None) -> None:
        self.origin = origin
        self.accepted = Event()
        self.done: SimpleQueue[Exception | list[tuple[int, bytes]]] = SimpleQueue()

    def serve(self, handler: BaseHTTPRequestHandler) -> None:
        try:
            self.done.put(self.exchange(handler))
        except (ValueError, OSError) as error:
            self.done.put(error)

    def check(self, expected: list[tuple[int, bytes]]) -> None:
        frames = self.done.get(timeout=5)
        if isinstance(frames, Exception):
            raise frames
        if frames != expected:
            raise ValueError(f'wrong socket frames: {frames!r}')

    def exchange(self, handler: BaseHTTPRequestHandler) -> list[tuple[int, bytes]]:
        handler.close_connection = True
        headers = handler.headers
        origin = self.origin or f'http://127.0.0.1:{handler.server.server_port}'
        key = headers.get('Sec-WebSocket-Key', '').encode('ascii')
        if (headers.get('Origin') != origin or headers.get('Cookie') != 'hidden=yes'
                or headers.get('Connection', '').lower() != 'upgrade'
                or headers.get('Upgrade', '').lower() != 'websocket' or headers.get('Sec-WebSocket-Version') != '13'
                or len(base64.b64decode(key, validate=True)) != 16):
            raise ValueError('missing or incorrect WebSocket request headers')
        if handler.path == '/pending':
            self.accepted.set()
            if handler.rfile.read(1):
                raise ValueError('bytes sent while waiting for an upgrade')
            return []
        if handler.path == '/denied':
            handler.send_error(404)
            return []
        accept = hashlib.sha1(key + b'258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest()
        handler.protocol_version = 'HTTP/1.1'
        handler.send_response(101)
        handler.send_header('Connection', 'Upgrade')
        handler.send_header('Upgrade', 'websocket')
        handler.send_header('Sec-WebSocket-Accept', base64.b64encode(accept).decode('ascii'))
        handler.end_headers()
        if handler.path == '/overflow':
            if handler.rfile.read(1):
                raise ValueError('aborted message batch reached the peer')
            return []
        if handler.path == '/limit':
            messages = [frame(handler) for _ in range(16)]
            handler.wfile.write(b'\x88\x02\x03\xf6')
            return [*messages, frame(handler)]
        text = frame(handler)
        binary = frame(handler)
        if text[0] != 0x81 or len(text[1]) < 3 or binary[0] != 0x82:
            raise ValueError(f'expected text followed by binary, got {text!r} and {binary!r}')
        handler.wfile.write(b'\x89\x01q')
        pong = frame(handler)
        handler.wfile.write(b'\x01\x03' + text[1][:3] + bytes([0x80, len(text[1]) - 3]) + text[1][3:])
        handler.wfile.write(bytes([0x82, len(binary[1])]) + binary[1])
        close = frame(handler)
        handler.wfile.write(bytes([0x88, len(close[1])]) + close[1])
        return [text, binary, pong, close]
