"""Serve a trusted TLS attachment over HTTP/1.1 or HTTP/2 through SOCKS."""

import json
from pathlib import Path
import socket
import socketserver
import ssl
import struct
import sys
import traceback
import hashlib
from time import monotonic, sleep

import peer

HOST = 'verified.https.test'
FILES = Path('/fixture')


def frame(kind: int, flags: int, stream: int, payload: bytes) -> bytes:
    return len(payload).to_bytes(3, 'big') + bytes([kind, flags]) + struct.pack('>I', stream) + payload


def field(name: str, value: str) -> bytes:
    key, val = name.encode('ascii'), value.encode('ascii')
    if len(key) >= 127 or len(val) >= 127:
        raise ValueError('fixture header is too long')
    return b'\x00' + bytes([len(key)]) + key + bytes([len(val)]) + val


def response_headers(partial: bool) -> bytes:
    headers = (bytes([0x8a if partial else 0x88]) + field('content-type', 'application/octet-stream')
               + field('content-disposition', 'attachment; filename=restart.bin') + field('accept-ranges', 'bytes')
               + field('etag', '"download-restart"') + field('last-modified', 'Sat, 01 Nov 2025 00:00:00 GMT'))
    if partial:
        headers += field('content-range', f'bytes {peer.PREFIX}-{len(peer.BODY) - 1}/{len(peer.BODY)}')
    return headers + field('content-length', str(len(peer.BODY) - (peer.PREFIX if partial else 0)))


def wait_release() -> None:
    deadline = monotonic() + 60
    while not (FILES / 'release').exists() and monotonic() < deadline:
        sleep(0.05)


class TLSDownloadPeer(peer.Peer):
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
        if (host, port) != (HOST, 443):
            self.request.sendall(b'\x05\x02\x00\x01\x00\x00\x00\x00\x00\x00')
            return
        self.request.sendall(b'\x05\x00\x00\x01\x7f\x00\x00\x01\x00\x00')
        with self.server.context.wrap_socket(self.request, server_side=True) as channel:
            alpn = channel.selected_alpn_protocol()
            with (FILES / 'connections.jsonl').open('a') as log:
                log.write(json.dumps({'host': host, 'port': port, 'alpn': alpn}) + '\n')
            try:
                if alpn == 'h2':
                    self.h2(channel)
                elif alpn == 'http/1.1':
                    self.h1(channel)
                else:
                    raise ValueError(f'unexpected ALPN: {alpn}')
            except Exception:
                with (FILES / 'errors.log').open('a') as log:
                    log.write(traceback.format_exc())
                raise

    def h1(self, channel: ssl.SSLSocket) -> None:
        request = b''
        while b'\r\n\r\n' not in request:
            data = channel.recv(4096)
            if not data:
                raise ConnectionError('TLS request ended')
            request += data
        with (FILES / 'requests.jsonl').open('a') as log:
            log.write(json.dumps({'protocol': 'http/1.1', 'request': request.decode('latin-1')}) + '\n')
        partial = not peer.HOLD_PREFIX or len((FILES / 'requests.jsonl').read_text().splitlines()) > 1
        headers = {key.lower(): value.strip() for key, value in
                   (line.split(b':', 1) for line in request.split(b'\r\n')[1:] if b':' in line)}
        if partial and (headers.get(b'range'), headers.get(b'if-range'), headers.get(b'accept-encoding')) != (
            b'bytes=131072-', b'"download-restart"', b'identity'
        ):
            raise ValueError(f'unexpected HTTP/1 resume request: {request!r}')
        payload = peer.BODY[peer.PREFIX:] if partial else peer.BODY[:peer.PREFIX]
        status = b'206 Partial Content' if partial else b'200 OK'
        extra = f'Content-Range: bytes {peer.PREFIX}-{len(peer.BODY) - 1}/{len(peer.BODY)}\r\n'.encode() if partial else b''
        length = len(peer.BODY) - (peer.PREFIX if partial else 0)
        with (FILES / 'served.jsonl').open('a') as log:
            log.write(json.dumps({'protocol': 'http/1.1', 'partial': partial, 'length': len(payload),
                                  'sha256': hashlib.sha256(payload).hexdigest()}) + '\n')
        channel.sendall(b'HTTP/1.1 ' + status + b'\r\nContent-Type: application/octet-stream\r\n'
                        b'Content-Disposition: attachment; filename=restart.bin\r\nAccept-Ranges: bytes\r\n'
                        b'ETag: "download-restart"\r\nLast-Modified: Sat, 01 Nov 2025 00:00:00 GMT\r\n'
                        + f'Content-Length: {length}\r\n'.encode() + extra + b'Connection: close\r\n\r\n' + payload)
        if not partial:
            wait_release()

    def h2(self, channel: ssl.SSLSocket) -> None:
        def exact(count: int) -> bytes:
            data = b''
            while len(data) < count:
                chunk = channel.recv(count - len(data))
                if not chunk:
                    raise ConnectionError('HTTP/2 connection ended')
                data += chunk
            return data

        def next_frame() -> tuple[int, int, int, bytes]:
            header = exact(9)
            length = int.from_bytes(header[:3], 'big')
            return header[3], header[4], int.from_bytes(header[5:9], 'big') & 0x7fffffff, exact(length)

        if exact(24) != b'PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n':
            raise ValueError('invalid HTTP/2 preface')
        channel.settimeout(30)
        channel.sendall(frame(4, 0, 0, b''))
        connection_window = 65535
        stream_window = 65535
        stream_id = 0
        while not stream_id:
            kind, flags, stream, payload = next_frame()
            if kind == 4 and not flags & 1:
                for offset in range(0, len(payload), 6):
                    identifier, value = struct.unpack_from('>HI', payload, offset)
                    if identifier == 4:
                        stream_window = value
                channel.sendall(frame(4, 1, 0, b''))
            elif kind == 8:
                delta = struct.unpack('>I', payload)[0] & 0x7fffffff
                if stream == 0:
                    connection_window += delta
            elif kind == 1:
                if not stream or flags & 5 != 5:
                    raise ValueError('unexpected HTTP/2 request headers')
                stream_id = stream
                with (FILES / 'requests.jsonl').open('a') as log:
                    log.write(json.dumps({'protocol': 'h2', 'flags': flags, 'stream': stream, 'hpack': payload.hex()}) + '\n')
        partial = not peer.HOLD_PREFIX or len((FILES / 'requests.jsonl').read_text().splitlines()) > 1
        channel.sendall(frame(1, 4, stream_id, response_headers(partial)))
        payload = peer.BODY[peer.PREFIX:] if partial else peer.BODY[:peer.PREFIX]
        sent = 0
        while sent < len(payload):
            amount = min(16384, len(payload) - sent, connection_window, stream_window)
            if amount:
                final = partial and sent + amount == len(payload)
                channel.sendall(frame(0, 1 if final else 0, stream_id, payload[sent:sent + amount]))
                sent += amount
                connection_window -= amount
                stream_window -= amount
                continue
            kind, flags, stream, data = next_frame()
            if kind == 8:
                delta = struct.unpack('>I', data)[0] & 0x7fffffff
                if stream == 0:
                    connection_window += delta
                elif stream == stream_id:
                    stream_window += delta
            elif kind == 4 and not flags & 1:
                channel.sendall(frame(4, 1, 0, b''))
            elif kind == 3:
                raise ConnectionError('browser reset the download stream')
        with (FILES / 'served.jsonl').open('a') as log:
            log.write(json.dumps({'protocol': 'h2', 'partial': partial, 'length': sent,
                                  'sha256': hashlib.sha256(payload).hexdigest()}) + '\n')
        if not partial:
            wait_release()
        else:
            while True:
                try:
                    kind, flags, stream, data = next_frame()
                except (ConnectionError, TimeoutError, ssl.SSLError):
                    return
                if kind == 6 and not flags & 1:
                    channel.sendall(frame(6, 1, 0, data))


