import base64
import json
import pathlib
import shutil
import socket
import socketserver
import ssl
import struct
import subprocess
import sys
import threading
import time

sys.path.insert(0, '/launch')
from cdp import Cdp
from probe import readiness, shutdown

CONFIG = json.loads(sys.argv[1])
CASES = {case['host']: case for case in CONFIG['cases']}
PAGE = base64.b64decode(CONFIG['page'])
SOCKS = CONFIG['socks']
HANDSHAKES = {case['name']: [] for case in CONFIG['cases']}
CONNECTS = {case['name']: [] for case in CONFIG['cases']}
CLIENTHELLOS = {}
H2FRAMES = {}
FIRST_HEADERS = {}
REQUEST_COOKIES = []
NATIVE_REQUESTS = []
H2SERVER = {}
H1_FALLBACK = {}
H1_ALPN = {}
H2_GOAWAY_STREAMS = {}
H2_UPLOADS = {}
IDLE_READY = threading.Event()
IDLE_SHUTDOWN = threading.Event()
IDLE_DONE = threading.Event()
IDLE_RESULT = {}
IDLE_PING = b'mng-idle'
H2_RESET_REASONS = {'cancel': 8, 'http1_required': 13, 'rst_no_error': 0}
H2_GOAWAY_REASONS = {'goaway': 0, 'goaway_protocol': 1, 'goaway_http1_required': 13}
FORCED = {case['name']: [] for case in CONFIG['cases']}
NETWORK = {}
H2_RESPONSE_SEEN = {case['name']: threading.Event() for case in CONFIG['cases'] if case['h2_after_headers']}
EARLY_RESPONSE_SENT = {case['name']: threading.Event() for case in CONFIG['cases'] if case['stream_early_close_secs'] == 2}
PENDING_NAVIGATION = threading.Event()
LOCK = threading.Lock()


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True


def context(case):
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.set_ciphers('DEFAULT:@SECLEVEL=0')
    if case.get('fallback_alpn'):
        tls.set_alpn_protocols(['h2', 'http/1.1'])
    elif case.get('http2'):
        tls.set_alpn_protocols(['h2'])
    elif case['misdirected_h2'] or case['http1_alpn']:
        tls.set_alpn_protocols(['http/1.1'])
    tls.load_cert_chain(f"/fixture/{case['chain']}", f"/fixture/{case['key']}")
    return tls


def split_chain(path, name):
    blocks = [block + '-----END CERTIFICATE-----\n' for block in path.read_text().split('-----END CERTIFICATE-----')[:-1]]
    leaf = pathlib.Path(f'/tmp/{name}.leaf.pem')
    leaf.write_text(blocks[0])
    chain = pathlib.Path(f'/tmp/{name}.chain.pem')
    chain.write_text(''.join(blocks[1:]))
    return leaf, chain


def forced_server(case):
    """The case's forced-suite peer, started from its command template on a free loopback port."""
    force = case['force']
    probe = socket.socket()
    probe.bind(('127.0.0.1', 0))
    port = probe.getsockname()[1]
    probe.close()
    leaf, chain = split_chain(pathlib.Path(f"/fixture/{case['chain']}"), f"{case['name']}-{port}")
    values = {'port': port, 'leaf': leaf, 'chain': chain, 'key': f"/fixture/{case['key']}"}
    command = [part.format(**values) for part in force['command']]
    if chain.read_text():
        command += [part.format(**values) for part in force['chain_arguments']]
    return port, subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)


def bridge(left, right):
    def pump(source, destination):
        try:
            while True:
                data = source.recv(65536)
                if not data:
                    break
                destination.sendall(data)
        except OSError:
            pass
        try:
            destination.shutdown(socket.SHUT_WR)
        except OSError:
            pass
    thread = threading.Thread(target=pump, args=(left, right), daemon=True)
    thread.start()
    pump(right, left)
    thread.join(timeout=5)


