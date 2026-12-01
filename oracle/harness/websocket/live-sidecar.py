"""Drive Chromium and the Rust consumer against one SOCKS WebSocket peer."""

import base64
import importlib.util
import json
import socketserver
import ssl
import subprocess
import threading
import time
import zlib

spec = importlib.util.spec_from_file_location('anchor_sidecar', '/websocket/anchor-sidecar.py')
anchor = importlib.util.module_from_spec(spec)
spec.loader.exec_module(anchor)

PAGE = b'''<!doctype html><meta charset="utf-8"><script>
window.result = 'pending';
async function exchange(url) {
  return await new Promise((resolve, reject) => {
    const socket = new WebSocket(url, 'chat');
    const messages = [];
    socket.binaryType = 'arraybuffer';
    socket.onopen = () => { socket.send('hello'); socket.send(new Uint8Array([1, 2, 3])); };
    socket.onmessage = (event) => {
      messages.push(typeof event.data === 'string' ? event.data : Array.from(new Uint8Array(event.data)).map(x => x.toString(16).padStart(2, '0')).join(''));
      if (messages.length === 2) socket.close(3000, 'bye');
    };
    socket.onerror = () => reject(new Error('WebSocket error'));
    socket.onclose = event => resolve({protocol: socket.protocol, extensions: socket.extensions,
      text: messages[0], binary: messages[1], close: event.code.toString(16).padStart(4, '0') + Array.from(new TextEncoder().encode(event.reason)).map(x => x.toString(16).padStart(2, '0')).join('')});
  });
}
(async () => {
  try { window.result = JSON.stringify([await exchange('ws://verified.https.test/ws'), await exchange('wss://verified.https.test/ws')]); }
  catch (error) { window.result = JSON.stringify({error: String(error)}); }
})();
</script>'''
CAPTURES = []
LOCK = threading.Lock()


def server_frame(opcode, payload, compressor):
    compressed = compressor.compress(payload) + compressor.flush(zlib.Z_SYNC_FLUSH)
    compressed = compressed[:-4]
    if len(compressed) >= 126:
        raise ValueError('fixture frame is too long')
    return bytes([0xc0 | opcode, len(compressed)]) + compressed


class Socks(socketserver.BaseRequestHandler):
    def handle(self):
        self.request.settimeout(15)
        version, count = anchor.exact(self.request, 2)
        if version != 5 or anchor.exact(self.request, count) != b'\x00':
            raise ValueError('unexpected SOCKS methods')
        self.request.sendall(b'\x05\x00')
        _, command, _, kind = anchor.exact(self.request, 4)
        if command != 1 or kind != 3:
            raise ValueError('the request did not use a SOCKS domain')
        host = anchor.exact(self.request, anchor.exact(self.request, 1)[0]).decode('ascii')
        port = int.from_bytes(anchor.exact(self.request, 2), 'big')
        self.request.sendall(b'\x05\x00\x00\x01\x7f\x00\x00\x01\x00\x00')
        stream = self.request
        if host == 'verified.https.test' and port == 443:
            context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            context.set_alpn_protocols(['http/1.1'])
            context.load_cert_chain('/fixture/verified.chain.pem', '/fixture/verified.key.pem')
            stream = context.wrap_socket(stream, server_side=True)
        opened = anchor.read_head(stream)
        if opened is None:
            raise ConnectionError('peer closed before headers')
        head, rest = opened
        if host == 'anchor.test' and port == 80:
            stream.sendall(b'HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: %d\r\nConnection: close\r\n\r\n%s' % (len(PAGE), PAGE))
            return
        if host != 'verified.https.test' or port not in (80, 443):
            raise ValueError(f'unexpected SOCKS destination {host}:{port}')
        key = anchor.header(head, b'sec-websocket-key')
        if not key:
            raise ValueError('missing WebSocket key')
        stream.sendall(b'HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: '
                       + anchor.accept_key(key) + b'\r\nSec-WebSocket-Protocol: chat\r\nSec-WebSocket-Extensions: permessage-deflate\r\n\r\n')
        compressor = zlib.compressobj(wbits=-15)
        stream.sendall(server_frame(1, b'server', compressor) + server_frame(2, b'\x04\x05\x06', compressor))
        frames = anchor.read_frames(stream, rest)
        if not frames or frames[-1][0] & 0x0f != 8:
            raise ValueError('the client did not close')
        stream.sendall(b'\x88\x05\x0b\xb8bye')
        with LOCK:
            CAPTURES.append({'host': host, 'port': port, 'head': base64.b64encode(head).decode(),
                             'frames': base64.b64encode(b''.join(frames)).decode()})


def main():
    server = anchor.Server(('127.0.0.1', 1080), Socks)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    client = anchor.Cdp.connect_when_ready()
    try:
        page = client.page()
        client.send('Page.enable', session=page)
        client.send('Page.navigate', {'url': 'http://anchor.test/'}, session=page)
        deadline = time.monotonic() + 30
        while True:
            result = client.evaluate(page, 'window.result || "pending"')
            if result != 'pending':
                break
            if time.monotonic() >= deadline:
                raise TimeoutError('the browser WebSocket exchange did not finish')
            time.sleep(0.05)
        browser = json.loads(result)
        if not isinstance(browser, list) or len(browser) != 2:
            raise ValueError(f'unexpected browser result {browser}')
        with LOCK:
            initial = list(CAPTURES)
        if len(initial) != 2:
            raise ValueError(f'the browser completed {len(initial)} WebSocket connections')
        candidates = []
        for scheme, capture in zip(('ws', 'wss'), initial, strict=True):
            head = base64.b64decode(capture['head'])
            args = ['/candidate/live_anchor', scheme, anchor.header(head, b'origin').decode('latin-1'),
                    anchor.header(head, b'user-agent').decode('latin-1'), anchor.header(head, b'accept-language').decode('latin-1'),
                    '/fixture/root.der']
            result = subprocess.run(args, text=True, capture_output=True, timeout=30, check=True)
            candidates.append(dict(line.split(' ', 1) for line in result.stdout.splitlines()))
        with LOCK:
            captures = list(CAPTURES)
        print(json.dumps({'browser': browser, 'candidate': candidates, 'captures': captures}))
    finally:
        client.close()
        server.shutdown()
        server.server_close()
        thread.join(timeout=5)
        if thread.is_alive():
            raise RuntimeError('the SOCKS peer did not stop')


if __name__ == '__main__':
    main()