def start() -> None:
    client = peer.Cdp.connect_when_ready()
    try:
        client.send('Browser.setDownloadBehavior', {'behavior': 'allow', 'downloadPath': peer.DOWNLOAD_PATH, 'eventsEnabled': True})
        page = client.page()
        client.send('Network.enable', session=page)
        navigation = client.send('Page.navigate', {'url': f'https://{HOST}/attachment'}, session=page)
        begin = client.wait_event('Browser.downloadWillBegin', timeout=15)
        deadline = monotonic() + 15
        events = []
        path = None
        while monotonic() < deadline:
            events.append(client.wait_event('Browser.downloadProgress', timeout=10))
            paths = list(peer.DOWNLOADS.glob('*.crdownload'))
            if len(paths) == 1 and paths[0].stat().st_size == peer.PREFIX:
                path = paths[0]
                break
        if path is None or path.read_bytes() != peer.BODY[:peer.PREFIX]:
            raise ValueError('download did not flush the exact prefix')
        certificates = client.send('Network.getCertificate', {'origin': f'https://{HOST}'}, session=page)
        responses = [event['params']['response'] for event in client.events if event.get('method') == 'Network.responseReceived' and event.get('sessionId') == page]
        sleep(12)
        print(json.dumps({'certificates': certificates, 'responses': responses, 'navigation': navigation, 'begin': begin, 'progress': events,
                          'partial_name': path.name, 'partial_size': path.stat().st_size}), flush=True)
    finally:
        client.close()


if __name__ == '__main__':
    if sys.argv[1] == 'serve':
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain('/fixture/chain.pem', '/fixture/key.pem')
        context.set_alpn_protocols([(FILES / 'protocol').read_text()])
        with socketserver.ThreadingTCPServer(('127.0.0.1', 1080), TLSDownloadPeer) as server:
            server.daemon_threads = True
            server.context = context
            (FILES / 'ready').touch()
            server.serve_forever()
    elif sys.argv[1] == 'start':
        start()
    else:
        peer.restart(resume=True)