def serve_forced(case, client):
    program = case['force']['command'][0]
    if shutil.which(program) is None:
        raise RuntimeError(f'{program} is not installed in the sidecar image')
    port, server = forced_server(case)
    upstream = None
    try:
        deadline = time.monotonic() + 5
        while True:
            try:
                upstream = socket.create_connection(('127.0.0.1', port), timeout=5)
                break
            except OSError:
                if time.monotonic() >= deadline:
                    raise
                time.sleep(0.02)
        client.settimeout(30)
        upstream.settimeout(30)
        bridge(client, upstream)
    finally:
        if upstream is not None:
            upstream.close()
        try:
            _, error = server.communicate(timeout=10)
        except subprocess.TimeoutExpired:
            server.kill()
            _, error = server.communicate()
        lines = [line for line in error.decode('utf-8', 'replace').splitlines()
                 if 'error' in line.lower() or 'alert' in line.lower() or 'SSL_accept' in line]
        with LOCK:
            FORCED[case['name']].append({'exit': server.returncode, 'events': lines[-8:]})

class PeerEof(ConnectionError):
    """The peer closed the TCP stream without resetting it."""


class Channel:
    def __init__(self, case, request, deadline):
        self.incoming = ssl.MemoryBIO()
        self.outgoing = ssl.MemoryBIO()
        self.tls = context(case).wrap_bio(self.incoming, self.outgoing, server_side=True)
        self.request = request
        self.deadline = deadline
        self.clienthello = None

    def pump(self):
        data = self.outgoing.read()
        if data:
            self.request.sendall(data)

    def feed(self):
        remaining = self.deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError('tls deadline')
        self.request.settimeout(remaining)
        chunk = self.request.recv(65536)
        if not chunk:
            raise PeerEof('closed')
        self.incoming.write(chunk)
        return chunk

    def handshake(self):
        first = None
        try:
            self.tls.do_handshake()
        except ssl.SSLWantReadError:
            header = None
            while header is None:
                header = self.exact_record_header()
            length = int.from_bytes(header[3:5], 'big')
            first = header + self.exact_bytes(length)
            self.clienthello = first
            self.incoming.write(first)
            while True:
                try:
                    self.tls.do_handshake()
                    break
                except ssl.SSLWantReadError:
                    self.pump()
                    self.feed()

    def exact_record_header(self):
        data = b''
        while len(data) < 5:
            chunk = self.request.recv(5 - len(data))
            if not chunk:
                raise ConnectionError('closed')
            data += chunk
        return data

    def exact_bytes(self, count):
        data = b''
        while len(data) < count:
            chunk = self.request.recv(count - len(data))
            if not chunk:
                raise ConnectionError('closed')
            data += chunk
        return data

    def recv(self):
        while True:
            try:
                return self.tls.read(65536)
            except ssl.SSLWantReadError:
                self.pump()
                self.feed()

    def send(self, data):
        while data:
            try:
                written = self.tls.write(data)
            except ssl.SSLWantWriteError:
                self.pump()
                continue
            data = data[written:]
            self.pump()

    def close(self):
        try:
            self.tls.unwrap()
        except (ssl.SSLError, OSError, ValueError):
            pass
        self.request.close()


def h2_frame(kind, flags, stream, payload):
    return len(payload).to_bytes(3, 'big') + bytes([kind, flags]) + struct.pack('>I', stream) + payload


def h2_exchange(channel, case):
    name = case['name']
    data = bytearray()

    def fill(length):
        while len(data) < length:
            try:
                chunk = channel.recv()
            except TimeoutError:
                with LOCK:
                    H2FRAMES[name] = bytes(data).hex()
                raise
            if not chunk:
                with LOCK:
                    H2FRAMES[name] = bytes(data).hex()
                return False
            data.extend(chunk)
        return True

    def observe_idle(offset):
        channel.send(h2_frame(6, 0, 0, IDLE_PING))
        frames = []
        closed = False
        try:
            while fill(offset + 9):
                size = int.from_bytes(data[offset:offset + 3], 'big')
                end = offset + 9 + size
                if not fill(end):
                    break
                kind, flags = data[offset + 3:offset + 5]
                frames.append(kind)
                if kind == 6 and flags == 1 and data[offset + 9:end] == IDLE_PING:
                    IDLE_READY.set()
                offset = end
            closed = len(data) == offset
        except PeerEof:
            closed = len(data) == offset
        finally:
            with LOCK:
                IDLE_RESULT.update({'frames': frames, 'closed': closed, 'ping_ack': IDLE_READY.is_set(),
                                    'during_shutdown': IDLE_SHUTDOWN.is_set()})
            IDLE_DONE.set()

    if not fill(24):
        return
    channel.send(h2_frame(4, 0, 0, b''))
    offset = 24
    refusals = case['h2_refusals']
    while True:
        if not fill(offset + 9):
            return
        length = int.from_bytes(data[offset:offset + 3], 'big')
        if not fill(offset + 9 + length):
            return
        kind, flags = data[offset + 3], data[offset + 4]
        stream = int.from_bytes(data[offset + 5:offset + 9], 'big')
        if kind == 4 and not flags & 1:
            channel.send(h2_frame(4, 1, 0, b''))
        if kind == 1:
            request_end = offset + 9 + length
            with LOCK:
                FIRST_HEADERS.setdefault(name, bytes(data[offset:request_end]).hex())
            if case['stream_early_close_secs'] is not None and case['stream_chunks'] is not None and not flags & 1:
                block = b'\x88\x00\x0econtent-length\x015'
                channel.send(h2_frame(1, 4, stream, block) + h2_frame(0, 1, stream, b'early'))
                if name in EARLY_RESPONSE_SENT:
                    EARLY_RESPONSE_SENT[name].set()
                with LOCK:
                    H2SERVER[name] = {'stream': stream, 'early': True}
                    H2FRAMES[name] = bytes(data[:request_end]).hex()
                time.sleep(case['stream_early_close_secs'])
                if case['stream_early_close_secs'] == 2:
                    drained = 0
                    timeout = channel.request.gettimeout()
                    channel.request.setblocking(False)
                    try:
                        prior = bytearray(data[request_end:])
                        try:
                            while chunk := channel.tls.read(65536):
                                prior.extend(chunk)
                        except ssl.SSLWantReadError:
                            pass
                        encrypted = channel.request.recv(65536, socket.MSG_PEEK)
                        channel.incoming.write(encrypted)
                        plaintext = bytearray()
                        try:
                            while chunk := channel.tls.read(65536):
                                plaintext.extend(chunk)
                        except ssl.SSLWantReadError:
                            pass
                        def upload_data(frames):
                            upload = bytearray()
                            while len(frames) >= 9:
                                end = 9 + int.from_bytes(frames[:3], 'big')
                                if len(frames) < end:
                                    break
                                if frames[3] == 0 and int.from_bytes(frames[5:9], 'big') == stream:
                                    upload.extend(frames[9:end])
                                del frames[:end]
                            if frames:
                                raise ValueError('partial H2 frame in upload observation')
                            return upload
                        prior_upload = upload_data(prior)
                        upload = upload_data(plaintext)
                        if case['stream_early_drain']:
                            try:
                                while chunk := channel.request.recv(65536):
                                    drained += len(chunk)
                            except BlockingIOError:
                                pass
                    finally:
                        channel.request.settimeout(timeout)
                    with LOCK:
                        H2SERVER[name].update(peeked=len(encrypted), upload=upload.hex(), prior_upload=prior_upload.hex(), drained=drained)
                return
            if ((case['post_value'] is not None and (not case['same_origin_form'] or not flags & 1))
                    or (case['stream_chunks'] is not None and not flags & 1)):
                upload = bytearray()
                if not flags & 1:
                    while fill(request_end + 9):
                        size = int.from_bytes(data[request_end:request_end + 3], 'big')
                        end = request_end + 9 + size
                        if not fill(end):
                            return
                        next_kind, next_flags = data[request_end + 3:request_end + 5]
                        next_stream = int.from_bytes(data[request_end + 5:request_end + 9], 'big')
                        if next_kind == 0 and next_stream == stream:
                            upload.extend(data[request_end + 9:end])
                            if next_flags & 1:
                                request_end = end
                                break
                        request_end = end
                    else:
                        return
                with LOCK:
                    H2_UPLOADS.setdefault(name, []).append({'stream': stream, 'body': upload.hex()})
                    if case['stream_chunks'] is not None or case['same_origin_form']:
                        H2FRAMES[name] = bytes(data[:request_end]).hex()
            if case['h2_refusals']:
                with LOCK:
                    H2FRAMES[name] = bytes(data[:request_end]).hex()
            if refusals:
                channel.send(h2_frame(3, 0, stream, struct.pack('>I', 7)))
                refusals -= 1
                offset = request_end
                continue
            if case['h2_end'] in H2_GOAWAY_REASONS:
                with LOCK:
                    H2_GOAWAY_STREAMS.setdefault(name, []).append(stream)
                reason = H2_GOAWAY_REASONS[case['h2_end']]
                channel.send(h2_frame(7, 0, 0, struct.pack('>II', 0, reason)))
                channel.request.shutdown(socket.SHUT_WR)
                return
            if case['h2_end'] == 'eof':
                channel.request.shutdown(socket.SHUT_WR)
                return
            if case['h2_end'] in H2_RESET_REASONS:
                reason = H2_RESET_REASONS[case['h2_end']]
                channel.send(h2_frame(3, 0, stream, struct.pack('>I', reason)))
                channel.request.shutdown(socket.SHUT_WR)
                return
            if case['h2_response'] is None or (case['stream_bootstrap_default'] and flags & 1):
                body = b'<link rel="icon" href="data:,">' if CONFIG['observe_idle_shutdown'] or case['same_origin_form'] else b''
                content_length = str(len(body)).encode('ascii')
                block = (b'\x88\x00\x0econtent-length' + bytes([len(content_length)]) + content_length
                         + b'\x00\x0ccontent-type\x09text/html')
                frames = [h2_frame(1, 4, stream, block), h2_frame(0, 1, stream, body)]
            else:
                frames = [h2_frame(kind, flags, stream, bytes.fromhex(payload))
                          for kind, flags, payload in case['h2_response']]
            for frame in frames:
                channel.send(frame)
            if after_headers := case['h2_after_headers']:
                if not H2_RESPONSE_SEEN[name].wait(5):
                    raise TimeoutError('the browser did not publish the H2 response headers')
                for kind, flags, payload in after_headers:
                    frame = h2_frame(kind, flags, stream, bytes.fromhex(payload))
                    channel.send(frame)
                    frames.append(frame)
            with LOCK:
                if not H2SERVER.get(name, {}).get('early'):
                    H2SERVER[name] = {'stream': stream, 'frames': [frame.hex() for frame in frames]}
            offset = request_end
            if (case['stream_chunks'] is not None or case['same_origin_form']) and flags & 1:
                continue
            if CONFIG['observe_idle_shutdown']:
                observe_idle(offset)
                return
            channel.deadline = time.monotonic() + 2
            for _ in range(4):
                try:
                    if not fill(offset + 9):
                        break
                    trailing_length = int.from_bytes(data[offset:offset + 3], 'big')
                    if not fill(offset + 9 + trailing_length):
                        break
                    if data[offset + 3] == 4 and data[offset + 4] & 1:
                        break
                    offset += 9 + trailing_length
                except TimeoutError:
                    break
            with LOCK:
                H2FRAMES[name] = bytes(data).hex()
            return
        offset += 9 + length


class Socks(socketserver.BaseRequestHandler):
    def exact(self, count):
        data = b''
        while len(data) < count:
            chunk = self.request.recv(count - len(data))
            if not chunk:
                raise ConnectionError('closed')
            data += chunk
        return data

    def handle(self):
        self.request.settimeout(20)
        deadline = time.monotonic() + 20
        try:
            version, count = self.exact(2)
            self.exact(count)
            if version != 5:
                return
            self.request.sendall(b'\x05\x00')
            _, command, _, kind = self.exact(4)
            if command != 1:
                return
            if kind == 3:
                host = self.exact(self.exact(1)[0]).decode('ascii')
            elif kind == 1:
                host = '.'.join(str(byte) for byte in self.exact(4))
            else:
                return
            port = struct.unpack('!H', self.exact(2))[0]
            case = CASES.get(host)
            if case is None or port != SOCKS['https_port']:
                reply = b'\x05\x02\x00\x01\x00\x00\x00\x00\x00\x00'
                self.request.sendall(reply)
                return
            if case.get('failure') == 'socks_rejected':
                reply = b'\x05\x02\x00\x01\x00\x00\x00\x00\x00\x00'
            else:
                reply = b'\x05\x00\x00\x01\x7f\x00\x00\x01' + struct.pack('!H', SOCKS['https_port'])
            self.request.sendall(reply)
            with LOCK:
                connects = CONNECTS[case['name']]
                connects.append({'host': host, 'port': port, 'reply': reply.hex()})
                attempt = len(connects)
            first = attempt == 1
            if case.get('failure') == 'socks_rejected':
                return
            if case.get('failure') == 'tls_alert':
                header = self.exact(5)
                self.exact(int.from_bytes(header[3:], 'big'))
                if header[0] != 22:
                    raise ValueError('expected a TLS handshake record')
                self.request.sendall(b'\x15\x03\x03\x00\x02\x02\x32')
                return
            if case.get('force'):
                try:
                    serve_forced(case, self.request)
                except Exception as error:
                    with LOCK:
                        FORCED[case['name']].append({'error': f'{type(error).__name__}: {error}'})
                return
            if CONFIG.get('capture_clienthello'):
                channel = Channel(case, self.request, deadline)
                channel.handshake()
                with LOCK:
                    HANDSHAKES[case['name']].append('handshake completed')
                request = b''
                while b'\r\n\r\n' not in request:
                    chunk = channel.recv()
                    if not chunk:
                        return
                    request += chunk
                if request.partition(b'\r\n')[0] == b'GET ' + case['path'].encode('ascii') + b' HTTP/1.1':
                    with LOCK:
                        CLIENTHELLOS.setdefault(case['name'], channel.clienthello.hex())
                channel.send(PAGE)
                channel.close()
                return
            if case['h2_end'] in ('http1_required', 'goaway_http1_required') and not first:
                channel = Channel({**case, 'fallback_alpn': True}, self.request, deadline)
                channel.handshake()
                protocol = channel.tls.selected_alpn_protocol()
                with LOCK:
                    HANDSHAKES[case['name']].append('handshake completed')
                    H1_FALLBACK[case['name']] = {'alpn': protocol}
                if protocol != 'h2':
                    request = b''
                    while b'\r\n\r\n' not in request:
                        chunk = channel.recv()
                        if not chunk:
                            return
                        request += chunk
                    headers, body = request.split(b'\r\n\r\n', 1)
                    content_length = None
                    for line in headers.split(b'\r\n')[1:]:
                        name, _, value = line.partition(b':')
                        if name.lower() == b'content-length':
                            content_length = int(value)
                            break
                    if content_length is None:
                        if case['post_value'] is not None:
                            raise ValueError('the fallback POST did not declare a Content-Length')
                        content_length = 0
                    if content_length < 0:
                        raise ValueError('negative fallback Content-Length')
                    while len(body) < content_length:
                        chunk = channel.recv()
                        if not chunk:
                            return
                        body += chunk
                    with LOCK:
                        observation = H1_FALLBACK[case['name']]
                        observation['request_line'] = headers.split(b'\r\n', 1)[0].decode('ascii')
                        observation['body'] = body.hex()
                    channel.send(PAGE)
                channel.close()
                return
            if case['misdirected_h2'] and not first:
                case = {**case, 'http2': True}
            if case['h2_goaways']:
                case = {**case, 'h2_end': 'goaway' if attempt <= case['h2_goaways'] else None,
                        'h2_refusals': case['h2_refusals'] if first else 0}
            if case.get('http2'):
                channel = Channel(case, self.request, deadline)
                channel.handshake()
                with LOCK:
                    HANDSHAKES[case['name']].append('handshake completed')
                try:
                    h2_exchange(channel, case)
                except Exception as error:
                    with LOCK:
                        if case['name'] not in H2FRAMES:
                            H2FRAMES[case['name']] = f'error: {type(error).__name__}: {error}'
                channel.close()
                return
            try:
                tls = context(case).wrap_socket(self.request, server_side=True)
            except (ssl.SSLError, OSError) as error:
                with LOCK:
                    HANDSHAKES[case['name']].append(f'handshake ended: {type(error).__name__}')
                return
            with LOCK:
                HANDSHAKES[case['name']].append('handshake completed')
                if case['http1_alpn']:
                    H1_ALPN.setdefault(case['name'], []).append(tls.selected_alpn_protocol())
            request = b''
            while b'\r\n\r\n' not in request:
                chunk = tls.recv(65536)
                if not chunk:
                    return
                request += chunk
            if case['supersede'] and request.startswith(b'GET /pending HTTP/1.1\r\n'):
                PENDING_NAVIGATION.set()
                tls.recv(1)
                tls.close()
                return
            if case['misdirected_h2']:
                tls.sendall(b'HTTP/1.1 421 Misdirected Request\r\nContent-Length: 0\r\n\r\n')
                tls.recv(1)
            else:
                path = request.partition(b'\r\n')[0].split(b' ')[1].decode('ascii')
                if 'native_redirect_requests' in CONFIG:
                    fields = [line.split(b':', 1) for line in request.split(b'\r\n\r\n', 1)[0].split(b'\r\n')[1:]]
                    with LOCK:
                        NATIVE_REQUESTS.append((path, [(name.lower().decode(), value.strip().decode()) for name, value in fields]))
                if CONFIG.get('capture_request_cookies') and path != '/favicon.ico':
                    values = [line.partition(b':')[2].strip().decode('ascii')
                              for line in request.partition(b'\r\n\r\n')[0].split(b'\r\n')[1:]
                              if line.partition(b':')[0].lower() == b'cookie']
                    with LOCK:
                        REQUEST_COOKIES.append([case['host'], path, values])
                response = case['http1_routes'].get(path, case['http1_response'])
                tls.sendall(base64.b64decode(response) if response is not None else PAGE)
            tls.close()
        except (OSError, ConnectionError, ValueError):
            return


def observe(client, page, url, events=None, *, post_value=None, stream_chunks=None, stream_pending=False, same_origin_form: bool = False,
            early_response_sent: threading.Event | None = None,
            response_seen: threading.Event | None = None):
    requests, results = set(), {}
    deadline = time.monotonic() + 30
    if stream_chunks is not None:
        client.send('Page.enable', session=page)
        client.send('Page.navigate', {'url': url + '?bootstrap'}, session=page)
        client.wait_event('Page.loadEventFired', session=page)
        expression = f'''(() => {{
            const chunks = {json.dumps(stream_chunks)};
            const pending = {json.dumps(stream_pending)};
            const gated = {json.dumps(early_response_sent is not None)};
            const release = new Promise(resolve => {{ window.releaseUpload = resolve; }});
            const encoder = new TextEncoder();
            const body = new ReadableStream({{
                async pull(controller) {{
                    if (gated) await release;
                    if (chunks.length === 0) {{
                        controller.close();
                    }} else {{
                        controller.enqueue(encoder.encode(chunks.shift()));
                        if (pending) await new Promise(() => {{}});
                        await new Promise(resolve => setTimeout(resolve, 0));
                    }}
                }}
            }});
            return fetch({json.dumps(url)}, {{
                method: 'POST', body, duplex: 'half',
                headers: {{'content-type': 'application/octet-stream'}}
            }});
        }})()'''
        reply = client.send('Runtime.evaluate', {'expression': expression}, session=page)
        if 'exceptionDetails' in reply:
            raise RuntimeError(f'streamed fetch failed: {reply["exceptionDetails"]}')
        if early_response_sent is not None:
            if not early_response_sent.wait(5):
                raise RuntimeError('early response was not sent before releasing the upload')
            client.send('Runtime.evaluate', {'expression': 'window.releaseUpload()'}, session=page)
    elif same_origin_form:
        client.send('Page.enable', session=page)
        client.send('Page.navigate', {'url': url + '?bootstrap'}, session=page)
        client.wait_event('Page.loadEventFired', session=page)
        expression = f'''(() => {{
            const form = document.createElement('form');
            form.method = 'POST';
            form.action = {json.dumps(url)};
            const input = document.createElement('input');
            input.name = 'note';
            input.value = {json.dumps(post_value)};
            form.append(input);
            const button = document.createElement('button');
            button.type = 'submit';
            button.textContent = 'Submit';
            form.append(button);
            document.body.append(form);
            const rect = button.getBoundingClientRect();
            return {{x: rect.x + rect.width / 2, y: rect.y + rect.height / 2}};
        }})()'''
        reply = client.send('Runtime.evaluate', {'expression': expression, 'returnByValue': True}, session=page)
        if 'exceptionDetails' in reply:
            raise RuntimeError(f'form setup failed: {reply["exceptionDetails"]}')
        point = reply['result']['value']
        client.send('Input.dispatchMouseEvent', {'type': 'mousePressed', 'button': 'left', 'clickCount': 1, **point}, session=page)
        client.send('Input.dispatchMouseEvent', {'type': 'mouseReleased', 'button': 'left', 'clickCount': 1, **point}, session=page)
    elif post_value is None:
        results['navigate'] = client.send('Page.navigate', {'url': url}, session=page)
    else:
        expression = f'''(() => {{
            const form = document.createElement('form');
            form.method = 'POST';
            form.action = {json.dumps(url)};
            const input = document.createElement('input');
            input.name = 'note';
            input.value = {json.dumps(post_value)};
            form.append(input);
            document.body.append(form);
            form.submit();
        }})()'''
        reply = client.send('Runtime.evaluate', {'expression': expression}, session=page)
        if 'exceptionDetails' in reply:
            raise RuntimeError(f'form submission failed: {reply["exceptionDetails"]}')
    while time.monotonic() < deadline:
        try:
            event = client.wait_event_any(page, deadline)
        except TimeoutError:
            break
        method, params = event.get('method'), event.get('params', {})
        request_id = params.get('requestId')
        navigation = method == 'Network.requestWillBeSent' and params['request']['url'] == url
        if events is not None and method.startswith('Network.') and (navigation or request_id in requests):
            events.append({'method': method, 'params': params})
        if navigation:
            requests.add(request_id)
        elif request_id in requests and method == 'Network.responseReceived':
            if response_seen is not None:
                response_seen.set()
            details = params['response'].get('securityDetails', {})
            results['ct'] = details.get('certificateTransparencyCompliance')
            results['security'] = {name: details.get(name) for name in ('protocol', 'cipher', 'keyExchange')}
        elif request_id in requests and method == 'Network.loadingFinished':
            results['error'] = 'OK'
            if CONFIG.get('capture_document') or CONFIG.get('capture_response_body'):
                results['body'] = client.send('Network.getResponseBody', {'requestId': request_id}, session=page)
            chain = client.send('Network.getCertificate', {'origin': url.rstrip('/')}, session=page)
            results['chain'] = chain['tableNames']
            return results
        elif request_id in requests and method == 'Network.loadingFailed':
            results['error'] = params['errorText']
            return results
    results['timeout'] = True
    return results


def wait_event_any(self, session, deadline):
    while True:
        for event in list(self.events):
            if event.get('sessionId') == session and 'method' in event:
                self.events.remove(event)
                return event
        if time.monotonic() >= deadline:
            raise TimeoutError('no event')
        self.events.append(self._receive(deadline))


Cdp.wait_event_any = wait_event_any
if sys.argv[2:3] == ['--native-document'] and len(sys.argv) in (3, 4):
    case, = CONFIG['cases']
    with Server((SOCKS['host'], SOCKS['port']), Socks) as peer:
        thread = threading.Thread(target=peer.serve_forever)
        thread.start()
        try:
            subprocess.run(['/network-witness', '--native-document', f"{SOCKS['host']}:{SOCKS['port']}", '/fixture/root.der',
                            'https://' + case['host'] + case['path'], *sys.argv[3:]], check=True, timeout=30)
        finally:
            peer.shutdown()
            thread.join()
    if 'native_redirect_requests' in CONFIG:
        for (path, fields), expected in zip(NATIVE_REQUESTS, CONFIG['native_redirect_requests'], strict=True):
            if path != expected['path'] or any([v for k, v in fields if k == name.lower()] != [value]
                                               for name, value in expected['headers'].items()):
                raise ValueError('candidate redirect request path or HTTP headers differ from Hydrogen')
    raise SystemExit(0)

server = Server((SOCKS['host'], SOCKS['port']), Socks)
threading.Thread(target=server.serve_forever, daemon=True).start()
client = Cdp.connect_when_ready()
observed = {}
try:
    cross_site = CONFIG.get('cookie_cross_site') is not None
    for case in CONFIG['cases'][:1] if cross_site else CONFIG['cases']:
        if CONFIG.get('candidate_resources'):
            targets = client.send('Target.getTargets')['targetInfos']
            target = next(target for target in targets if target['type'] == 'page')
            page = client.send('Target.attachToTarget', {'targetId': target['targetId'], 'flatten': True})['sessionId']
        else:
            page = client.page()
        client.send('Network.enable', session=page)
        if cross_site: client.send('Page.enable', session=page)
        if CONFIG.get('capture_document'):
            client.send('Page.enable', session=page)
        if CONFIG['bypass_cache']:
            client.send('Network.setCacheDisabled', {'cacheDisabled': True}, session=page)
        if case['supersede']:
            PENDING_NAVIGATION.clear()
            client.next_id += 1
            pending_id = client.next_id
            client.socket.send_text(json.dumps({'id': pending_id, 'method': 'Page.navigate', 'sessionId': page,
                                                'params': {'url': f"https://{case['host']}/pending"}}))
            if not PENDING_NAVIGATION.wait(5):
                raise RuntimeError('the pending navigation did not reach the origin')
        events = [] if CONFIG.get('capture_network') else None
        observed[case['name']] = {'started': int(time.time()), **observe(
            client, page, f"https://{case['host']}{case['path']}", events,
            post_value=case['post_value'], stream_chunks=case['stream_chunks'], stream_pending=case['stream_pending'],
            early_response_sent=EARLY_RESPONSE_SENT.get(case['name']),
            same_origin_form=case['same_origin_form'],
            response_seen=H2_RESPONSE_SEEN.get(case['name']))}
        if events is not None:
            NETWORK[case['name']] = events
        if CONFIG.get('capture_cookie_management'):
            import cookie_management
            observed[case['name']]['cookie_management'] = cookie_management.observe(client, page, case['host'], CONFIG['pinned_time'])
        if cross_site:
            import cookie_management
            candidate = CONFIG.get('candidate_resources', False)
            if not candidate:
                client.wait_event('Page.loadEventFired', session=page, timeout=10)
            observed[case['name']]['cookie_cross_site'] = cookie_management.observe_cross_site(client, page, candidate)
            result = observe(client, page, 'https://resource.other.test/cookie-navigate')
            if result.get('error') != 'OK':
                raise ValueError(f'cross-site navigation failed: {result}')
            observed[CONFIG['cases'][1]['name']] = {'started': int(time.time()), **result}
        if CONFIG.get('capture_document') and observed[case['name']].get('error') == 'OK':
            client.wait_event('Page.loadEventFired', session=page)
            observed[case['name']]['title'] = client.evaluate(page, 'document.title')
            observed[case['name']]['text'] = client.evaluate(page, 'document.body.textContent')
        if case['supersede']:
            deadline = time.monotonic() + 5
            while not any(event.get('id') == pending_id and event.get('sessionId') == page for event in client.events):
                client.events.append(client._receive(deadline))
            observed[case['name']]['superseded'] = next(event for event in client.events
                if event.get('id') == pending_id and event.get('sessionId') == page)
        if CONFIG['observe_idle_shutdown']:
            if not IDLE_READY.wait(timeout=5):
                raise RuntimeError('browser did not answer the H2 PING on the completed connection')
            endpoint = readiness()['version']['webSocketDebuggerUrl']
            IDLE_SHUTDOWN.set()
            if not shutdown(endpoint)['ok']:
                raise RuntimeError('browser shutdown failed')
            if not IDLE_DONE.wait(timeout=5):
                raise RuntimeError('H2 idle connection did not close during browser shutdown')
        else:
            target = client.send('Target.getTargetInfo', session=page)['targetInfo']
            observed[case['name']]['target_url'] = target['url']
            client.send('Target.closeTarget', {'targetId': target['targetId']})
finally:
    server.shutdown()
    server.server_close()
    client.close()
with LOCK:
    result = {'observed': observed, 'handshakes': HANDSHAKES, 'connects': CONNECTS,
              'clienthellos': CLIENTHELLOS, 'http2': H2FRAMES, 'http2_server': H2SERVER,
              'forced': FORCED, 'socks_bind': f"{SOCKS['host']}:{SOCKS['port']}"}
    if CONFIG.get('capture_network'):
        result['network'] = NETWORK
        result['first_headers'] = FIRST_HEADERS
    if CONFIG.get('capture_request_cookies'):
        result['request_cookies'] = REQUEST_COOKIES
    if CONFIG['observe_idle_shutdown']:
        result['idle_shutdown'] = IDLE_RESULT
    if H1_FALLBACK:
        result['http1_fallback'] = H1_FALLBACK
    if H1_ALPN:
        result['http1_alpn'] = H1_ALPN
    if H2_GOAWAY_STREAMS:
        result['h2_goaway_streams'] = H2_GOAWAY_STREAMS
    if H2_UPLOADS:
        result['h2_uploads'] = H2_UPLOADS
    print(json.dumps(result))
