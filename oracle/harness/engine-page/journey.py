"""Drive local CDP journeys through Manganese or a pinned browser control."""

import argparse
import base64
from collections.abc import Iterator
from contextlib import contextmanager, nullcontext
from enum import StrEnum
import hashlib
import json
import math
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import os
from pathlib import Path
from queue import Empty, SimpleQueue
import select
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
from typing import NamedTuple
from urllib.parse import urlsplit
import zlib

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'wpt'))
import capture
import todos
import loupe
import local
import renderer_pool
import socket_fixture
import wasm_page
from cdp import CdpError
from resources_linux import prepare_loopback


MARGIN_CASES = Path(__file__).with_name('margin-cases.js')
VIEW_EXTENTS = Path(__file__).resolve().parents[1] / 'engine-js' / 'view-extents.js'
LARGE_ARRAYS = VIEW_EXTENTS.with_name('large-arrays.js')
HYPOT = VIEW_EXTENTS.with_name('hypot.js')


class Case(StrEnum):
    UNICODE = 'unicode'
    ASCII = 'ascii'
    CANCEL = 'cancel'
    PAGES = 'pages'
    PROFILE = 'profile'
    ORDERS = 'orders'
    SERVICES = 'services'
    STARTUP = 'startup'
    EMULATION = 'emulation'
    PROMISES = 'promises'
    PROPERTIES = 'properties'
    ORIGIN = 'origin'
    POST = 'post'
    HTTPS = 'https'
    SESSION_STORAGE = 'session-storage'
    WEB_LOCKS = 'web-locks'
    TURNS = 'turns'
    GEOMETRY = 'geometry'
    MARGINS = 'margins'
    ACCESSIBLE_CONTROLS = "accessible-controls"
    KEYBOARD = 'keyboard'
    INSERT = 'insert'
    IMAGE = 'image'
    PNG = 'png'
    JPEG_IMAGE = 'jpeg-image'
    WEBP = 'webp'
    INSTRUCTION_FILTERS = 'instruction-filters'
    CANVAS = 'canvas'
    JPEG = 'jpeg'
    CHILD = 'child'
    CHILD_PIXELS = 'child-pixels'
    CHILD_INPUT = 'child-input'
    CHILD_BUDGET = 'child-budget'
    CHILD_NETWORK = 'child-network'
    CHILD_MISSING = 'child-missing'
    SCRIPT_LINK = 'script-link'
    HANDLE_BUDGET = 'handle-budget'
    TAB_TARGETS = 'tab-targets'
    ISOLATED_WORLD = 'isolated-world'
    OBJECT_HANDLES = 'object-handles'
    EXTENSION_OPTIONS = 'extension-options'
    EXTENSION_POPUP = 'extension-popup'
    WORKER_SETTINGS = 'worker-settings'
    WORKER_ALARMS = 'worker-alarms'
    EXTENSION_SCRIPTING = 'extension-scripting'
    EXTENSION_SENDER = 'extension-sender'
    EXTENSION_BROADCAST = 'extension-broadcast'
    EXTENSION_EXTERNAL = 'extension-external'
    EXTENSION_RULES = 'extension-rules'
    EXTENSION_OFFSCREEN = 'extension-offscreen'
    EXTENSION_ASSETS = 'extension-assets'
    EXTENSION_HEADERS = 'extension-headers'
    EXTENSION_CALLBACK = 'extension-callback'
    EXTENSION_MANAGER = 'extension-manager'
    EXTENSION_LOOKUP = 'extension-lookup'
    EXTENSION_BADGE = 'extension-badge'
    EXTENSION_PORTS = 'extension-ports'
    EXTENSION_TABS = 'extension-tabs'
    EXTENSION_WORKER = 'extension-worker'
    EXTENSION_ACTION = 'extension-action'
    EXTENSION_STORAGE = 'extension-storage'
    EXTENSION_KEY = 'extension-key'
    EXTENSION_INSTALL = 'extension-install'
    EXTENSION_LABELS = 'extension-labels'
    EXTENSION_RUNTIME = 'extension-runtime'
    EXTENSION_BUDGET = 'extension-budget'
    CHILD_TREE = 'child-tree'
    CHILD_FORM = 'child-form'
    CHILD_LOAD = 'child-load'
    CHILD_INLINE = 'child-inline'
    CHILD_REFUSAL = 'child-refusal'
    REMOTE_FRAME = 'remote-frame'
    REMOTE_PAINT = 'remote-paint'
    REMOTE_INPUT = 'remote-input'
    SILENT = 'silent'
    APPLIANCE = 'appliance'
    SOCKET = 'socket'
    SOCKET_EXCHANGE = 'socket-exchange'
    DEDICATED = 'dedicated'
    WORKER_TARGET = 'worker-target'
    WORKER_CHANNEL = 'worker-channel'
    WORKER_FETCH = 'worker-fetch'
    WORKER_MODULE = 'worker-module'
    WORKER_BURST = 'worker-burst'
    SERVICE_REQUEST = 'service-request'
    SERVICE_RETRY = 'service-retry'
    SERVICE_MODULE = 'service-module'
    WASM_PAGE = 'wasm-page'
    MEDIA = 'media'
    DETACHED_IMPORT = 'detached-import'
    OFFLINE_AUDIO = 'offline-audio'
    REALTIME_AUDIO = 'realtime-audio'
    DECODE_AUDIO = 'decode-audio'
    INCOMPLETE = 'incomplete'
    HISTORY = 'history'
    NAVIGATION = 'navigation'
    ACTIVATION = 'activation'
    ORIGIN_NAVIGATION = 'origin-navigation'
    ORIGIN_RETRY = 'origin-retry'
    ASSETS = 'assets'
    INTERCEPTION = 'interception'
    QUEUE = 'queue'
    FRAGMENTS = 'fragments'
    WIDE = 'wide'
    UNICODE_MAPPING = 'unicode-mapping'
    UNICODE_BIDI = 'unicode-bidi'
    UNICODE_QUOTES = 'unicode-quotes'
    RUNTIME = 'runtime'


MENU = b"""<!doctype html><meta charset=utf-8><title>Order</title>
<style>body{margin:0}#item{width:160px;height:60px;background:#ffd365}
#item.served{background:#baf2b0}</style>
<div id=item>Order tea</div><script>
let item = document.getElementById('item');
let phase = document.readyState;
document.addEventListener('DOMContentLoaded', function() { phase += document.readyState; }, {once:true});
window.addEventListener('load', function() { phase += document.readyState; }, {once:true});
let state = 'ready';
item.addEventListener('click', function(event) {
    if (!event.isTrusted || event.detail !== 1 || event.target !== item) return;
    state = 'waiting';
    let request = new XMLHttpRequest();
    request.open('GET','/next');
    request.onload = function() {
        item.firstChild.data = this.responseText;
        state = 'status ' + this.status;
        queueMicrotask(() => { item.className = 'served'; state += ' done'; });
    };
    request.onerror = function() { state = 'error'; };
    request.send();
});
</script>"""
ANSWER = 'available π'


def striped_png(*, indexed: bool, oversized: bool = False) -> bytes:
    def chunk(kind: bytes, data: bytes) -> bytes:
        return struct.pack('>I', len(data)) + kind + data + struct.pack('>I', zlib.crc32(kind + data))

    if indexed:
        header = struct.pack('>IIBBBBB', 128, 96, 1, 3, 0, 0, 0)
        palette = chunk(b'PLTE', b'\xff\0\0\0\0\xff')
        red, blue = b'\0' * 17, b'\0' + b'\xff' * 16
    else:
        header = struct.pack('>IIBBBBB', 128, 96, 8, 6, 0, 0, 0)
        palette = b''
        red = b'\0' + b'\xff\0\0\xff' * 128
        blue = b'\0' + b'\0\0\xff\xff' * 128
    padding = chunk(b'paDd', bytes(4 << 20)) if oversized else b''
    return (b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', header) + palette + padding +
            chunk(b'IDAT', zlib.compress(red * 48 + blue * 48)) + chunk(b'IEND', b''))


def expect_paths(requests: SimpleQueue[tuple[str, str]], *paths: str) -> None:
    for path in paths:
        received = requests.get(timeout=5)[0]
        if received != path:
            raise ValueError(f'expected request for {path!r}, received {received!r}')


@contextmanager
def application(
    answer: str | bytes, *, image_origin: str | None = None, assets: dict[str, tuple[str, bytes]] | None = None,
    redirects: dict[str, str] | None = None, sockets: socket_fixture.Peer | None = None,
    posts: SimpleQueue[tuple[str, dict[str, str], bytes]] | None = None,
    observed: SimpleQueue[tuple[str, dict[str, str]]] | None = None,
    relay: socket_fixture.Relay | None = None,
    dispositions: dict[str, str] | None = None,
) -> Iterator[tuple[str, SimpleQueue[tuple[str, str]], threading.Event, threading.Event]]:
    requests: SimpleQueue[tuple[str, str]] = SimpleQueue()
    release = threading.Event()
    delivered = threading.Event()
    revalidated = threading.Event()
    receipts = {
        '/api/promotions': b'discount',
        '/api/items/tea': b'{"id":"tea","name":"Jasmine tea"}',
        '/api/prices?currency=USD': b'{"regular":"$3","discount":"$2"}',
        '/api/availability/tea': b'{"available":true}',
        '/api/pickup?item=tea': b'{"time":"16:30"}',
    }

    class Handler(BaseHTTPRequestHandler):
        timeout = 10

        def handle(self) -> None:
            if relay is None or relay.accept(self):
                super().handle()

        def do_POST(self) -> None:
            if posts is None or self.path not in ('/order', '/receipt', '/empty', '/upload', '/submit', '/confirm'):
                self.send_error(404)
                return
            length = int(self.headers.get('Content-Length', '-1'))
            if not 0 <= length <= 1 << 20:
                self.send_error(413)
                return
            body = self.rfile.read(length)
            posts.put((self.path, {k.lower(): v for k, v in self.headers.items()}, body))
            requests.put((self.path, self.headers.get('User-Agent', '')))
            accepted = self.path == '/order'
            if accepted:
                delivered.set()
            redirect = {'/receipt': (303, '/callback'), '/submit': (307, '/confirm')}.get(self.path)
            self.send_response(redirect[0] if redirect else 201)
            if redirect:
                self.send_header('Location', redirect[1])
            result = b'' if redirect else str(length).encode()
            self.send_header('Content-Length', str(len(result)))
            self.send_header('Cache-Control', 'no-store')
            self.send_header('Content-Type', 'text/plain')
            self.end_headers()
            self.wfile.write(result)

        def do_GET(self) -> None:
            if observed is not None:
                observed.put((self.path, {k.lower(): v for k, v in self.headers.items()}))
            requests.put((self.path, self.headers.get('User-Agent', '')))
            if sockets is not None and self.path in ('/room?table=1', '/denied', '/pending', '/limit', '/overflow'):
                sockets.serve(self)
                return
            if redirects is not None and self.path in redirects:
                self.send_response(302)
                self.send_header('Location', redirects[self.path])
                self.send_header('Content-Length', '0')
                self.end_headers()
                return
            if self.path == '/refresh-order':
                # The pinned HTTP cache uses ETags only on HTTP/1.1 and newer responses.
                self.protocol_version = 'HTTP/1.1'
                if self.headers.get('If-None-Match'):
                    revalidated.set()
                    self.send_response(304)
                    self.send_header('Connection', 'close')
                    self.send_header('ETag', '"other"')
                    self.send_header('Set-Cookie', 'discarded=yes; SameSite=Lax; Path=/')
                    self.end_headers()
                else:
                    title = 'Replacement' if revalidated.is_set() else 'First'
                    body = f'<!doctype html><title>{title}</title>'.encode()
                    self.send_response(200)
                    self.send_header('Content-Type', 'text/html')
                    self.send_header('Cache-Control', 'no-cache')
                    self.send_header('Connection', 'close')
                    self.send_header('ETag', '"order"')
                    self.send_header('Content-Length', str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                return
            if self.path == '/order' and posts is not None:
                value = b'accepted' if delivered.is_set() else b'open'
                self.send_response(200)
                self.send_header('Content-Length', str(len(value)))
                self.send_header('Content-Type', 'text/plain')
                self.send_header('Cache-Control', 'public, max-age=300')
                self.end_headers()
                self.wfile.write(value)
                return
            if assets is not None and self.path in assets:
                if self.path == '/delayed-frame' and not release.wait(timeout=15):
                    self.send_error(504)
                    return
                content, body = assets[self.path]
            elif self.path == '/menu':
                content, body = 'text/html', MENU
            elif self.path == '/encoding':
                content, body = 'text/html', b'<!doctype html><meta charset=windows-1252><p>legacy</p>'
            elif self.path == '/encoding-conflict':
                content, body = 'text/html', b'<!doctype html><meta charset=windows-1250><p>caf\xc3\xa9</p>'
            elif self.path == '/encoding-1252-conflict':
                content, body = 'text/html', b'<!doctype html><meta charset=windows-1252><p>caf\xc3\xa9</p>'
            elif self.path == '/encoding-unsupported':
                content, body = 'text/html', b'<!doctype html><meta charset=windows-1251><p>legacy</p>'
            elif self.path == '/startup':
                content, body = 'text/html', b"<!doctype html><script>trace += 'I'</script>"
            elif self.path == '/geometry':
                content = 'text/html'
                body = b"""<!doctype html><style>body{margin:0;width:60px;height:1800px;font:20px/30px sans-serif}
                    #anchor{position:absolute;left:11px;top:300px;width:35px;height:27px}</style>
                    <span id=words>one two three four</span><div id=anchor></div>"""
            elif self.path == '/frame':
                content, body = 'text/html', b"<!doctype html><iframe sandbox srcdoc='example'></iframe>"
            elif self.path == '/child-cross' and image_origin is not None:
                content = 'text/html'
                body = f'<!doctype html><iframe src="{image_origin}/replacement"></iframe>'.encode()
            elif self.path == '/child-sandbox':
                content, body = 'text/html', b'<!doctype html><iframe sandbox src="/replacement"></iframe>'
            elif self.path == '/child-userinfo':
                content = 'text/html'
                port = self.server.server_address[1]
                body = f'<!doctype html><iframe src="http://fixture@127.0.0.1:{port}/replacement?a"></iframe>'.encode()
            elif self.path == '/child-fragment':
                content, body = 'text/html', b'<!doctype html><iframe src="/replacement?a#b"></iframe>'
            elif self.path == '/child-restricted':
                content, body = 'text/html', b'<!doctype html><iframe src="/restricted"></iframe>'
            elif self.path == '/restricted':
                content, body = 'text/html', b'<!doctype html><title>Restricted</title>'
            elif self.path == '/child-nested':
                content, body = 'text/html', b'<!doctype html><iframe src="/nested"></iframe>'
            elif self.path == '/nested':
                content, body = 'text/html', b'<!doctype html><iframe src="/replacement"></iframe>'
            elif self.path == '/cross' and image_origin is not None:
                content = 'text/html'
                body = f'<!doctype html><img id=tile src="{image_origin}/stripes.png">'.encode()
            elif self.path in ('/bad', '/wrong-type', '/missing', '/large', '/stripes',
                               '/png-as-jpeg', '/jpeg-as-png', '/truncated-jpeg',
                               '/png-as-webp', '/webp-as-png', '/truncated-webp'):
                content = 'text/html'
                body = (f'<!doctype html><style>body{{margin:0}}img{{display:block}}</style>'
                        f'<img id=tile src="{self.path}.png">').encode()
            elif self.path in ('/pattern', '/gone'):
                content = 'text/html'
                body = (f'<!doctype html><style>body{{margin:0}}#tile{{width:128px;height:96px;'
                        f'background:url({self.path}.png) no-repeat}}</style><div id=tile></div>').encode()
            elif self.path == '/png-as-jpeg.png':
                content, body = 'image/jpeg', striped_png(indexed=False)
            elif self.path == '/jpeg-as-png.png':
                content, body = 'image/png', SAMPLE_JPEG.read_bytes()
            elif self.path == '/png-as-webp.png':
                content, body = 'image/webp', striped_png(indexed=False)
            elif self.path == '/webp-as-png.png':
                content, body = 'image/png', SAMPLE_WEBP.read_bytes()
            elif self.path == '/truncated-webp.png':
                content, body = 'image/webp', SAMPLE_WEBP.read_bytes()[:-2]
            elif self.path == '/truncated-jpeg.png':
                content, body = 'image/jpeg', SAMPLE_JPEG.read_bytes()[:-2]
            elif self.path in ('/bad.png', '/wrong-type.png', '/missing.png', '/large.png', '/stripes.png', '/pattern.png'):
                content = 'text/plain' if self.path == '/wrong-type.png' else 'image/png'
                body = b'invalid' if self.path == '/bad.png' else striped_png(
                    indexed=self.path == '/pattern.png', oversized=self.path == '/large.png')
            elif self.path == '/background':
                content = 'text/html'
                body = b"<!doctype html><style>body{background:url(/unavailable.png?unsupported)}</style><p>Still here</p>"
            elif self.path == '/basket':
                content = 'text/html'
                body = b"""<!doctype html><title>Basket</title><script>
                let saved = localStorage.getItem('tea') + '|' + document.cookie;
                </script>"""
            elif self.path == '/follow?item=tea':
                if (self.headers.get('Referer') != f'http://{self.headers["Host"]}/menu'
                        or self.headers.get('Sec-Fetch-Site') != 'same-origin'
                        or self.headers.get('Sec-Fetch-Mode') != 'navigate'
                        or self.headers.get('Sec-Fetch-Dest') != 'document' or 'Sec-Fetch-User' in self.headers):
                    self.send_error(400)
                    return
                content, body = 'text/html', b'<!doctype html><title>Second</title><p>Second document</p>'
            elif self.path == '/replacement':
                content, body = 'text/html', b'<!doctype html><title>Replacement</title><p>New order</p>'
            elif self.path == '/order':
                content, body = 'text/html', Path(__file__).with_name('order.html').read_bytes()
            elif self.path in receipts:
                if not release.wait(timeout=8):
                    self.send_error(504)
                    return
                content, body = 'application/json', receipts[self.path]
            elif self.path == '/after-abort':
                release.set()
                if not delivered.wait(timeout=5):
                    self.send_error(504)
                    return
                content, body = 'text/plain', b'replaced'
            elif self.path == '/stock?item=coffee':
                content, body = 'text/plain', b'reserved'
            elif self.path == '/callback':
                content, body = 'text/plain', b'ack'
            elif self.path == '/next':
                if not release.wait(timeout=10):
                    self.send_error(504)
                    return
                if isinstance(answer, bytes):
                    content, body = 'application/wasm', answer
                else:
                    content, body = 'text/plain', answer.encode()
            else:
                self.send_error(404)
                return
            self.send_response(404 if self.path in ('/missing.png', '/missing.css') else 200)
            self.send_header('Content-Type', content if content in ('application/wasm', 'application/octet-stream') else f'{content}; charset=utf-8')
            if dispositions is not None and self.path in dispositions:
                self.send_header('Content-Disposition', dispositions[self.path])
            self.send_header('Cache-Control', 'no-store')
            self.send_header('Content-Length', str(len(body)))
            if self.path in ('/next', '/api/promotions'):
                self.send_header('Set-Cookie', 'late=one; Path=/; HttpOnly; SameSite=Strict')
            elif self.path == '/restricted':
                self.send_header('X-Frame-Options', 'DENY')
            elif self.path == '/basket':
                self.send_header('Set-Cookie', 'hidden=yes; Path=/; HttpOnly; SameSite=Strict')
            try:
                self.end_headers()
                self.wfile.write(body)
            except (BrokenPipeError, ConnectionResetError):
                if self.path not in ('/next', '/api/promotions', '/large.png'):
                    raise
            if self.path in ('/next', '/api/promotions'):
                delivered.set()

    with ThreadingHTTPServer(('127.0.0.1', 1080 if relay else 0), Handler) as server:
        server.daemon_threads = False
        thread = threading.Thread(target=server.serve_forever, args=(0.05,))
        thread.start()
        try:
            yield f'http://127.0.0.1:{server.server_port}/menu', requests, release, delivered
        finally:
            release.set()
            server.shutdown()
            thread.join()


def text(client: capture.Cdp, session: str, source: str) -> str:
    result = client.send('Runtime.evaluate', {'expression': source, 'returnByValue': True}, session=session)
    value = result.get('result', {}).get('value')
    if not isinstance(value, str) or 'exceptionDetails' in result:
        raise ValueError(f'{source} did not return text: {result}')
    return value


def screenshot_png(client: capture.Cdp, session: str) -> bytes:
    data = client.send('Page.captureScreenshot', {'format': 'png'}, session=session).get('data')
    if not isinstance(data, str):
        raise ValueError('missing PNG data')
    png = base64.b64decode(data, validate=True)
    if len(png) < 24 or not png.startswith(b'\x89PNG\r\n\x1a\n\0\0\0\rIHDR') or struct.unpack_from('>II', png, 16) != (800, 600):
        raise ValueError('expected an 800 by 600 PNG')
    return png


def screenshot(client: capture.Cdp, session: str) -> str:
    return hashlib.sha256(screenshot_png(client, session)).hexdigest()


def replace(client: capture.Cdp, page: str, url: str, destination: str) -> None:
    request = client.wait_event('Network.requestWillBeSent', session=page, timeout=5)
    if request.get('type') != 'XHR' or not request.get('requestId') or request.get('request', {}).get('url') != url + 'next':
        raise ValueError(f'unexpected pending request {request!r}')
    loader = client.send('Page.navigate', {'url': destination + 'replacement'}, session=page)
    if loader.get('errorText') or not loader.get('loaderId'):
        raise capture.NavigationError(loader)
    document = client.wait_event('Network.requestWillBeSent', session=page, timeout=5)
    if (document.get('type') != 'Document' or document.get('loaderId') != loader['loaderId']
            or document.get('request', {}).get('url') != destination + 'replacement'):
        raise ValueError(f'wrong replacement navigation {document!r}')
    failure = client.wait_event('Network.loadingFailed', session=page, timeout=5)
    if (failure.get('requestId') != request['requestId'] or failure.get('type') != 'XHR'
            or failure.get('errorText') != 'net::ERR_ABORTED' or failure.get('canceled') is not True):
        raise ValueError(f'wrong cancellation {failure!r}')
    deadline = time.monotonic() + 5
    while True:
        event = client.wait_event('Page.lifecycleEvent', session=page, timeout=deadline - time.monotonic())
        if event.get('loaderId') == loader['loaderId'] and event.get('name') == 'load':
            break


def check_late_response(client: capture.Cdp, page: str, url: str, release: threading.Event, delivered: threading.Event) -> None:
    release.set()
    if not delivered.wait(timeout=5):
        raise TimeoutError('no late response')
    if text(client, page, "document.title+'|'+typeof item") != 'Replacement|undefined':
        raise ValueError('previous state survived replacement')
    if client.send('Network.getCookies', {'urls': [url + 'next']}, session=page).get('cookies') != []:
        raise ValueError('canceled response set a cookie')


class KeyPhase(StrEnum):
    DOWN = 'keyDown'
    RAW = 'rawKeyDown'
    CHARACTER = 'char'
    UP = 'keyUp'


def send_key(client: capture.Cdp, page: str, kind: KeyPhase, key: str, code: str, number: int, typed: str = '') -> None:
    params = dict(type=kind, key=key, code=code, windowsVirtualKeyCode=number)
    if typed:
        params.update(text=typed, unmodifiedText=typed)
    client.send('Input.dispatchKeyEvent', params, session=page)


@contextmanager
def editing(client: capture.Cdp) -> Iterator[str]:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        (root / 'edit.html').write_text("""<!doctype html><meta charset=utf-8>
            <input id=field><script>
            window.keys=[];
            window.edits=[];
            for (const name of ['keydown','keypress','keyup']) {
                field.addEventListener(name, e=>keys.push([e.type,e.key,e.isTrusted]));
            }
            for (const name of ['beforeinput','input']) {
                field.addEventListener(name, e=>{
                    edits.push([e.type,e.inputType,e.data,e.isTrusted]);
                    if(e.data==='skip') e.preventDefault();
                });
            }
            field.focus();
            </script>""", encoding='utf-8')
        with capture.serve(root) as origin, capture.visit(client, origin + '/edit.html') as page:
            yield page


def enqueue(client: capture.Cdp, page: str, method: str, params: dict[str, object]) -> int:
    client.next_id += 1
    client.socket.send_text(json.dumps({
        'method': method, 'params': params, 'sessionId': page, 'id': client.next_id,
    }))
    return client.next_id


def pending_navigation(client: capture.Cdp) -> None:
    def reply(identifier: int) -> dict[str, object]:
        deadline = time.monotonic() + 5
        while True:
            item = client.next_message(deadline)
            if 'id' in item:
                if item['id'] != identifier or item.get('sessionId') != page or 'error' in item:
                    raise ValueError(f'unexpected command result: {item!r}')
                result = item.get('result')
                if not isinstance(result, dict):
                    raise ValueError(f'invalid command result: {item!r}')
                return result

    with application('held') as (url, requests, release, _), capture.visit(client, url) as page:
        try:
            text(client, page, "location.assign('/next'); 'waiting'")
            expect_paths(requests, '/menu', '/next')
            push = enqueue(client, page, 'Page.navigate', {'url': url + '#newer'})
            text(client, page, "location.assign('/obsolete'); 'offered'")
            change = reply(push)
            if (not change.get('frameId') or 'loaderId' in change or 'errorText' in change
                    or text(client, page, 'location.href') != url + '#newer' or not requests.empty()):
                raise ValueError(f'wrong navigation after the source entry changed: {change!r}')
        finally:
            release.set()

    assets = {'/parsed': ('text/html', b'<!doctype html><title>New</title><img src="/next">')}
    with application('image', assets=assets) as (url, requests, release, _), capture.visit(client, url) as page:
        client.events.clear()
        try:
            text(client, page, "window.before=42; location.assign('/parsed'); 'waiting'")
            expect_paths(requests, '/menu', '/parsed', '/next')
            queued = enqueue(client, page, 'Runtime.evaluate', {
                'expression': "window.touched = true; String(window.before)", 'returnByValue': True,
            })
            client.send('Browser.getVersion', timeout=3)
            if any(msg.get('id') == queued for msg in client.events):
                raise ValueError('evaluation was not queued behind the parser')
        finally:
            release.set()
        observed = reply(queued)
        event = client.wait_event('Page.frameNavigated', session=page, timeout=5)
        state = text(client, page, "[document.title, typeof window.touched, typeof window.before].join('|')")
        if (observed.get('result', {}).get('value') != '42' or state != 'New|undefined|undefined'
                or event['frame']['url'] != url.removesuffix('/menu') + '/parsed'):
            raise ValueError(f'queued evaluation crossed documents: {observed!r} {state!r} {event!r}')


def checkout_pages() -> dict[str, tuple[str, bytes]]:
    def page(background: str, content: str) -> tuple[str, bytes]:
        return 'text/html', f"""<!doctype html><link rel=icon href=data:,>
            <style>html{{background:#{background}}}body{{margin:0}}a,button{{display:block;width:200px;height:70px}}</style>
            <script>window.source = document.referrer</script>{content}""".encode()

    return {
        '/menu': page('36547b', '<a href="/details?item=tea" onclick="return event.isTrusted">Tea</a>'),
        '/details?item=tea': page('864476', """
            <form action="/checkout?old=value" method=get>
            <input type=hidden name=item value="iced tea"><input type=hidden name=skip value=1 disabled>
            <button name=pay value=now onclick="return event.isTrusted">Pay</button>
            <button name=pay value=later>Wait</button></form>"""),
        '/checkout?item=iced+tea&pay=now': page('95661b', """
            <button onclick="if(event.isTrusted) location.assign('/receipt')">Receipt</button>"""),
        '/receipt': page('07745f', '<title>Paid</title><p>Receipt</p>'),
    }


def activated_navigation(client: capture.Cdp) -> None:
    assets = checkout_pages()
    observed: SimpleQueue[tuple[str, dict[str, str]]] = SimpleQueue()
    with application('', assets=assets, observed=observed) as (url, requests, _, _), capture.visit(client, url) as page:
        root = url.removesuffix('/menu')
        expect_paths(requests, '/menu')
        if observed.get(timeout=5)[0] != '/menu':
            raise ValueError('missing initial menu')
        source = url
        for path in list(assets)[1:]:
            client.events.clear()
            click(client, page, 40, 20)
            expect_paths(requests, path)
            sent, headers = observed.get(timeout=5)
            if sent != path or headers.get('referer') != source:
                raise ValueError(f'wrong navigation from {source} to {sent}: {headers.get("referer")!r}')
            client.wait_event('Page.loadEventFired', session=page, timeout=6)
            destination = root + path
            state = text(client, page, "[location.href, window.source, document.referrer].join('|')")
            if state != f'{destination}|{source}|{source}':
                raise ValueError(f'wrong document state after click: {state!r}')
            source = destination
        if text(client, page, 'document.title') != 'Paid' or not requests.empty():
            raise ValueError('missing receipt or extra checkout requests')
        print('trusted link, GET form, location change and referrers matched', flush=True)


def document_change(
    client: capture.Cdp, page: str, frame: dict[str, object], method: str, url: str,
) -> dict[str, object]:
    event = client.wait_event('Network.requestWillBeSent', session=page, timeout=5)
    if (event['type'] != 'Document' or event['request']['url'] != url
            or event['initiator']['type'] != 'script' or event['request']['headers'].get('Referer') != frame['url']):
        raise ValueError(f'wrong document request: {event!r}')
    next_frame = client.wait_event('Page.frameNavigated', session=page, timeout=5)['frame']
    if (next_frame['id'] != frame['id'] or next_frame['loaderId'] == frame['loaderId']
            or next_frame['loaderId'] != event['loaderId'] or next_frame['url'] != url):
        raise ValueError(f'wrong frame after {method}: {next_frame!r}')
    client.wait_event('Runtime.executionContextsCleared', session=page, timeout=5)
    client.wait_event('Runtime.executionContextCreated', session=page, timeout=5)
    client.wait_event('Page.loadEventFired', session=page, timeout=5)
    return next_frame


def document_navigation(client: capture.Cdp) -> None:
    assets = {
        '/current': ('text/plain', b'still active'),
        '/third': ('text/html', b'<!doctype html><title>Third</title><p>Third document</p>'),
    }
    with application('') as (other, outside, _, _), \
            application('', assets=assets, redirects={'/redirect': other}) as (url, requests, release, _), \
            capture.visit(client, url) as page:
        if requests.get(timeout=5)[0] != '/menu':
            raise ValueError('missing first document')
        root = url.removesuffix('/menu')

        def history() -> list[dict[str, object]]:
            state = client.send('Page.getNavigationHistory', session=page)
            entries = state['entries']
            if state['currentIndex'] != len(entries) - 1:
                raise ValueError(f'unexpected history cursor: {state!r}')
            return entries

        frame = client.send('Page.getFrameTree', session=page)['frameTree']['frame']
        entries = history()
        client.send('Network.enable', session=page)
        client.send('Runtime.enable', session=page)
        client.send('Page.addScriptToEvaluateOnNewDocument', {
            'source': "window.start = [location.pathname, typeof window.marker, document.body === null].join('|')",
        }, session=page)

        for method, path, title in [('replace', '/follow?item=tea', 'Second'), ('assign', '/third', 'Third')]:
            client.events.clear()
            source = frame['url']
            text(client, page, f"window.marker=1; setTimeout(() => location.{method}('{path}'), 30); 'armed'")
            if requests.get(timeout=5)[0] != path:
                raise ValueError(f'wrong navigation request for {path}')
            next_frame = document_change(client, page, frame, method, root + path)
            observed = text(client, page, "[document.title, window.start, document.body.innerText.trim()].join('|')")
            if observed != f"{title}|{path.split('?')[0]}|undefined|true|{title} document":
                raise ValueError(f'wrong page or startup state: {observed!r}')
            if text(client, page, 'document.referrer') != source:
                raise ValueError('lost same-origin document referrer')
            latest = history()
            kept = entries[:-1] if method == 'replace' else entries
            if (latest[:-1] != kept or latest[-1]['url'] != root + path or latest[-1]['title'] != title
                    or latest[-1]['transitionType'] != 'link' or latest[-1]['id'] in {e['id'] for e in entries}):
                raise ValueError(f'wrong browser history after {method}: {latest!r}')
            entries, frame = latest, next_frame

        client.events.clear()
        text(client, page, "location.replace('/redirect'); 'redirecting'")
        if requests.get(timeout=5)[0] != '/redirect':
            raise ValueError('missing redirect')
        client.wait_event('Network.loadingFailed', session=page, timeout=5)
        if not outside.empty() or history() != entries or text(client, page, 'document.title') != 'Third':
            raise ValueError('a redirect left the committed origin or replaced the page')
        try:
            text(client, page, "location.assign('/next'); 'loading'")
            if requests.get(timeout=5)[0] != '/next':
                raise ValueError('missing pending navigation')
            if text(client, page, 'document.title') != 'Third':
                raise ValueError('lost the current page before commit')
            probe = client.send('Runtime.evaluate', {
                'expression': """new Promise(resolve => setTimeout(resolve, 20))
                    .then(() => fetch('/current')).then(r => r.text())""",
                'returnByValue': True, 'awaitPromise': True,
            }, session=page, timeout=5)
            if (probe.get('result', {}).get('value') != 'still active'
                    or requests.get(timeout=2)[0] != '/current'):
                raise ValueError(f'current document stalled before commit: {probe!r}')
            client.send('Page.stopLoading', session=page, timeout=5)
        finally:
            release.set()
        if history() != entries or text(client, page, 'document.title') != 'Third' or not requests.empty():
            raise ValueError('canceled navigation changed history or lost the document')

def origin_navigation(client: capture.Cdp) -> None:
    def document(title: str) -> tuple[str, bytes]:
        body = f"""<!doctype html><link rel=icon href="data:,"><title>{title}</title>
            <script>window.atStart = [document.referrer, localStorage.getItem('basket'), typeof oldWorld]</script>"""
        return 'text/html', body.encode()

    headers: SimpleQueue[tuple[str, dict[str, str]]] = SimpleQueue()
    assets = {'/seed': document('Seed'), '/arrive?q=tea': document('Destination')}
    with application('', assets=assets, observed=headers) as (target, _, _, _):
        for host, site, names in [('localhost', 'cross-site', ['allow=lax']),
                                  ('127.0.0.1', 'same-site', ['allow=lax', 'omit=strict'])]:
            destination = target.removesuffix('menu').replace('127.0.0.1', host)
            with capture.visit(client, destination + 'seed') as seed:
                setup = text(client, seed, """
                    localStorage.setItem('basket', 'destination');
                    document.cookie = 'allow=lax; SameSite=Lax; Path=/';
                    document.cookie = 'omit=strict; SameSite=Strict; Path=/';
                    document.cookie.split('; ').sort().join('|')
                """)
                if setup != 'allow=lax|omit=strict' or headers.get(timeout=5)[0] != '/seed':
                    raise ValueError(f'could not seed {destination}: {setup!r}')

            with application('', assets={'/private?secret': document('Private')}) as (local, _, _, _):
                origin = local.removesuffix('menu')
                arrival = destination + 'arrive?q=tea'
                with capture.visit(client, origin + 'private?secret') as page:
                    client.send('Network.enable', session=page)
                    client.events.clear()
                    text(client, page, f"""
                        localStorage.setItem('basket', 'source');
                        window.oldWorld = true;
                        setTimeout(() => location.assign('{arrival}'), 30);
                        'armed'
                    """)
                    path, fields = headers.get(timeout=5)
                    if (path != '/arrive?q=tea' or fields.get('referer') != origin
                            or fields.get('sec-fetch-site') != site or fields.get('sec-fetch-mode') != 'navigate'
                            or fields.get('sec-fetch-dest') != 'document' or 'sec-fetch-user' in fields
                            or 'origin' in fields or sorted(fields.get('cookie', '').split('; ')) != names):
                        raise ValueError(f'wrong {site} navigation request: {path}, {fields!r}')
                    event = client.wait_event('Network.requestWillBeSent', session=page, timeout=5)
                    request = event['request']
                    if 'headers' not in request:
                        raise ValueError(f'missing {site} request headers: {event!r}')
                    reported = {k.lower(): v for k, v in request['headers'].items()}
                    metadata = reported
                    if 'sec-fetch-site' not in reported:
                        extra = client.wait_event('Network.requestWillBeSentExtraInfo', session=page, timeout=5)
                        if extra['requestId'] != event['requestId']:
                            raise ValueError(f'wrong navigation metadata: {extra!r}')
                        metadata = {k.lower(): v for k, v in extra['headers'].items()}
                    if (request['url'] != arrival or reported.get('referer') != origin
                            or metadata.get('sec-fetch-site') != site or event['initiator']['type'] != 'script'):
                        raise ValueError(f'wrong {site} request event: {event!r}')
                    client.wait_event('Page.loadEventFired', session=page, timeout=5)
                    state = text(client, page, """JSON.stringify([document.title, location.href,
                        window.atStart, document.cookie.split('; ').sort(), document.referrer])""")
                    expected = ['Destination', arrival, [origin, 'destination', 'undefined'],
                                ['allow=lax', 'omit=strict'], origin]
                    if json.loads(state) != expected:
                        raise ValueError(f'wrong {site} arrival: {state}')
    print('cross-site and same-site navigation isolated storage, cookies and referrers', flush=True)


def origin_cache_retry(client: capture.Cdp) -> None:
    headers: SimpleQueue[tuple[str, dict[str, str]]] = SimpleQueue()
    with application('', observed=headers) as (shop, _, _, _), application('') as (source, _, _, _):
        target = shop.removesuffix('menu').replace('127.0.0.1', 'localhost')
        with capture.visit(client, target + 'menu') as seed:
            stored = text(client, seed, """
                document.cookie='blocked=yes; SameSite=Strict; Path=/';
                document.cookie='lax=yes; SameSite=Lax; Path=/';
                document.cookie.split('; ').sort().join('|')
            """)
            if stored != 'blocked=yes|lax=yes' or headers.get(timeout=5)[0] != '/menu':
                raise ValueError('failed to seed validation cookies')
        for title, expected in [('First', [None]), ('Replacement', ['"order"', None])]:
            with capture.visit(client, source) as page:
                client.events.clear()
                text(client, page, f"location.assign('{target}refresh-order'); 'armed'")
                for etag in expected:
                    path, fields = headers.get(timeout=5)
                    if (path != '/refresh-order' or fields.get('if-none-match') != etag or fields.get('cookie') != 'lax=yes'
                            or fields.get('referer') != source.removesuffix('menu') or fields.get('sec-fetch-site') != 'cross-site'):
                        raise ValueError(f'wrong cross-site validation request: {path}, {fields!r}')
                client.wait_event('Page.loadEventFired', session=page, timeout=5)
                state = text(client, page, "[document.title,...document.cookie.split('; ').sort()].join('|')")
                if state != title + '|blocked=yes|lax=yes' or not headers.empty():
                    raise ValueError(f'wrong document after cross-site validation: {state}')
    print('cache retry kept the initiating cookie policy and ignored the unrelated 304', flush=True)


def fragment_navigation(client: capture.Cdp) -> None:
    with application('served') as (url, requests, release, _), capture.visit(client, url) as page:
        def frame() -> dict[str, object]:
            return client.send('Page.getFrameTree', session=page)['frameTree']['frame']

        def history() -> list[dict[str, object]]:
            state = client.send('Page.getNavigationHistory', session=page)
            return state['entries'][:state['currentIndex'] + 1]

        original = frame()
        entries = history()
        client.send('Runtime.enable', session=page)
        start = int(text(client, page, """window.changes = [];
            window.resolvers = [];
            onhashchange = e => {
                changes.push([e.oldURL, e.newURL]);
                localStorage.hash = e.newURL;
            };
            var request = new XMLHttpRequest();
            window.finished = new Promise(done => {
                request.onload = () => done(request.responseText);
                request.onerror = () => done('failed');
            });
            request.open('GET', '/next');
            request.send();
            String(history.length)"""))
        if requests.get(timeout=5)[0] != '/menu' or requests.get(timeout=5)[0] != '/next':
            raise ValueError('the original request never started')
        pending = await_resolver(client, page)
        if text(client, page, 'String(resolvers.length)') != '1':
            raise ValueError('the promise was not pending before the fragment')
        visited = []
        navigation_ids = {original['loaderId']}
        changes = []
        previous = url
        for raw, fragment in [('#tea', '#tea'), ('#tea', '#tea'), ('#a b', '#a%20b'), ('#', '#')]:
            client.events.clear()
            expected = url + fragment
            reply = client.send('Page.navigate', {'url': url + raw}, session=page)
            if reply.get('frameId') != original['id'] or 'loaderId' in reply or 'errorText' in reply:
                raise capture.NavigationError(reply)
            current = frame()
            if (current['id'] != original['id'] or current['loaderId'] != original['loaderId']
                    or current['url'] != url or current.get('urlFragment') != fragment):
                raise ValueError(f'fragment replaced the loader or used the wrong URL: {current!r}')
            visited.append(expected)
            if previous != expected:
                changes.append([previous, expected])
            previous = expected
            state = json.loads(text(client, page, """JSON.stringify([
                document.URL, history.length, changes, localStorage.hash, resolvers.length
            ])"""))
            if state != [expected, start + len(visited), changes, expected, 1]:
                raise ValueError(f'wrong fragment state: {state!r}')
            actual = history()
            if ([entry['id'] for entry in actual[:len(entries)]] != [entry['id'] for entry in entries]
                    or [entry['url'] for entry in actual[len(entries):]] != visited):
                raise ValueError(f'wrong browser history: {actual!r}')
            relevant = [e for e in client.events if e.get('sessionId') == page
                        and e['method'].startswith(('Page.', 'Runtime.executionContext'))]
            if [e['method'] for e in relevant] != [
                'Page.frameStartedNavigating', 'Page.frameStartedLoading',
                'Page.navigatedWithinDocument', 'Page.frameStoppedLoading',
            ]:
                raise ValueError(f'wrong fragment event sequence: {relevant!r}')
            if (any(e['params'].get('frameId') != original['id'] for e in relevant)
                    or relevant[0]['params'].get('navigationType') != 'sameDocument'
                    or relevant[0]['params'].get('url') != expected
                    or not relevant[0]['params'].get('loaderId')
                    or relevant[0]['params']['loaderId'] in navigation_ids
                    or relevant[2]['params'].get('navigationType') != 'fragment'
                    or relevant[2]['params'].get('url') != expected):
                raise ValueError(f'wrong fragment event details: {relevant!r}')
            navigation_ids.add(relevant[0]['params']['loaderId'])
        release.set()
        stock = client.send('Runtime.evaluate', {
            'expression': 'window.finished', 'returnByValue': True, 'awaitPromise': True,
        }, session=page, timeout=8)
        if stock.get('result', {}).get('value') != 'served':
            raise ValueError(f'navigation lost the original request: {stock!r}')
        if not requests.empty():
            raise ValueError('navigation contacted the server again')
        text(client, page, "resolvers[0]('still live'); 'done'")
        deadline = time.monotonic() + 5
        while True:
            answer = client.next_message(deadline)
            if 'id' in answer:
                break
        if (answer.get('id') != pending or answer.get('sessionId') != page
                or answer.get('result', {}).get('result', {}).get('value') != 'still live'):
            raise ValueError(f'wrong pending reply after a fragment: {answer!r}')
        text(client, page, "navigation.addEventListener('navigate', e => e.preventDefault(), {once:true}); 'ready'")
        reply = client.send('Page.navigate', {'url': url + '#cancel'}, session=page)
        if (reply.get('errorText') != 'net::ERR_ABORTED' or history() != actual
                or text(client, page, 'document.URL') != previous
                or text(client, page, 'String(history.length)') != str(start + len(visited))):
            raise ValueError(f'canceled fragment changed the document: {reply!r}')
        refused = client.send('Page.navigate', {'url': url + '#:~:text=menu'}, session=page)
        if (not refused.get('errorText') or history() != actual or text(client, page, 'document.URL') != previous
                or text(client, page, 'String(history.length)') != str(start + len(visited))):
            raise ValueError(f'unsupported directive lost the live document: {refused!r}')
        resumed = client.send('Page.navigate', {'url': url + '#resume'}, session=page)
        if (resumed.get('errorText') or 'loaderId' in resumed or frame()['loaderId'] != original['loaderId']
                or text(client, page, 'String(resolvers.length)') != '1'
                or text(client, page, 'document.URL') != url + '#resume'
                or history()[:-1] != actual or history()[-1]['url'] != url + '#resume'):
            raise ValueError(f'failed to resume after a refused directive: {resumed!r}')
        print('fragment pushes and cancellation kept the loader, state, pending request and Promise')


def stop_before_fragment(client: capture.Cdp) -> None:
    with application('blocked') as (url, requests, release, _), capture.visit(client, url) as page:
        if requests.get(timeout=5)[0] != '/menu':
            raise ValueError('missing initial document')
        original = client.send('Page.getNavigationHistory', session=page)
        state = 'JSON.stringify([document.URL, history.length, window.pushes])'
        previous = text(client, page, "window.pushes=0; navigation.onnavigate = () => ++pushes; " + state)

        try:
            blocked = enqueue(client, page, 'Page.navigate', {'url': url.removesuffix('/menu') + '/next'})
            if requests.get(timeout=5)[0] != '/next':
                raise ValueError('missing held navigation')
            fragment = enqueue(client, page, 'Page.navigate', {'url': url + '#stopped'})
            stop = enqueue(client, page, 'Page.stopLoading', {})
            replies = {}
            deadline = time.monotonic() + 8
            while len(replies) < 3:
                message = client.next_message(deadline)
                if 'id' in message:
                    if message.get('sessionId') != page or 'error' in message:
                        raise ValueError(f'bad navigation reply: {message!r}')
                    replies[message['id']] = message['result']
            if (replies.get(stop) != {} or any(replies.get(key, {}).get('errorText') != 'net::ERR_ABORTED'
                                                for key in (blocked, fragment))):
                raise ValueError(f'stop did not cancel both pending commands: {replies!r}')
        finally:
            release.set()
        if (text(client, page, state) != previous or client.send('Page.getNavigationHistory', session=page) != original
                or not requests.empty()):
            raise ValueError('a stopped fragment changed the live document or browser history')
        result = client.send('Page.navigate', {'url': url + '#live'}, session=page)
        if 'errorText' in result or text(client, page, 'document.URL') != url + '#live':
            raise ValueError(f'stop canceled a later push: {result!r}')


def session_history(client: capture.Cdp) -> None:
    with editing(client) as page:
        text(client, page, """
            window.begin = history.length;
            window.original = navigation.currentEntry;
            window.changes = [];
            addEventListener('hashchange', event => changes.push(event.newURL));
            window.link = document.createElement('a');
            link.href = '#review';
            document.body.appendChild(link);
            link.click();
            'clicked'
        """)
        deadline = time.monotonic() + 3
        while text(client, page, 'String(changes.length)') == '0' and time.monotonic() < deadline:
            time.sleep(.02)
        fragment = text(client, page, """[location.hash, history.length - begin, navigation.entries().length,
            navigation.currentEntry.index, original === navigation.currentEntry, changes.length,
            changes[0] === location.href, navigation.currentEntry.url === location.href].join('|')""")
        if fragment != '#review|1|2|1|false|1|true|true':
            raise ValueError(f'unexpected fragment transition: {fragment}')
        state = text(client, page, """
            history.replaceState(7, '', '#replace');
            const replacement = [location.hash, history.state, history.length - begin, navigation.currentEntry.index];
            history.pushState(9, '', '#push');
            [...replacement, location.hash, history.state, history.length - begin, navigation.currentEntry.index,
                navigation.entries().length, changes.length, document.querySelector('a') === link].join('|')
        """)
        if state != '#replace|7|1|1|#push|9|2|2|3|1|true':
            raise ValueError(f'unexpected history update: {state}')
        print('fragment hashchange, replaceState, pushState', state, flush=True)


def shallow_tree(client: capture.Cdp) -> None:
    with editing(client) as page:
        inserted = text(client, page, """
            window.list = document.createElement('div');
            const group = document.createDocumentFragment();
            for (let i = 0; i < 2048; ++i) {
                const row = document.createElement('div');
                row.style.height = '2px';
                group.appendChild(row);
            }
            list.appendChild(group);
            document.body.appendChild(list);
            [list.childElementCount, list.offsetHeight].join('|')
        """)
        if inserted != '2048|4096':
            raise ValueError(f'wide sibling layout: {inserted}')
        moved = text(client, page, """
            const column = document.createElement('div');
            list.appendChild(column);
            while (list.firstElementChild !== column) column.appendChild(list.firstElementChild);
            [list.childElementCount, column.childElementCount, list.offsetHeight].join('|')
        """)
        if moved != '1|2048|4096':
            raise ValueError(f'wide sibling reparenting: {moved}')
        print('shallow layout', inserted, moved, flush=True)


def realtime_audio(client: capture.Cdp) -> None:
    with editing(client) as page:
        text(client, page, """
            document.body.innerHTML = '<button style="width:180px;height:80px">Play</button>';
            window.audioReport = 'waiting';
            document.querySelector('button').onclick = event => (async () => {
                if (!event.isTrusted) throw Error('untrusted click');
                const context = new AudioContext({sampleRate: 48000});
                await context.resume();
                if (context.state !== 'running' || context.sampleRate !== 48000)
                    throw Error('audio did not start');
                audioReport = 'playing';
                const input = context.createBuffer(2, 9600, context.sampleRate);
                input.getChannelData(0).fill(0.25);
                input.getChannelData(1).fill(-0.125);
                const source = context.createBufferSource();
                source.buffer = input;
                source.connect(context.destination);
                const ended = new Promise(resolve => source.onended = resolve);
                const start = context.currentTime;
                source.start();
                await ended;
                if (context.currentTime - start < 0.19) throw Error('premature completion');
                await context.suspend();
                const paused = context.currentTime;
                await new Promise(resolve => setTimeout(resolve, 80));
                if (context.state !== 'suspended' || context.currentTime !== paused)
                    throw Error('audio advanced while paused');
                await context.resume();
                const oscillator = context.createOscillator();
                const finished = new Promise(resolve => oscillator.onended = resolve);
                oscillator.connect(context.destination);
                oscillator.start();
                oscillator.stop(context.currentTime + 0.05);
                await finished;
                if (context.currentTime <= paused) throw Error('no progress after resume');
                await context.close();
                const closed = await context.resume().then(() => 'accepted', error => error.name);
                if (context.state !== 'closed' || closed !== 'InvalidStateError')
                    throw Error('closed context resumed');
                audioReport = 'complete';
            })().catch(error => audioReport = String(error));
            'ready'
        """)
        click(client, page, 45, 32)
        deadline = time.monotonic() + 5
        while True:
            report = text(client, page, 'audioReport')
            if report == 'complete':
                break
            if report not in ('waiting', 'playing') or time.monotonic() >= deadline:
                raise ValueError(f'realtime audio: {report}')
            time.sleep(.05)
        print('live stereo buffer ended, playback paused, resumed, stopped and closed', flush=True)


def offline_audio(client: capture.Cdp) -> None:
    with editing(client) as page:
        text(client, page, """
            window.audioReport = 'rendering';
            (async () => {
                const context = new OfflineAudioContext(2, 523, 8192);
                const input = context.createBuffer(2, context.length, context.sampleRate);
                const left = input.getChannelData(0);
                const right = input.getChannelData(1);
                for (let i = 0; i < input.length; ++i) {
                    left[i] = (i % 7 - 3) / 4;
                    right[i] = (i % 5 - 2) / 4;
                }
                const source = context.createBufferSource();
                source.buffer = input;
                const gain = context.createGain();
                gain.gain.value = 0.5;
                source.connect(gain).connect(context.destination);
                source.start();
                const pauses = [256, 384].map(frame => context.suspend(frame / context.sampleRate));
                const completion = new Promise(resolve => context.oncomplete = e => resolve(e.renderedBuffer));
                const duplicate = context.suspend(256 / context.sampleRate).then(() => 'accepted', e => e.name);
                const rendering = context.startRendering();
                if (await duplicate !== 'InvalidStateError') throw Error('duplicate suspension');
                for (const pause of pauses) {
                    await pause;
                    if (context.state !== 'suspended') throw Error('missed suspension');
                    audioReport += '|' + context.currentTime * context.sampleRate;
                    await context.resume();
                }
                const output = await rendering;
                if (output !== await completion || context.state !== 'closed' ||
                    output.length !== 523 || output.numberOfChannels !== 2 || output.sampleRate !== 8192)
                    throw Error('incorrect completion');
                for (let channel = 0; channel < 2; ++channel) {
                    const samples = output.getChannelData(channel);
                    const period = channel === 0 ? 7 : 5;
                    for (let i = 0; i < output.length; ++i) {
                        if (samples[i] !== (i % period - (period - 1) / 2) / 8)
                            throw Error('wrong gain at ' + channel + ':' + i);
                    }
                }
                const processing = new OfflineAudioContext(1, 1024, 8192);
                const processor = processing.createScriptProcessor(256, 1, 1);
                let blocks = 0;
                processor.onaudioprocess = event => event.outputBuffer.getChannelData(0).fill(++blocks / 8);
                processor.connect(processing.destination);
                const result = await processing.startRendering();
                const channel = result.getChannelData(0);
                const levels = [0, 0, 0.125, 0.25];
                if (blocks !== 4 || channel.length !== 1024 ||
                    channel.some((value, index) => value !== levels[index >> 8]))
                    throw Error('script processing failed after ' + blocks + ' blocks');
                audioReport += '|complete';
            })().catch(error => audioReport = String(error));
            'started'
        """)
        deadline = time.monotonic() + 5
        while True:
            report = text(client, page, 'audioReport')
            if report == 'rendering|256|384|complete':
                break
            if not report.startswith('rendering') or time.monotonic() >= deadline:
                raise ValueError(f'offline audio rendering: {report}')
            time.sleep(.025)
        print('offline audio paused twice, rendered 523 stereo frames and processed four script blocks', flush=True)


def decode_audio(client: capture.Cdp) -> None:
    with editing(client) as page:
        text(client, page, """
            window.decodeReport = 'decoding';
            (async () => {
                const context = new OfflineAudioContext(2, 17, 16000);
                function wave(rate, channels, frames, bits, format, sample) {
                    const stride = channels * bits / 8;
                    const data = new ArrayBuffer(54 + frames * stride);
                    const view = new DataView(data);
                    const u16 = (offset, value) => view.setUint16(offset, value, true);
                    const u32 = (offset, value) => view.setUint32(offset, value, true);
                    const tag = (offset, text) => new Uint8Array(data, offset, 4).set(
                        Array.from(text, c => c.charCodeAt(0)));
                    tag(0, 'RIFF');
                    u32(4, data.byteLength - 8);
                    tag(8, 'WAVE');
                    tag(12, 'JUNK');
                    u32(16, 1);
                    tag(22, 'fmt ');
                    u32(26, 16);
                    u16(30, format);
                    u16(32, channels);
                    u32(34, rate);
                    u32(38, rate * stride);
                    u16(42, stride);
                    u16(44, bits);
                    tag(46, 'data');
                    u32(50, frames * stride);
                    for (let i = 0; i < frames; ++i) {
                        for (let c = 0; c < channels; ++c) {
                            const value = sample(i, c);
                            const pos = 54 + i * stride + c * bits / 8;
                            if (format === 3) view.setFloat32(pos, value, true);
                            else if (bits === 8) view.setUint8(pos, 128 + value * 128);
                            else {
                                const signed = value * 2 ** (bits - 1);
                                for (let j = 0; j < bits / 8; ++j)
                                    view.setUint8(pos + j, signed >> (8 * j));
                            }
                        }
                    }
                    return data;
                }
                async function reject(input, name, decoder = context) {
                    const size = input.byteLength;
                    let synchronous = true;
                    let calls = 0;
                    let reason;
                    const outcome = decoder.decodeAudioData(input, () => ++calls, error => {
                        ++calls;
                        reason = synchronous && name === 'EncodingError' ? null : error;
                    }).then(() => null, error => error);
                    synchronous = false;
                    const error = await outcome;
                    await new Promise(resolve => setTimeout(resolve, 0));
                    if (!error || error.name !== name || reason !== error || calls !== 1 || input.byteLength)
                        throw Error('for ' + size + ' bytes expected ' + name + ', got ' + error + '/' + reason + '/' + calls);
                }
                const sample = (i, c) => ((i + 3 * c) % 8 - 4) / 4;
                for (const [bits, format] of [[16, 1], [8, 1], [24, 1], [32, 1], [32, 3]]) {
                    const bytes = wave(16000, 2, 17, bits, format, sample);
                    function expected(i, c) {
                        const value = sample(i, c);
                        const scale = 2 ** (bits - 1);
                        return bits <= 16 && value > 0 ? Math.fround(value * scale / (scale - 1)) : value;
                    }
                    let callback, calls = 0, synchronous = true;
                    const done = context.decodeAudioData(bytes, buffer => {
                        ++calls;
                        if (!synchronous) callback = buffer;
                    });
                    synchronous = false;
                    if (bytes.byteLength) throw Error('input retained');
                    const buffer = await done.catch(e => { throw Error(bits + '/' + format + '/' + e); });
                    if (callback !== buffer || calls !== 1 || buffer.length !== 17 ||
                        buffer.sampleRate !== 16000 || buffer.numberOfChannels !== 2)
                        throw Error('metadata or callback ' + bits + '/' + format);
                    for (let c = 0; c < 2; ++c) {
                        if (buffer.getChannelData(c).some((v, i) => v !== expected(i, c)))
                            throw Error('sample mismatch ' + bits + '/' + format + '/' + c + '/' +
                                Array.from(buffer.getChannelData(c)));
                    }
                    if (bits === 16) {
                        await reject(bytes, 'DataCloneError');
                        const source = context.createBufferSource();
                        source.buffer = buffer;
                        source.connect(context.destination);
                        source.start();
                        const output = await context.startRendering();
                        if (output.getChannelData(1).some((v, i) => v !== expected(i, 1)))
                            throw Error('rendered samples');
                    }
                }
                await reject(new ArrayBuffer(0), 'EncodingError');
                await reject(wave(16000, 1, 4, 16, 1, sample).slice(0, 31), 'EncodingError');
                for (const rate of [8000, 32000]) {
                    const input = wave(rate, 1, 1024, 16, 1, () => .5);
                    const result = await context.decodeAudioData(input);
                    const samples = result.getChannelData(0);
                    if (result.sampleRate !== 16000 || result.numberOfChannels !== 1 ||
                        samples.length !== 1024 * 16000 / rate ||
                        samples.slice(96, -96).some(value => !(Math.abs(value - .5) < .001)))
                        throw Error('resampling ' + rate + '/' + samples.length);
                }
                const wrongStride = wave(16000, 1, 4, 16, 1, sample);
                new DataView(wrongStride).setUint16(42, 3, true);
                await reject(wrongStride, 'EncodingError');
                const large = new Uint8Array(16 * 1024 * 1024 + 1);
                large.set(new Uint8Array(wave(16000, 1, 17, 16, 1, sample)));
                await reject(large.buffer, 'EncodingError');
                const highRate = new OfflineAudioContext(1, 1, 192000);
                await reject(wave(8000, 1, 180000, 8, 1, sample), 'EncodingError', highRate);
                decodeReport = 'complete';
            })().catch(error => decodeReport = String(error));
            'started'
        """)
        deadline = time.monotonic() + 5
        while True:
            report = text(client, page, 'decodeReport')
            if report == 'complete':
                break
            if report != 'decoding' or time.monotonic() >= deadline:
                raise ValueError(f'decodeAudioData: {report}')
            time.sleep(.025)
        print('decoded five WAVE encodings, rendered stereo PCM and resampled mono in both directions', flush=True)


def media_elements(client: capture.Cdp) -> None:
    with editing(client) as page:
        values = text(client, page, """
            const audio = new Audio();
            const video = document.createElement('video');
            video.poster = '';
            video.autoplay = true;
            audio.defaultMuted = true;
            video.preload = 'none';
            document.body.append(audio, video);
            const other = document.implementation.createHTMLDocument();
            other.body.append(audio);
            document.body.append(audio);
            [video.getAttribute('preload'), video.hasAttribute('autoplay'), video.readyState, video.paused,
                audio.hasAttribute('muted'), audio.readyState, audio.paused, audio.ownerDocument === document].join('|')
        """)
        if values != 'none|true|0|true|true|0|true|true':
            raise ValueError(f'unloaded audio and video: {values}')
        print('unloaded audio and video', values, flush=True)
        text(client, page, """
            window.failures = [];
            for (const tag of ['audio', 'video']) {
                const element = document.querySelector(tag);
                element.addEventListener('error', event => failures.push(
                    [tag, event.target === element, element.error.code, element.readyState, element.networkState].join(':')
                ), {once:true});
                element.src = 'data:' + tag + '/mp4;base64,AA==';
                element.load();
            }
            'requested'
        """)
        deadline = time.monotonic() + 3
        result = ''
        while time.monotonic() < deadline:
            result = text(client, page, "failures.slice().sort().join('|')")
            if '|' in result:
                break
            time.sleep(.03)
        if result != 'audio:true:4:0:3|video:true:4:0:3':
            raise ValueError(f'invalid media responses: {result}')
        print('rejected malformed media', result, flush=True)


def insert_text(client: capture.Cdp) -> None:
    with editing(client) as page:
        for value in ['é🌱', 'skip', '']:
            client.send('Input.insertText', {'text': value}, session=page)
        actual = json.loads(text(client, page, 'JSON.stringify([keys, edits, field.value])'))
        expected = [['beforeinput', 'insertText', 'é🌱', True], ['input', 'insertText', 'é🌱', True],
                    ['beforeinput', 'insertText', 'skip', True]]
        if actual != [[], expected, 'é🌱']:
            raise ValueError(f'unexpected text insertion {actual!r}')
        exact = '🌱' * 1024
        try:
            client.send('Input.insertText', {'text': exact + 'x'}, session=page)
        except CdpError as error:
            if error.error.get('code') != -32602:
                raise
        else:
            raise ValueError('accepted insertion larger than 4096 UTF-8 bytes')
        client.send('Input.insertText', {'text': exact}, session=page)
        if text(client, page, 'keys.length+"|"+edits.length+"|"+field.value') != '0|5|é🌱' + exact:
            raise ValueError('insertion limit or event count changed')
        text(client, page, """window.observed=[];
            for(const name of ['beforeinput','textInput','input'])field.addEventListener(name,e=>{
                observed.push([e.type,e.data,e.cancelable,e.isTrusted]);
            });
            field.addEventListener('beforeinput',e=>e.preventDefault(),{once:true});
            field.select(); 'selected'""")
        client.send('Input.insertText', {'text': ''}, session=page)
        result = json.loads(text(client, page,
            'JSON.stringify([observed,field.value,field.selectionStart,field.selectionEnd])'))
        before = ['beforeinput', '', True, True]
        selected = 'é🌱' + exact
        if result != [[before], selected, 0, len(selected.encode('utf-16-le')) // 2]:
            raise ValueError(f'canceled insertion changed the selection {result!r}')
        client.send('Input.insertText', {'text': ''}, session=page)
        actual = json.loads(text(client, page, 'JSON.stringify([keys, edits.slice(5), field.value, observed])'))
        cleared = [[name, 'insertText', '', True] for name in ['beforeinput', 'beforeinput', 'input']]
        sequence = [before, before, ['textInput', '', True, True], ['input', '', False, True]]
        if actual != [[], cleared, '', sequence]:
            raise ValueError(f'unexpected selection replacement {actual!r}')
        print('trusted Unicode insertion, cancellation, selection and UTF-8 limits passed', flush=True)


def keyboard(client: capture.Cdp) -> None:
    with editing(client) as page:
        for kind in (KeyPhase.RAW, KeyPhase.CHARACTER, KeyPhase.UP):
            char = kind is KeyPhase.CHARACTER
            send_key(client, page, kind, 'a', 'KeyA', 97 if char else 65, 'a' if char else '')
        events = json.loads(text(client, page, 'JSON.stringify(keys)'))
        if events != [[name, 'a', True] for name in ['keydown', 'keypress', 'keyup']]:
            raise ValueError(f'unexpected trusted key events {events!r}')
        for value in ['é🌱', 'skip']:
            client.send('Input.insertText', {'text': value}, session=page)
        events = json.loads(text(client, page, 'JSON.stringify(edits)'))
        expected = [[kind, 'insertText', value, True]
                    for value in ['a', 'é🌱'] for kind in ['beforeinput', 'input']]
        if events != expected + [['beforeinput', 'insertText', 'skip', True]]:
            raise ValueError(f'unexpected input events {events!r}')
        for method, params, code in [
            ('Input.dispatchKeyEvent', dict(type='rawKeyDown', key='a', code='KeyB'), -32602),
            ('Input.dispatchKeyEvent', dict(type='char', key='a', text='b'), -32602),
            ('Input.dispatchKeyEvent', dict(type='keyUp', key='a', modifiers=2), -32000),
            ('Input.insertText', {'text': '🌱' * 1025}, -32602),
        ]:
            try:
                client.send(method, params, session=page)
            except CdpError as error:
                if error.error.get('code') != code:
                    raise
            else:
                raise ValueError(f'{method} accepted invalid input')
        if text(client, page, "keys.length+'|'+edits.length+'|'+field.value") != '3|5|aé🌱':
            raise ValueError('canceled input changed the value or invalid input reached the document')
        client.send('Input.insertText', {'text': ''}, session=page)
        if text(client, page, 'field.value') != 'aé🌱':
            raise ValueError('empty insertion changed the field')
        limit = '🌱' * 1024
        client.send('Input.insertText', {'text': limit}, session=page)
        if text(client, page, 'field.value') != 'aé🌱' + limit:
            raise ValueError('insertion at the UTF-8 limit was lost or truncated')
        chord = dict(key='a', code='KeyA', windowsVirtualKeyCode=65, modifiers=2)
        for invalid in (['copy'], ['selectAll', 'selectAll'], []):
            try:
                client.send('Input.dispatchKeyEvent', dict(chord, type='rawKeyDown', commands=invalid), session=page)
            except CdpError as error:
                if error.error.get('code') != -32000:
                    raise
            else:
                raise ValueError('accepted unsupported editing commands')
        text(client, page, """window.chordEvents=[];
            field.value='seed'; field.setSelectionRange(1,1);
            for (const type of ['keydown','keypress','keyup'])
                field.addEventListener(type,e=>chordEvents.push([e.type,e.key,e.ctrlKey,e.isTrusted]));
            field.addEventListener('keydown',e=>e.preventDefault(),{once:true}); 'ready'""")
        for expected in ('1,1', '0,4'):
            client.send('Input.dispatchKeyEvent', dict(chord, type='rawKeyDown', commands=['selectAll']), session=page)
            client.send('Input.dispatchKeyEvent', dict(chord, type='keyUp'), session=page)
            if text(client, page, "[field.selectionStart,field.selectionEnd].join(',')") != expected:
                raise ValueError('select-all did not respect canceled keydown')
        if json.loads(text(client, page, 'JSON.stringify(chordEvents)')) != [
                ['keydown', 'a', True, True], ['keyup', 'a', True, True]] * 2:
            raise ValueError('unexpected select-all key events')
        client.send('Input.insertText', {'text': 'Ada'}, session=page)
        if text(client, page, 'field.value') != 'Ada':
            raise ValueError('select-all did not replace the previous value')
        text(client, page, """window.shiftEvents=[];
            for(const type of ['keydown','keypress','keyup'])
                field.addEventListener(type,e=>shiftEvents.push([e.type,e.key,e.shiftKey,e.isTrusted]));
            'ready'""")
        def dispatch(kind: str, **params: object) -> None:
            client.send('Input.dispatchKeyEvent', dict(type=kind, **params), session=page)

        dispatch('rawKeyDown', **chord, nativeVirtualKeyCode=65, commands=['SelectAll'])
        dispatch('keyUp', **chord, nativeVirtualKeyCode=65)
        for phase in ('keyDown', 'keyUp'):
            dispatch(phase, key='Backspace', code='Backspace', modifiers=0, windowsVirtualKeyCode=8, nativeVirtualKeyCode=8)
        if text(client, page, 'field.value') != '':
            raise ValueError('Backspace did not clear the selected value')
        for key in 'Ada default':
            vk = ord(key.upper())
            stroke = dict(key=key, code='Space' if key == ' ' else 'Key' + key.upper(),
                          modifiers=8 if key.isupper() else 0, windowsVirtualKeyCode=vk)
            dispatch('keyDown', **stroke)
            dispatch('char', **stroke, text=key)
            dispatch('keyUp', **stroke)
        if text(client, page, 'field.value') != 'Ada default':
            raise ValueError('split character sequence lost or duplicated text')
        if json.loads(text(client, page, "JSON.stringify(shiftEvents.filter(e=>e[2]))")) != [
                [kind, 'A', True, True] for kind in ('keydown', 'keypress', 'keyup')]:
            raise ValueError('expected one trusted shifted letter')
        for native in (66, 65):
            stroke = dict(key='A', code='KeyA', modifiers=8, windowsVirtualKeyCode=65, nativeVirtualKeyCode=native)
            try:
                dispatch('keyDown', **stroke)
            except CdpError as error:
                if native != 66 or error.error.get('code') != -32000:
                    raise
                continue
            if native != 65:
                raise ValueError('accepted inconsistent shifted key codes')
            dispatch('char', **stroke, text='A')
            dispatch('keyUp', **stroke)
        if text(client, page, 'field.value') != 'Ada defaultA':
            raise ValueError('shifted key with native code did not insert exactly once')
        print('trusted keys, Unicode insertion, cancellation and invalid input checked', flush=True)
        content = text(client, page, """(() => {
            field.blur();
            document.body.style.height = '3200px';
            window.released = 0;
            document.addEventListener('scrollend', () => released++);
            return String(document.documentElement.scrollHeight > innerHeight);
        })()""")
        if content != 'true':
            raise ValueError('expected scrollable keyboard fixture')
        send_key(client, page, KeyPhase.DOWN, ' ', 'Space', 32, ' ')
        deadline = time.monotonic() + 3
        while text(client, page, 'String(scrollY > 0)') != 'true':
            if time.monotonic() >= deadline:
                raise ValueError('space did not scroll')
            time.sleep(0.02)
        if text(client, page, 'String(released)') != '0':
            raise ValueError('space scroll finished before release')
        send_key(client, page, KeyPhase.UP, ' ', 'Space', 32)
        deadline = time.monotonic() + 3
        while text(client, page, 'String(released)') != '1':
            if time.monotonic() >= deadline:
                raise ValueError('space release did not finish the scroll')
            time.sleep(0.02)
        print('space scrolled and keyup finished the gesture', flush=True)


def timed_services(client: capture.Cdp) -> None:
    with application(ANSWER) as (url, requests, _, _), capture.visit(client, url) as page:
        if requests.get(timeout=5)[0] != '/menu':
            raise ValueError('missing document for service callbacks')
        text(client, page, """
            let stages = [];
            function store(name) {
                try {
                    localStorage.setItem('stage', name);
                    document.cookie = 'stage=' + name + '; path=/';
                    stages.push(localStorage.getItem('stage') + '|' + document.cookie);
                } catch (error) {
                    stages.push(error.name);
                }
            }
            setTimeout(() => {
                store('timeout');
                requestAnimationFrame(() => {
                    store('frame');
                    fetch('/stock?item=coffee');
                });
            }, 50);
            'armed'
        """)
        if requests.get(timeout=5)[0] != '/stock?item=coffee':
            raise ValueError('missing animation callback')
        observed = text(client, page, "stages.join('/')")
        if observed != 'timeout|stage=timeout/frame|stage=frame':
            raise ValueError(f'wrong timer and frame service results {observed!r}')
        with capture.visit(client, url) as sibling:
            if text(client, sibling, "localStorage.getItem('stage')+'|'+document.cookie") != 'frame|stage=frame':
                raise ValueError('sibling did not see the committed values')
        print('silent timer and animation frame wrote cookies and storage visible to a sibling', flush=True)


def detached_import(client: capture.Cdp) -> None:
    assets = {
        '/parser': ('text/html', b'<!doctype html><link rel=icon href=data:,><p id=probe>before</p>'),
        '/barrier': ('text/plain', b'parsed'),
        '/parsed.css': ('text/css', b'#probe { color: rgb(14, 53, 90) }'),
    }
    with application('', assets=assets) as (url, requests, _, _), \
            capture.visit(client, url.removesuffix('/menu') + '/parser') as page:
        state = text(client, page, """
            window.parsed = new DOMParser().parseFromString(
                '<style>@import url(/parsed.css)</style><script>document.ran = true</script>', 'text/html');
            [parsed.defaultView === null, parsed.scripts.length, parsed.ran, document.ran].join('|')
        """)
        if state != 'true|1||':
            raise ValueError(f'expected an inert document with a synchronous script node: {state}')
        response = client.send('Runtime.evaluate', {
            'expression': "fetch('/barrier').then(response => response.text())",
            'returnByValue': True, 'awaitPromise': True,
        }, session=page, timeout=8)
        if response.get('result', {}).get('value') != 'parsed':
            raise ValueError(f'failed to reach the parser barrier: {response!r}')
        expect_paths(requests, '/parser', '/barrier')
        if not requests.empty():
            raise ValueError('detached stylesheet initiated a request')
        if text(client, page, "document.head.appendChild(parsed.querySelector('style')).tagName") != 'STYLE':
            raise ValueError('failed to adopt the parsed stylesheet')
        expect_paths(requests, '/parsed.css')
        deadline = time.monotonic() + 5
        while text(client, page, "getComputedStyle(document.querySelector('#probe')).color") != 'rgb(14, 53, 90)':
            if time.monotonic() > deadline:
                raise ValueError('adopted stylesheet did not style the active document')
            time.sleep(.02)
        if not requests.empty():
            raise ValueError('adopted stylesheet fetched more than once')


def live_assets(client: capture.Cdp) -> None:
    css = b'#asset { color: rgb(13, 42, 71) }'
    script = b'window.executions++; document.querySelector("#asset").textContent = "ready"'
    assets = {
        '/assets': ('text/html', b'<!doctype html><link rel=stylesheet href="/first.css?v=a%2Fb&amp;v=x+y">'
                    b'<p id=asset>loading</p><script src="/first.js?build"></script>'),
        '/first.css?v=a%2Fb&v=x+y': ('text/css', b'#asset { width: 73px }'),
        '/first.js?build': ('text/javascript', b'window.firstWidth = document.getElementById("asset").offsetWidth'),
        '/late.css?v=2': ('text/css', css),
        '/late.js': ('application/javascript', script),
        '/wrong.css': ('text/plain', b'#asset { color: red }'),
        '/wrong.js': ('text/plain', b'window.executions++'),
        '/missing.css': ('text/css', b'#asset { color: red }'),
        '/bad.js': ('text/javascript', b'window.executions++; //\xff'),
    }
    redirects = {'/redirect.css': '/late.css?v=2'}
    with application('', assets=assets, redirects=redirects) as (url, requests, _, _), \
            capture.visit(client, url.removesuffix('/menu') + '/assets') as page:
        root = url.removesuffix('/menu')
        if text(client, page, 'String(window.firstWidth)') != '73':
            raise ValueError('parser script did not observe the versioned stylesheet')
        client.send('Network.enable', session=page)
        response = client.send('Runtime.evaluate', {'expression': """
            window.executions = 0;
            window.addAsset = (tag, path) => new Promise(resolve => {
                const element = document.createElement(tag);
                if (tag === 'link') {
                    element.rel = 'stylesheet';
                    element.href = path;
                } else {
                    element.src = path;
                }
                element.onload = () => resolve('loaded');
                element.onerror = () => resolve('error');
                document.head.append(element);
            });
            new Promise(resolve => setTimeout(resolve, 30)).then(() =>
                Promise.all([addAsset('link', '/late.css?v=2'), addAsset('script', '/late.js')])
            ).then(JSON.stringify)
        """, 'returnByValue': True, 'awaitPromise': True}, session=page, timeout=8)
        if response.get('result', {}).get('value') != '["loaded","loaded"]':
            raise ValueError(f'late resources did not load: {response!r}')
        state = """[executions, document.querySelector('#asset').textContent,
                    getComputedStyle(document.querySelector('#asset')).color].join('|')"""
        if text(client, page, state) != '1|ready|rgb(13, 42, 71)':
            raise ValueError('script or stylesheet missing from the live document')
        pending = {root + '/late.js': ('Script', script), root + '/late.css?v=2': ('Stylesheet', css)}
        while pending:
            event = client.wait_event('Network.responseReceived', session=page, timeout=5)
            kind, body = pending.pop(event['response']['url'])
            report = client.send('Network.getResponseBody', {'requestId': event['requestId']}, session=page)
            if event['type'] != kind or report != {'body': body.decode(), 'base64Encoded': False}:
                raise ValueError(f'wrong resource type or body: {event!r} {report!r}')
        refused = client.send('Runtime.evaluate', {'expression': """
            Promise.all([addAsset('link', '/wrong.css'), addAsset('script', '/wrong.js'), addAsset('link', '/missing.css'),
                         addAsset('script', '/bad.js'), addAsset('link', '/redirect.css')]).then(JSON.stringify)
        """, 'returnByValue': True, 'awaitPromise': True}, session=page, timeout=8)
        encoded = refused.get('result', {}).get('value')
        if (not isinstance(encoded, str) or json.loads(encoded) != ['error'] * 5
                or text(client, page, state) != '1|ready|rgb(13, 42, 71)'):
            raise ValueError(f'invalid resource changed the document: {refused!r}')
        expected = sorted([*assets, *redirects])
        arrived = [requests.get(timeout=5)[0] for _ in expected]
        if sorted(arrived) != expected or not requests.empty():
            raise ValueError(f'wrong asset requests: {arrived!r}')

def queued_fetches(client: capture.Cdp) -> None:
    paths = [f'/query-{i}' for i in range(8)]
    held = ['/api/promotions', '/api/items/tea', '/api/prices?currency=USD', '/api/availability/tea']
    assets = {path: ('text/plain', path.encode()) for path in paths}
    with application('', assets=assets) as (url, requests, release, _), capture.visit(client, url) as page:
        def evaluate(script: str, expected: list[str]) -> None:
            response = client.send('Runtime.evaluate', {
                'expression': script + '.then(JSON.stringify)', 'returnByValue': True, 'awaitPromise': True,
            }, session=page, timeout=8)
            if 'exceptionDetails' in response or json.loads(response['result']['value']) != expected:
                raise ValueError(f'unexpected fetch results {response!r}')

        def received(expected: list[str]) -> None:
            delivered = [requests.get(timeout=5)[0] for _ in expected]
            if sorted(delivered) != sorted(expected) or not requests.empty():
                raise ValueError(f'unexpected transfers {delivered!r}')

        received(['/menu'])
        evaluate("""
            window.read = (path, options) => fetch(path, options).then(r => r.text()).catch(e => e.name);
            Promise.all(Array.from({length:8}, (_, i) => read('/query-' + i, {mode:'no-cors'})))
        """, paths)
        received(paths)
        text(client, page, f"window.held = {json.dumps(held)}.map(path => read(path)); 'busy'")
        try:
            received(held)
            evaluate("""
                window.abort = new AbortController();
                window.waiting = [read('/query-0'), read('/query-1', {signal:abort.signal}), read('/query-2'), read('/query-3')];
                Promise.all([read('/query-4')])
            """, ['TypeError'])
            evaluate("abort.abort(); Promise.all([waiting[1]])", ['AbortError'])
            text(client, page, "waiting.push(read('/query-5')); 'queued'")
            if not requests.empty():
                raise ValueError('more than four live transfers before release')
        finally:
            release.set()
        evaluate("Promise.all(waiting)", ['/query-0', 'AbortError', '/query-2', '/query-3', '/query-5'])
        evaluate("Promise.all(held)", ['discount', '{"id":"tea","name":"Jasmine tea"}',
                                       '{"regular":"$3","discount":"$2"}', '{"available":true}'])
        received(['/query-0', '/query-2', '/query-3', '/query-5'])

def handle_budget(client: capture.Cdp) -> None:
    with application('') as (url, _, _, _), capture.visit(client, url) as page:
        targets = client.send('Target.getTargets')['targetInfos']
        [target] = [entry['targetId'] for entry in targets if entry['url'] == url]
        other = client.send('Target.attachToTarget', {'targetId': target, 'flatten': True})['sessionId']

        def keep(session: str) -> str:
            return client.send('Runtime.evaluate', {
                'expression': '({self:document})', 'objectGroup': 'shared',
            }, session=session)['result']['objectId']

        def rejected(method: str, params: dict[str, object], code: int) -> None:
            try:
                client.send('Runtime.' + method, params, session=page, timeout=5)
            except CdpError as error:
                if error.error.get('code') == code:
                    return
                raise
            raise ValueError(f'accepted invalid Runtime.{method}')

        owned = keep(page)
        foreign = keep(other)
        call = {'objectId': owned, 'functionDeclaration': 'function(){window.invalid=true}'}
        rejected('callFunctionOn', dict(call, objectId=foreign), -32000)
        rejected('callFunctionOn', dict(call, arguments=[{'objectId': foreign}]), -32000)
        rejected('releaseObject', {'objectId': foreign}, -32000)
        rejected('callFunctionOn', dict(call, arguments=[{'value': 1, 'objectId': owned}]), -32602)
        rejected('callFunctionOn', dict(call, arguments=[{}] * 65), -32602)
        value = client.send('Runtime.callFunctionOn', {
            'functionDeclaration': """function(data) {
                return Object.hasOwn(data,'__proto__') && data.__proto__===17 && data.s.charCodeAt(0)===55296;
            }""",
            'objectId': owned, 'returnByValue': True, 'arguments': [{'value': {'__proto__': 17, 's': '\ud800'}}],
        }, session=page)
        if value['result'].get('value') is not True:
            raise ValueError(f'lost JSON key or UTF-16 code unit: {value}')
        client.send('Runtime.releaseObjectGroup', {'objectGroup': 'shared'}, session=page)
        value = client.send('Runtime.callFunctionOn', {
            'functionDeclaration': 'function(){return this.self===document}',
            'objectId': foreign, 'returnByValue': True,
        }, session=other)
        if value['result'].get('value') is not True:
            raise ValueError('released another session’s group')
        ids = {keep(other) for _ in range(255)}
        if len(ids) != 255 or foreign in ids:
            raise ValueError('reused a live object ID')
        rejected('evaluate', {'expression': 'window.invalid=true; ({})'}, -32000)
        if text(client, page, 'String(window.invalid)') != 'undefined':
            raise ValueError('rejected call ran code')
        client.send('Target.detachFromTarget', {'sessionId': other})
        if client.wait_event('Target.detachedFromTarget', timeout=10).get('sessionId') != other:
            raise ValueError('unrelated session detached')
        if keep(page) in ids:
            raise ValueError('reused detached session identifier')


def tab_targets(client: capture.Cdp) -> None:
    tabs = [{'type': 'tab'}]
    pages = [{'type': 'page'}]

    def items(**fields: object) -> list[dict[str, object]]:
        return client.send('Target.getTargets', fields)['targetInfos']

    def tab_for(url: str) -> dict[str, object]:
        result = items()
        matches = [t for t in result if t['url'] == url]
        if any(t['type'] != 'tab' for t in result) or len(matches) != 1:
            raise ValueError(f'expected one matching tab in the filtered list: {result!r}')
        return matches[0]

    html = b'<!doctype html><title>Checkout</title><link rel=icon href=data:,>'
    with application('', assets={'/menu': ('text/html', html), '/menu?next': ('text/html', html)}) as (url, requests, _, _):
        with capture.visit(client, url) as page:
            if items(filter=[]) or any(item['type'] == 'tab' for item in items()):
                raise ValueError('default or empty target filter exposed tabs')
            target = client.send('Target.getTargetInfo', session=page)['targetInfo']
            selected = items(filter=tabs)
            client.events.clear()
            client.send('Target.setDiscoverTargets', {'discover': True, 'filter': tabs})
            tab = tab_for(url)
            tab_id = tab['targetId']
            if (tab not in selected or tab_id == target['targetId'] or tab['title'] != 'Checkout'
                    or tab['browserContextId'] != target['browserContextId'] or tab['attached']
                    or tab['embedderData'] != {'tabActive': True, 'tabPinned': False, 'tabStripIndex': 1}):
                raise ValueError(f'incorrect tab metadata: {tab!r}')
            observed = [e['params']['targetInfo'] for e in client.events if e.get('method') == 'Target.targetCreated']
            if tab not in observed or client.send('Target.getTargetInfo', {'targetId': tab_id})['targetInfo'] != tab:
                raise ValueError('target query and discovery events disagree')
            if (target not in items(filter=pages) or items(filter=[{'type': 'tab', 'exclude': True}, *tabs])
                    or tab_for(url) != tab):
                raise ValueError('explicit filter changed the browser discovery subscription')
            client.send('Page.enable', session=page)
            client.events.clear()
            client.send('Page.navigate', {'url': url + '?next'}, session=page)
            client.wait_event('Page.loadEventFired', session=page, timeout=6)
            if tab_for(url + '?next')['targetId'] != tab_id:
                raise ValueError('replaced the tab identity at navigation')
        if any(item['targetId'] == tab_id for item in items()):
            raise ValueError('closed tab still listed')
        destroyed = client.wait_event('Target.targetDestroyed', timeout=6)
        if destroyed['targetId'] != tab_id:
            raise ValueError(f'unexpected destruction event: {destroyed!r}')
        client.send('Target.setDiscoverTargets', {'discover': False})
        if any(item['type'] == 'tab' for item in items()):
            raise ValueError('tab subscription survived cancellation')
        expect_paths(requests, '/menu', '/menu?next')
        print('distinct tab ID, filtered discovery, navigation and destruction', flush=True)


def isolated_world(client: capture.Cdp) -> None:
    html = b'<!doctype html><link rel=icon href=data:,><body><button id=order>Tea</button>'
    assets = {'/menu': ('text/html', html), '/menu?next': ('text/html', html)}
    with application('', assets=assets) as (url, _, _, _), capture.visit(client, url) as page:
        frame = client.send('Page.getFrameTree', session=page)['frameTree']['frame']['id']
        client.events.clear()
        client.send('Runtime.enable', session=page)
        event = 'Runtime.executionContextCreated'
        root = client.wait_event(event, session=page, timeout=6)['context']

        def create(name: str) -> int:
            return client.send('Page.createIsolatedWorld', {
                'frameId': frame, 'worldName': name, 'grantUniveralAccess': False,
            }, session=page)['executionContextId']

        def world(name: str) -> dict[str, object]:
            identifier = create(name)
            context = client.wait_event(event, session=page, timeout=6)['context']
            if (identifier == root['id'] or context['id'] != identifier or not context['uniqueId']
                    or context['name'] != name or context['auxData'].get('frameId') != frame
                    or context['auxData'].get('isDefault') is not False or context['auxData'].get('type') != 'isolated'):
                raise ValueError(f'unexpected inspector world: {context!r}')
            if create(name) != identifier:
                raise ValueError(f'{name} changed its context within one document')
            return context

        def evaluate(source: str, **selector: object) -> object:
            reply = client.send('Runtime.evaluate', {'expression': source, 'returnByValue': True, **selector}, session=page)
            if 'exceptionDetails' in reply:
                raise ValueError(f'isolated evaluation threw: {reply!r}')
            return reply['result']['value']

        first = world('orders λ')
        second = world('receipts')
        if len({ctx['uniqueId'] for ctx in (root, first, second)}) != 3 or first['id'] == second['id']:
            raise ValueError('aliased inspector contexts')
        if evaluate("globalThis.label='page';document.body.local=0;label") != 'page':
            raise ValueError('main-world setup failed')
        update = """globalThis.label='orders'; document.body.local=7;
            document.getElementById('order').textContent='Jasmine';
            [label, document.body.local]"""
        if evaluate(update, contextId=first['id']) != ['orders', 7]:
            raise ValueError('isolated write failed')
        client.send('HeapProfiler.collectGarbage', session=page)
        read = "[globalThis.label??'', document.body.local??-1, document.body.innerText.trim()]"

        def check_worlds() -> None:
            for context, value in ((root, ['page', 0]), (first, ['orders', 7]), (second, ['', -1])):
                result = evaluate(read, uniqueContextId=context['uniqueId'])
                if result != [*value, 'Jasmine']:
                    raise ValueError(f'incorrect world or wrapper in {context!r}: {result!r}')

        check_worlds()
        client.send('Page.enable', session=page)
        client.events.clear()
        fragment = url + '#same'
        reply = client.send('Page.navigate', {'url': fragment}, session=page)
        if reply.get('frameId') != frame or 'loaderId' in reply or 'errorText' in reply:
            raise capture.NavigationError(reply)
        within = client.wait_event('Page.navigatedWithinDocument', session=page, timeout=6)
        if within.get('frameId') != frame or within.get('url') != fragment:
            raise ValueError(f'unexpected same-document navigation: {within!r}')
        if create('orders λ') != first['id'] or create('receipts') != second['id']:
            raise ValueError('fragment navigation replaced a named world')
        check_worlds()
        client.events.clear()
        client.send('Page.navigate', {'url': url + '?next'}, session=page)
        client.wait_event('Page.loadEventFired', session=page, timeout=6)
        for selector in ({'contextId': first['id']}, {'uniqueContextId': second['uniqueId']}):
            try:
                evaluate("globalThis.retired=true", **selector)
            except CdpError:
                continue
            raise ValueError(f'stale inspector context survived navigation: {selector}')
        client.events.clear()
        current = world('orders λ')
        if (current['id'] == first['id'] or current['uniqueId'] == first['uniqueId']
                or evaluate(read, contextId=current['id']) != ['', -1, 'Tea']
                or evaluate("typeof retired") != 'undefined'):
            raise ValueError('old globals or wrappers survived document replacement')
        print('named isolated worlds, unique contexts, shared DOM and navigation retirement', flush=True)


def object_handles(client: capture.Cdp) -> None:
    html = '<!doctype html><title>world</title><body><button id="item">start</button>'
    assets = {'/menu': ('text/html', html.encode()), '/menu?next': ('text/html', html.encode())}
    with application('', assets=assets) as (url, _, _, _), capture.visit(client, url) as page:
        def result(method: str, **params: object) -> dict[str, object]:
            response = client.send('Runtime.' + method, params, session=page, timeout=6)
            if 'exceptionDetails' in response:
                raise ValueError(f'exception during {method}: {response!r}')
            return response['result']

        def rejected(object_id: str) -> None:
            try:
                client.send('Runtime.callFunctionOn', {
                    'objectId': object_id,
                    'functionDeclaration': 'function(){window.stale=true}',
                }, session=page, timeout=5)
            except CdpError as error:
                if error.error.get('code') == -32000:
                    return
                raise
            raise ValueError('retained an invalid object')

        client.events.clear()
        client.send('Runtime.enable', session=page)
        context = client.wait_event('Runtime.executionContextCreated', session=page, timeout=6)['context']
        response = result('evaluate', expression="""({
            item:document.getElementById('item'), count:1,
            get fail(){document.title='read'; throw Error('unexpected getter')}
        })""", objectGroup='cart')
        node = result('evaluate', expression="document.getElementById('item')")
        if response['type'] != 'object' or node.get('subtype') != 'node':
            raise ValueError(f'wrong object types: {response}, {node}')
        receiver = response['objectId']
        item = node['objectId']
        for total in (4, 7):
            client.send('HeapProfiler.collectGarbage', {}, session=page)
            value = result('callFunctionOn', objectId=receiver, functionDeclaration="""function(el,n) {
                if(this.item!==el) throw Error('lost node');
                this.count+=n;
                el.textContent=String(this.count);
                return this.count;
            }""", arguments=[{'objectId': item}, {'value': 3}], returnByValue=True)
            if value.get('value') != total:
                raise ValueError(f'lost receiver state: {value}')
        if text(client, page, "document.title+'|'+document.body.innerText.trim()") != 'world|7':
            raise ValueError('getter executed or missing element edit')
        args = [{'value': {'key': 17, 'rows': [True, None, '"\\\nλ']}}, {}]
        value = result('callFunctionOn', executionContextId=context['id'], functionDeclaration="""function(data, empty) {
            return this===window && data.key===17 && empty===undefined && data.rows[0] &&
                data.rows[1]===null ? data.rows[2] : 'fail';
        }""", arguments=args, returnByValue=True)
        if value.get('value') != args[0]['value']['rows'][2]:
            raise ValueError(f'wrong execution context or argument decoding: {value}')
        copy = result('callFunctionOn', objectId=receiver, functionDeclaration='function(){return [this.item]}')
        if copy.get('subtype') != 'array':
            raise ValueError(f'lost returned reference: {copy}')
        value = result('callFunctionOn', objectId=copy['objectId'], returnByValue=True, awaitPromise=True,
                       functionDeclaration="""function(){return new Promise(done=>setTimeout(()=>done(this[0].id),10))}""")
        if value.get('value') != 'item':
            raise ValueError(f'wrong async result: {value}')
        client.send('Runtime.releaseObjectGroup', {'objectGroup': 'cart'}, session=page)
        rejected(receiver)
        rejected(copy['objectId'])
        if result('callFunctionOn', objectId=item, returnByValue=True,
                  functionDeclaration='function(){return this.id}')['value'] != 'item':
            raise ValueError('lost ungrouped object')
        client.send('Runtime.releaseObject', {'objectId': item}, session=page)
        rejected(item)
        if text(client, page, 'String(window.stale)') != 'undefined':
            raise ValueError('called stale receiver')
        previous = result('evaluate', expression='document')['objectId']
        client.send('Page.enable', session=page)
        client.events.clear()
        client.send('Page.navigate', {'url': url + '?next'}, session=page)
        client.wait_event('Page.loadEventFired', session=page, timeout=6)
        rejected(previous)


def promises(client: capture.Cdp) -> None:
    assets = {'/tea': ('text/plain', b'oolong')}
    with application('', assets=assets) as (url, requests, _, _), capture.visit(client, url) as page:
        def evaluate(script: str) -> dict[str, object]:
            return client.send('Runtime.evaluate', {'expression': script, 'returnByValue': True, 'awaitPromise': True},
                               session=page, timeout=8)

        for expression, expected in [
            ("Promise.resolve(23)", 23),
            ("(async () => {await 0; return 'after'})()", 'after'),
            ("Promise.resolve({count:3,name:'tea'})", {'count': 3, 'name': 'tea'}),
            ("Promise.resolve(Object.assign(new Map([['internal', 17]]), {order:[2]}))", {'order': [2]}),
            ("Promise.resolve({orders:[{tea:[1,null], '':{}},[]], settled:true})",
             {'orders': [{'tea': [1, None], '': {}}, []], 'settled': True}),
            ("new Promise(done => setTimeout(() => done(7), 50))", 7),
            ("""new Promise((resolve, reject) => {
                let req = new XMLHttpRequest();
                req.open('GET', '/tea');
                req.onload = () => resolve(req.responseText);
                req.onerror = () => reject('request failed');
                req.send();
            })""", 'oolong'),
        ]:
            response = evaluate(expression)
            if 'exceptionDetails' in response or response['result']['value'] != expected:
                raise ValueError(f'wrong awaited value for {expression}: {response!r}')
        for expression, expected in [
            ("Promise.reject('reason')", 'reason'),
            ("Promise.resolve().then(() => {throw 7})", 7),
            ("new Promise((_, reject) => setTimeout(() => reject('later'), 50))", 'later'),
        ]:
            response = evaluate(expression)
            if (response['result'].get('value') != expected
                    or response.get('exceptionDetails', {}).get('text') != 'Uncaught (in promise)'):
                raise ValueError(f'missing Promise rejection for {expression}: {response!r}')
        if text(client, page, "'still live'") != 'still live':
            raise ValueError('page stopped after a rejection')
        paths = []
        while not requests.empty():
            path, _ = requests.get_nowait()
            if path != '/favicon.ico':
                paths.append(path)
        if paths != ['/menu', '/tea']:
            raise ValueError(f'expected one request from the awaited script, got {paths!r}')
        print('awaited microtask, object, timer, network reply and rejection')


def await_resolver(client: capture.Cdp, session: str) -> int:
    return enqueue(client, session, 'Runtime.evaluate', {
        'expression': 'new Promise(done => resolvers.push(done))', 'returnByValue': True, 'awaitPromise': True,
    })


def pending_evaluations(client: capture.Cdp) -> None:
    with application('') as (url, _, _, _), capture.visit(client, url) as page:
        text(client, page, "window.resolvers=[]; 'ready'")
        identifiers = [await_resolver(client, page) for _ in range(2)]
        if text(client, page, 'String(resolvers.length)') != '2':
            raise ValueError('each pending expression must run once')
        client.send('HeapProfiler.collectGarbage', {}, session=page)
        for index in (1, 0):
            expected = f'tea-{index}'
            text(client, page, f"resolvers[{index}]('{expected}'); 'resolved'")
            deadline = time.monotonic() + 5
            while True:
                response = client.next_message(deadline)
                if 'id' in response:
                    break
            if (response.get('id') != identifiers[index] or response.get('sessionId') != page
                    or response.get('result', {}).get('result', {}).get('value') != expected):
                raise ValueError(f'wrong completion for pending evaluation {index}: {response!r}')
        if text(client, page, 'String(resolvers.length)') != '2':
            raise ValueError('polling executed an expression again')
        print('two pending evaluations survived collection and resolved in reverse order')

        targets = client.send('Target.getTargets')['targetInfos']
        [target] = [entry['targetId'] for entry in targets if entry['url'] == url]
        other = client.send('Target.attachToTarget', {'targetId': target, 'flatten': True})['sessionId']
        for _ in range(16):
            await_resolver(client, other)
        params = {'expression': 'Promise.resolve(resolvers.push(null))', 'returnByValue': True, 'awaitPromise': True}
        try:
            client.send('Runtime.evaluate', params, session=other, timeout=8)
        except CdpError as error:
            if error.error.get('code') != -32000:
                raise
        else:
            raise ValueError('accepted an evaluation past the pending limit')
        if text(client, page, 'String(resolvers.length)') != '18':
            raise ValueError('overflow ran script or missed an earlier evaluation')
        client.send('Target.detachFromTarget', {'sessionId': other})
        if client.wait_event('Target.detachedFromTarget', timeout=10).get('sessionId') != other:
            raise ValueError('unrelated session detached')
        if client.send('Runtime.evaluate', params, session=page, timeout=8)['result'].get('value') != 19:
            raise ValueError('pending evaluations survived detach')

        pending = await_resolver(client, page)
        if text(client, page, 'String(resolvers.length)') != '20':
            raise ValueError('pending evaluation was not started before navigation')
        reply = client.send('Page.navigate', {'url': url}, session=page)
        if reply.get('errorText') or not reply.get('loaderId'):
            raise capture.NavigationError(reply)
        deadline = time.monotonic() + 8
        while True:
            reply = client.next_message(deadline)
            if 'id' in reply:
                break
        if (reply.get('id') != pending or reply.get('sessionId') != page
                or reply.get('error', {}).get('code') != -32000):
            raise ValueError(f'wrong reply for navigation during evaluation: {reply!r}')
        if text(client, page, 'typeof window.resolvers') != 'undefined':
            raise ValueError('resolvers survived navigation')
        print('pending limit rejected before evaluation, detach freed slots and navigation rejected the old command')


def emulation(client: capture.Cdp) -> None:
    probe = """JSON.stringify([navigator.userAgent, navigator.platform, navigator.language, innerWidth, innerHeight,
        Intl.DateTimeFormat().resolvedOptions().locale, Intl.DateTimeFormat().resolvedOptions().timeZone,
        new Date(0).getTimezoneOffset(), new Date(17000000000).getTimezoneOffset()])"""
    agent = 'shadowdriver-test/1.0'
    expected = [agent, 'MacIntel', 'en-US', 1920, 947, 'fr-CA', 'America/Los_Angeles', 480, 420]
    document = f'<!doctype html><script>var parsed={probe}</script>'.encode()
    with application('', assets={'/emulated': ('text/html', document), '/restored': ('text/plain', b'ok')}) as (url, requests, _, _):
        with capture.visit(client, url) as page:
            client.send('Emulation.clearDeviceMetricsOverride', session=page)
            initial = json.loads(text(client, page, probe))
            if text(client, page, 'String(navigator.webdriver)') != 'true':
                raise ValueError('automated browser has no webdriver signal')
            targets = client.send('Target.getTargets')['targetInfos']
            [target] = [t['targetId'] for t in targets if t['url'] == url]
            other = client.send('Target.attachToTarget', {'targetId': target, 'flatten': True})['sessionId']
            client.send('Emulation.setDeviceMetricsOverride',
                        {'width': 1920, 'height': 947, 'deviceScaleFactor': 1, 'mobile': False}, session=other)
            client.send('Emulation.setTimezoneOverride', {'timezoneId': expected[6]}, session=other)
            client.send('Emulation.setLocaleOverride', {'locale': expected[5]}, session=other)
            client.send('Network.setUserAgentOverride',
                        {'userAgent': agent, 'platform': expected[1], 'acceptLanguage': expected[2]}, session=other)
            try:
                client.send('Emulation.setDeviceMetricsOverride',
                            {'width': -1, 'height': 100, 'deviceScaleFactor': 1, 'mobile': False}, session=other)
            except CdpError as error:
                if error.error['code'] != -32602:
                    raise
            else:
                raise ValueError('accepted a negative viewport width')
            try:
                client.send('Emulation.setTimezoneOverride', {'timezoneId': 'NoSuch/Zone'}, session=other)
            except CdpError as error:
                if error.error['code'] != -32602:
                    raise
            else:
                raise ValueError('accepted an unavailable time zone')
            live = json.loads(text(client, page, probe))
            if live != expected:
                raise ValueError(f'wrong live environment {live!r}')
            client.send('Page.addScriptToEvaluateOnNewDocument', {'source': f'var before={probe}'}, session=page)
            reply = client.send('Page.navigate', {'url': url.removesuffix('menu') + 'emulated'}, session=page)
            if reply.get('errorText') or not reply.get('loaderId'):
                raise capture.NavigationError(reply)
            deadline = time.monotonic() + 15
            while True:
                event = client.wait_event('Page.lifecycleEvent', session=page, timeout=deadline - time.monotonic())
                if event.get('loaderId') == reply['loaderId'] and event.get('name') == 'load':
                    break
            for expression in ('before', 'parsed', probe):
                observed = json.loads(text(client, page, expression))
                if observed != expected:
                    raise ValueError(f'wrong environment at {expression}: {observed!r}')
            headers = []
            while not requests.empty():
                path, header = requests.get_nowait()
                if path == '/emulated':
                    headers.append(header)
            if headers != [agent]:
                raise ValueError(f'wrong navigation headers {headers!r}')
            text(client, page, f"""setTimeout(function check() {{
                if (navigator.userAgent === '{agent}') return setTimeout(check, 25);
                window.afterDetach = {probe};
                let request = new XMLHttpRequest();
                request.open('GET', '/restored');
                request.send();
            }}, 25); 'scheduled'""")
            client.send('Target.detachFromTarget', {'sessionId': other})
            if client.wait_event('Target.detachedFromTarget', timeout=10).get('sessionId') != other:
                raise ValueError('unrelated session detached')
            if requests.get(timeout=8) != ('/restored', initial[0]):
                raise ValueError('detached session still controlled the next request')
            if json.loads(text(client, page, 'afterDetach')) != initial:
                raise ValueError('environment survived detach in a timer callback')
            restored = json.loads(text(client, page, probe))
            if restored != initial:
                raise ValueError(f'environment survived detach: {restored!r}, initial {initial!r}')
            print('identity, viewport, time zone and locale matched live, at startup, after parsing and on detach')


def startup(client: capture.Cdp) -> None:
    with application(ANSWER) as (url, requests, _, _), capture.visit(client, url) as page:
        if requests.get(timeout=5)[0] != '/menu':
            raise ValueError('missing initial document')
        delayed = client.send('Page.addScriptToEvaluateOnNewDocument', {'source': "var delayed = 'yes'"}, session=page)
        if text(client, page, "typeof delayed") != 'undefined':
            raise ValueError('delayed script ran before navigation')
        reply = client.send('Page.navigate', {'url': url}, session=page)
        if reply.get('errorText') or not reply.get('loaderId'):
            raise capture.NavigationError(reply)
        if text(client, page, "delayed") != 'yes':
            raise ValueError('missing preload after navigation')
        client.send('Page.removeScriptToEvaluateOnNewDocument', {'identifier': delayed['identifier']}, session=page)
        scripts = [
            """var trace = document.body === null && document.documentElement === null ? 'empty' : 'current';
               queueMicrotask(() => trace += 'π');""",
            "trace += 'B'; throw 3",
            "trace += 'C'; localStorage.setItem('init', trace); document",
        ]
        ids = []
        for source in scripts:
            reply = client.send('Page.addScriptToEvaluateOnNewDocument',
                                {'source': source, 'runImmediately': True}, session=page)
            ids.append(reply['identifier'])
        if text(client, page, 'trace') != 'currentπBC':
            raise ValueError('document script was not installed on the current page')
        target = url.removesuffix('menu') + 'startup'
        reply = client.send('Page.navigate', {'url': target}, session=page)
        if reply.get('errorText') or not reply.get('loaderId'):
            raise capture.NavigationError(reply)
        actual = text(client, page, "trace + '|' + localStorage.getItem('init')")
        if actual != 'emptyπBCI|emptyπBC':
            raise ValueError(f'document start script order {actual!r}')
        client.send('Page.removeScriptToEvaluateOnNewDocument', {'identifier': ids[1]}, session=page)
        for options, expected in [({'scriptToEvaluateOnLoad': "trace += 'R'"}, 'emptyπCRI'), ({}, 'emptyπCI')]:
            client.send('Page.reload', options, session=page)
            if text(client, page, 'trace') != expected:
                raise ValueError(f'expected reload trace {expected!r}')
        print('immediate, document-start, removed and one-reload scripts passed', flush=True)


def turns(client: capture.Cdp) -> None:
    with application(ANSWER) as (url, requests, _, _), capture.visit(client, url) as page:
        if requests.get(timeout=5)[0] != '/menu':
            raise ValueError('expected a single menu navigation')
        before = screenshot(client, page)
        source = """let order = [];
            clearTimeout(setTimeout(() => order.push('cancelled'), 0));
            cancelAnimationFrame(requestAnimationFrame(() => order.push('cancelled')));
            async function task() { order.push(await Promise.resolve('promise')); }
            task();
            setTimeout(() => {
                order.push('timer');
                requestAnimationFrame(stamp => {
                    if (Number.isFinite(stamp)) order.push('frame');
                    queueMicrotask(() => {
                        item.textContent = 'Done';
                        item.className = 'served';
                        order.push('paint');
                    });
                });
            }, 10);
            document.visibilityState + '|' + order.length"""
        if text(client, page, source) != 'visible|0':
            raise ValueError('expected a visible page and deferred callbacks')
        end = time.monotonic() + 5
        while 'paint' not in (status := text(client, page, "order.join('|')")) and time.monotonic() < end:
            time.sleep(.02)
        if status != 'promise|timer|frame|paint' or text(client, page, 'item.textContent') != 'Done':
            raise ValueError(f'unexpected callback order or DOM after rendering {status!r}')
        if before == screenshot(client, page) or not requests.empty():
            raise ValueError('frame had no visible effect or made an unexpected request')
        print('page turns', status, flush=True)


def silent(client: capture.Cdp) -> None:
    with application(ANSWER) as (url, requests, release, _), capture.visit(client, url) as page:
        path, agent = requests.get(timeout=5)
        if path != '/menu' or not agent:
            raise ValueError('expected a menu navigation with a user agent')
        client.send('Network.enable', session=page)
        before = screenshot(client, page)
        source = """let order = [];
            const load = () => {
                const request = new XMLHttpRequest();
                request.open('GET', '/next');
                request.onload = () => {
                    order.push(request.status);
                    setTimeout(() => requestAnimationFrame(() => {
                        item.className = 'served';
                        item.textContent = request.responseText;
                        queueMicrotask(() => {
                            order.push('paint');
                            const stock = new XMLHttpRequest();
                            stock.open('GET', '/stock?item=coffee');
                            stock.onload = () => order.push(stock.status, stock.responseText);
                            stock.send();
                        });
                    }), 40);
                };
                request.send();
            };
            clearTimeout(setTimeout(() => order.push('canceled'), 20));
            cancelAnimationFrame(requestAnimationFrame(() => order.push('canceled')));
            Promise.resolve().then(() => order.push('promise'));
            setTimeout(() => {
                order.push('timer');
                requestAnimationFrame(() => { order.push('frame'); load(); });
            }, 90);
            'scheduled'"""
        if text(client, page, source) != 'scheduled':
            raise ValueError('could not start callbacks')
        for expected in ('/next', '/stock?item=coffee'):
            if requests.get(timeout=5) != (expected, agent):
                raise ValueError(f'unexpected request or identity for {expected}')
            release.set()
            sent = client.wait_event('Network.requestWillBeSent', session=page, timeout=5)
            done = client.wait_event('Network.loadingFinished', session=page, timeout=5)
            if (not sent.get('requestId') or sent['requestId'] != done.get('requestId') or sent.get('type') != 'XHR'
                    or sent.get('request', {}).get('url') != url.removesuffix('/menu') + expected):
                raise ValueError(f'unexpected XHR events {sent!r} {done!r}')
        status = text(client, page, "order.join('|') + '|' + item.textContent")
        if status != f'promise|timer|frame|200|paint|200|reserved|{ANSWER}' or screenshot(client, page) == before:
            raise ValueError(f'unexpected autonomous callback result {status!r}')
        if not requests.empty():
            raise ValueError('unexpected additional request')
        print('unprompted requests', status, flush=True)


def silent_abort(client: capture.Cdp) -> None:
    with application(ANSWER) as (url, requests, release, delivered), capture.visit(client, url) as page:
        if requests.get(timeout=5)[0] != '/menu':
            raise ValueError('expected a menu navigation')
        client.send('Network.enable', session=page)
        source = """const blocked = new XMLHttpRequest();
            blocked.open('GET', '/next');
            let resumed;
            blocked.onabort = () => {
                item.textContent = 'aborted';
                setTimeout(() => {
                    const next = new XMLHttpRequest();
                    next.open('GET', '/stock?item=coffee');
                    next.onload = () => {
                        resumed = next.status + ':' + next.responseText;
                        fetch('/callback');
                    };
                    next.send();
                }, 60);
            };
            blocked.send(); 'waiting'"""
        if text(client, page, source) != 'waiting' or requests.get(timeout=5)[0] != '/next':
            raise ValueError('expected a pending request')
        sent = client.wait_event('Network.requestWillBeSent', session=page, timeout=5)
        if text(client, page, "setTimeout(() => blocked.abort(), 60); item.textContent") != 'Order tea':
            raise ValueError('request aborted before its timer')
        failure = client.wait_event('Network.loadingFailed', session=page, timeout=5)
        if (not sent.get('requestId') or failure.get('requestId') != sent['requestId']
                or failure.get('canceled') is not True or failure.get('errorText') != 'net::ERR_ABORTED'):
            raise ValueError(f'timed abort failed {failure!r}')
        release.set()
        if not delivered.wait(timeout=5) or requests.get(timeout=5)[0] != '/stock?item=coffee':
            raise ValueError('expected another request after timed abort')
        retry = client.wait_event('Network.requestWillBeSent', session=page, timeout=5)
        done = client.wait_event('Network.loadingFinished', session=page, timeout=5)
        if (not retry.get('requestId') or retry['requestId'] == sent['requestId']
                or done.get('requestId') != retry['requestId']):
            raise ValueError(f'invalid transfer after abort {retry!r} {done!r}')
        if requests.get(timeout=5)[0] != '/callback':
            raise ValueError('expected the replacement XHR callback')
        observed = text(client, page, "item.textContent + '|' + resumed")
        if observed != 'aborted|200:reserved':
            raise ValueError(f'late response survived or next request failed {observed!r}')
        if client.send('Network.getCookies', {'urls': [url]}, session=page).get('cookies') != []:
            raise ValueError('aborted request set a cookie')
        print('timed abort discarded its late cookie and released the slot for a new GET', flush=True)


def abort_with_replacement(client: capture.Cdp) -> None:
    with application(ANSWER) as (url, requests, release, delivered), capture.visit(client, url) as page:
        if requests.get(timeout=5)[0] != '/menu':
            raise ValueError('expected a menu navigation')
        client.send('Network.enable', session=page)
        observed = text(client, page, """
            let request = new XMLHttpRequest();
            request.open('GET', '/next');
            request.onabort = () => fetch('/after-abort');
            request.send();
            'started'
        """)
        if observed != 'started' or requests.get(timeout=5)[0] != '/next':
            raise ValueError('missing first transfer')
        sent = client.wait_event('Network.requestWillBeSent', session=page, timeout=5)
        text(client, page, "setTimeout(() => request.abort(), 60); 'scheduled'")
        if requests.get(timeout=5)[0] != '/after-abort':
            raise ValueError('missing replacement in abort callback')
        if not delivered.wait(timeout=5):
            raise ValueError('server did not finish the canceled request')
        done = client.wait_event('Network.loadingFinished', session=page, timeout=5)
        cookies = client.send('Network.getCookies', {'urls': [url]}, session=page).get('cookies')
        if cookies != [] or done.get('requestId') == sent['requestId']:
            raise ValueError(f'browser accepted the aborted transfer {cookies!r} {done!r}')
        order = [event['method'] for event in client.events if event.get('sessionId') == page
                 and event.get('method') in ('Network.loadingFailed', 'Network.requestWillBeSent')]
        if order != ['Network.loadingFailed', 'Network.requestWillBeSent']:
            raise ValueError(f'expected cancellation before replacement, got {order}')
        failed = client.wait_event('Network.loadingFailed', session=page, timeout=5)
        retry = client.wait_event('Network.requestWillBeSent', session=page, timeout=5)
        if (failed.get('requestId') != sent['requestId'] or failed.get('canceled') is not True
                or done.get('requestId') != retry['requestId'] or retry['requestId'] == sent['requestId']):
            raise ValueError(f'wrong transfer after abort {failed!r} {retry!r} {done!r}')
        print('abort callback started a replacement without committing the old response', flush=True)


def click(client: capture.Cdp, page: str, x: float, y: float) -> None:
    for event in ['mouseMoved', 'mousePressed', 'mouseReleased']:
        params = {'type': event, 'x': x, 'y': y}
        if event != 'mouseMoved':
            params.update(button='left', clickCount=1)
        client.send('Input.dispatchMouseEvent', params, session=page)


class TodoState(StrEnum):
    EMPTY = 'empty'
    PENDING = 'pending'
    COMPLETE = 'complete'


class TodoObservation(NamedTuple):
    status: TodoState | None
    count: int
    errors: tuple[str, ...]


def todo_observation(reply: str) -> TodoObservation:
    match json.loads(reply):
        case {'status': status, 'count': count, 'errors': list(errors)} if (
                (status is None or isinstance(status, str))
                and type(count) is int and count >= 0 and all(isinstance(message, str) for message in errors)):
            return TodoObservation(None if status is None else TodoState(status), count, tuple(errors))
        case _:
            raise ValueError(f'invalid TodoMVC observation {reply!r}')


def loupe_reader(client: capture.Cdp, source: Path) -> None:
    files = loupe.assets(source)
    with application('', assets=files) as (url, requests, _, _):
        with capture.visit(client, url.removesuffix('/menu') + '/loupe') as session:
            deadline = time.monotonic() + 15
            while (result := text(client, session, 'window.outcome')) == 'pending':
                if time.monotonic() >= deadline:
                    raise ValueError('Loupe did not finish loading the Wasm module')
                time.sleep(0.05)
            if json.loads(result) != loupe.EXPECTED:
                raise ValueError(f'Loupe extraction mismatch: {result[:1024]}')
            fetched = []
            while not requests.empty():
                path, _ = requests.get_nowait()
                if path in files:
                    fetched.append(path)
            if fetched != ['/loupe', loupe.JS, loupe.WASM]:
                raise ValueError(f'unexpected Loupe requests: {fetched}')
            print('Loupe fetched JS and Wasm, matched all extractors, metadata, article HTML and Markdown')


def todo_applications(
    client: capture.Cdp, source: Path, desktop: tuple[Path, Path] | None = None,
) -> dict[str, tuple[str, str, str]]:
    frames = {}
    runtime = desktop[0] if desktop else None
    with tempfile.TemporaryDirectory() as directory:
        tree = Path(directory)
        todos.stage(source, tree)
        with capture.serve(tree) as root:
            for name in todos.APPLICATIONS:
                with capture.visit(client, f'{root}/{name}.html') as page:
                    def wait_for(expected: TodoState) -> None:
                        deadline = time.monotonic() + 4
                        while True:
                            state = todo_observation(text(client, page, """(() => {
                                const rows = document.querySelectorAll('.todo-list li');
                                const ready = !!document.querySelector('.new-todo');
                                let status = null;
                                if (ready && rows.length === 0) status = 'empty';
                                if (ready && rows.length === 1 && rows[0].textContent.includes('Buy tea')) {
                                    if (!rows[0].classList.contains('completed')) status = 'pending';
                                    else if (window.trustedToggle) status = 'complete';
                                }
                                return JSON.stringify({status, errors: window.errors, count: rows.length});
                            })()"""))
                            if state.errors:
                                raise ValueError(f'{name} script errors {state.errors!r}')
                            if state.status is expected:
                                break
                            if time.monotonic() >= deadline:
                                raise ValueError(f'{name} expected {expected}, saw {state!r}')
                            time.sleep(0.02)

                    def point_click(x: float, y: float) -> None:
                        if runtime is None:
                            click(client, page, x, y)
                        else:
                            peer_click(runtime, int(x), int(y))

                    def press(selector: str) -> None:
                        center = text(client, page, f"""(() => {{
                            const rect = document.querySelector({json.dumps(selector)}).getBoundingClientRect();
                            return JSON.stringify([rect.x+rect.width/2,rect.y+rect.height/2]);
                        }})()""")
                        point = json.loads(center)
                        if (not isinstance(point, list) or len(point) != 2
                                or not all(type(p) in (int, float) and math.isfinite(p) for p in point)):
                            raise ValueError(f'{name} invalid center for {selector}: {point!r}')
                        point_click(*point)

                    def visible_frame() -> str:
                        png = screenshot_png(client, page)
                        if desktop:
                            presented_png(desktop[1], png)
                        return hashlib.sha256(png).hexdigest()

                    wait_for(TodoState.EMPTY)
                    before = visible_frame()
                    press('.new-todo')
                    if runtime is None:
                        client.send('Input.insertText', {'text': 'Buy tea'}, session=page)
                        send_key(client, page, KeyPhase.DOWN, 'Enter', 'Enter', 13, '\r')
                        send_key(client, page, KeyPhase.UP, 'Enter', 'Enter', 13)
                    else:
                        # Linux evdev codes for Shift+B, u, y, space, t, e, a and Return.
                        peer_command(runtime, struct.pack('<BH', 5, 42))
                        peer_key(runtime, 48)
                        peer_command(runtime, struct.pack('<BH', 6, 42))
                        for code in (22, 21, 57, 20, 18, 30, 28):
                            peer_key(runtime, code)
                    point_click(10, 10)
                    wait_for(TodoState.PENDING)
                    if text(client, page, 'String(window.trustedEdit && window.trustedEnter)') != 'true':
                        raise ValueError(f'{name} missed trusted input or Enter')
                    pending = visible_frame()
                    press('.todo-list input.toggle')
                    wait_for(TodoState.COMPLETE)
                    complete = visible_frame()
                    if len({before, pending, complete}) != 3:
                        raise ValueError(f'{name} had identical frames for distinct states')
                    press('button.clear-completed')
                    wait_for(TodoState.EMPTY)
                    if text(client, page, 'String(window.trustedClear)') != 'true':
                        raise ValueError(f'{name} cleared without a trusted click')
                    frames[name] = (before, pending, complete)
                    print(name, 'submitted, toggled and cleared', before, pending, complete, flush=True)
    return frames


class Window(NamedTuple):
    binary: Path
    tools: Path


Native = Path | Window


def orders(browser: Native) -> None:
    expected = 'Jasmine tea · $3 · 16:30'
    probe = "document.getElementById('summary').textContent"
    paths = {'/api/promotions', '/api/items/tea', '/api/prices?currency=USD', '/api/availability/tea'}
    with tempfile.TemporaryDirectory() as directory, application(ANSWER) as (menu, requests, release, delivered):
        root = menu.removesuffix('/menu')
        url = root + '/order'
        profile = Path(directory)
        with connected(browser, profile) as client, capture.visit(client, url) as page:
            if requests.get(timeout=5)[0] != '/order' or text(client, page, probe) != 'No saved order':
                raise ValueError('expected a fresh order')
            before = screenshot(client, page)
            text(client, page, """
                new MutationObserver((changes, observer) => {
                    if (summary.className !== 'ready') return;
                    observer.disconnect();
                    fetch('/callback');
                }).observe(summary, {attributes:true, attributeFilter:['class']});
                'watching'
            """)
            client.send('Network.enable', session=page)
            click(client, page, 41, 38)
            received = {requests.get(timeout=5)[0] for _ in paths}
            if received != paths:
                raise ValueError(f'expected four pending requests, got {received!r}')
            sent = {}
            for _ in paths:
                event = client.wait_event('Network.requestWillBeSent', session=page, timeout=5)
                sent[event['request']['url']] = event['requestId']
            if set(sent) != {root + path for path in paths} or len(set(sent.values())) != 4:
                raise ValueError(f'expected four distinct transfers {sent!r}')
            failure = client.wait_event('Network.loadingFailed', session=page, timeout=5)
            if failure.get('requestId') != sent[root + '/api/promotions'] or failure.get('canceled') is not True:
                raise ValueError(f'wrong cancellation {failure!r}')
            release.set()
            if not delivered.wait(timeout=5) or requests.get(timeout=5)[0] != '/api/pickup?item=tea':
                raise ValueError('expected a follow-up query with the loaded product')
            pickup = client.wait_event('Network.requestWillBeSent', session=page, timeout=5)
            if pickup['requestId'] in sent.values() or pickup['request']['url'] != root + '/api/pickup?item=tea':
                raise ValueError(f'unexpected pickup transfer {pickup!r}')
            completed = {client.wait_event('Network.loadingFinished', session=page, timeout=5)['requestId'] for _ in paths}
            if completed != {pickup['requestId']} | {v for k, v in sent.items() if k != root + '/api/promotions'}:
                raise ValueError(f'wrong completed transfers {completed!r}')
            if requests.get(timeout=5)[0] != '/callback':
                raise ValueError('expected the order observer after rendering the receipt')
            observed = text(client, page, probe)
            after = screenshot(client, page)
            if observed != expected or before == after:
                raise ValueError(f'wrong receipt {observed!r} or unchanged pixels')
            if client.send('Network.getCookies', {'urls': [url]}, session=page).get('cookies') != []:
                raise ValueError('canceled promotion set a cookie')
        with connected(browser, profile) as client, capture.visit(client, url) as page:
            if (text(client, page, probe) != expected or screenshot(client, page) != after
                    or requests.get(timeout=5)[0] != '/order' or not requests.empty()):
                raise ValueError('saved receipt or its pixels changed across restart')
        print('saved order', expected, before, after, flush=True)


def wasm_navigation(client: capture.Cdp) -> None:
    assets = {
        '/menu': ('text/html', b'<!doctype html><link rel=icon href=data:,><title>Old</title>'),
        '/fresh': ('text/html', b'<!doctype html><link rel=icon href=data:,><title>Fresh</title>'),
        '/module.wasm': ('application/wasm', wasm_page.MODULE),
        '/wrong-type': ('application/octet-stream', wasm_page.MODULE),
    }
    with application(wasm_page.MODULE, assets=assets) as (url, requests, release, delivered):
        with capture.visit(client, url) as page:
            def check(path: str, title: str) -> None:
                if text(client, page, 'document.title') != title:
                    raise ValueError(f'expected {title} document')
                actual = client.evaluate(page, wasm_page.CHECK, timeout=6)
                expected = f'{len(title)}|' * 4 + 'CompileError|LinkError|TypeError|'
                if actual != expected:
                    raise ValueError(f'wrong Wasm results in {title}: {actual!r}')
                expect_paths(requests, path, '/module.wasm', '/module.wasm', '/wrong-type')

            check('/menu', 'Old')
            text(client, page, wasm_page.PENDING + "; 'pending'")
            expect_paths(requests, '/next')
            client.events.clear()
            text(client, page, "location.replace('/fresh'); 'replacing'")
            client.wait_event('Page.loadEventFired', session=page, timeout=6)
            if delivered.is_set() or text(client, page, 'document.title') != 'Fresh':
                raise ValueError('replacement must precede the Wasm response')
            release.set()
            if not delivered.wait(timeout=5):
                raise TimeoutError('missing stale response')
            check('/fresh', 'Fresh')
            if client.evaluate(page, wasm_page.PENDING, timeout=6) != 'compiled':
                raise ValueError('live Wasm response failed')
            expect_paths(requests, '/next', '/callback')
            if text(client, page, "sessionStorage.getItem('late')") != 'Fresh' or not requests.empty():
                raise ValueError('wrong Wasm completion after navigation')
    print('Wasm imports, streaming and document replacement checked', flush=True)


def unicode_integration(client: capture.Cdp) -> None:
    with application(ANSWER) as (url, requests, _, _), capture.visit(client, url) as page:
        if requests.get(timeout=5)[0] != '/menu':
            raise ValueError('expected a single menu navigation')
        result = client.evaluate(page, r"""(() => {
            const hosts = [
                ['Faß.Example.', 'xn--fa-hia.example.'], ['bu\u0308cher.example', 'xn--bcher-kva.example'],
                ['bücher.example', 'xn--bcher-kva.example'], ['☕.example', 'xn--53h.example'],
                ['a。例', 'a.xn--fsq'], ['中文.中国', 'xn--fiq228c.xn--fiqs8s'],
                ['مثال.إختبار', 'xn--mgbh0fb.xn--kgbechtv'], ['μαΐου.gr', 'xn--owa9d6ao4a.gr'],
                ['_srv.例', '_srv.xn--fsq'], ['XN--XN---EPA', 'xn--xn---epa'], ['xn--xn---epa.例', null],
                ['-.例', '-.xn--fsq'], ['a..例', 'a..xn--fsq'], ['a\u200db.例', null], ['a\u200cb.例', null],
                ['ＡＢＣ．example', 'abc.example'], ['a\0.例', null], ['a b.例', null],
                ['%C3%A9.example', 'xn--9ca.example'], ['xn--bcher-kva.example', 'xn--bcher-kva.example'],
                ['ß'.repeat(64) + '.example', 'xn--zc' + 'a'.repeat(64) + '.example'],
                ['a'.repeat(256) + '.例', 'a'.repeat(256) + '.xn--fsq'], ['例.אa', null],
                ['a--b.例', 'a--b.xn--fsq'], ['ab--é.test', 'xn--ab---epa.test'], ['مثال.test', 'xn--mgbh0fb.test']
            ];
            for (const [i, [name, expected]] of hosts.entries()) {
                let hostname = null;
                try {
                    hostname = new URL('https://' + name + '/').hostname;
                } catch (e) {
                    if (!(e instanceof TypeError)) throw e;
                }
                if (hostname !== expected) return {host: i, hostname, expected};
            }

            function measure(transform, source) {
                const element = document.createElement('span');
                element.style.cssText = 'display:inline-block;font:21px sans-serif;white-space:pre';
                element.style.textTransform = transform;
                element.textContent = source;
                document.body.appendChild(element);
                const range = document.createRange();
                range.selectNodeContents(element);
                const result = [element.innerText, element.offsetWidth, element.offsetHeight,
                    range.getBoundingClientRect().width];
                if (getComputedStyle(element).textTransform !== transform || element.textContent !== source)
                    throw new Error('unexpected style or source mutation');
                element.remove();
                return result;
            }
            const widths = [
                ['ABC 23!', 'ＡＢＣ　２３！'], ['ｶﾞ', 'ガ'], ['ｶﾞaﾊﾟ', 'ガａパ'], ['AｳﾞZ', 'ＡヴＺ'],
                ['¢£¬¯¦¥₩', '￠￡￢￣￤￥￦'], ['ｶﾞﾟ', 'ガ\u309a'], ['ｶ\u0301ﾞ', 'カ\u0301\u3099'],
                ['Åßﬀ①', 'Åßﬀ①'], ['a🙂z', 'ａ🙂ｚ'], ['ｶﾞ\0ﾊﾟ', 'ガ\0パ'], ['', ''],
                ['半角ｶﾅ', '半角カナ'], ['\uffa1\uffc2', '\u1100\u1161'], ['\ud800ｶﾞ\udc00', '\ud800ガ\udc00']
            ];
            for (const [i, [source, expected]] of widths.entries()) {
                const actual = measure('full-width', source);
                const reference = measure('none', expected);
                if (actual[0] !== expected || !reference.every((value, j) => value === actual[j]))
                    return {fullWidth: i, actual, reference};
            }
            return {hosts: hosts.length, mappings: widths.length};
        })()""", timeout=6)
        if result != {'hosts': 26, 'mappings': 14}:
            raise ValueError(f'Unicode browser integration failed at {result}')
        print('checked', result)


def unicode_bidi(client: capture.Cdp) -> None:
    with application(ANSWER) as (url, requests, _, _), capture.visit(client, url) as page:
        if requests.get(timeout=5)[0] != '/menu':
            raise ValueError('expected a single menu navigation')
        result = client.evaluate(page, r"""(() => {
            const samples = [
                ['abcd', [0, 1, 2, 3]],
                ['a\u05d0\u05d1bc', [0, 2, 1, 3, 4]],
                ['a\u0628\u062a \u0661\u0662', [0, 4, 5, 3, 2, 1]],
                ['a\ud83b\ude00\u05d0b', [0, 3, 1, 4]],
                ['\u05d0\ud800\u05d1', [0, 1, 2], [2, 1, 0]],
                ['a\u05d0\u05d1 \u2066abc\u2069 \u05d2', [0, 10, 9, 5, 6, 7, 3, 2, 1]],
                // Unicode 17 BidiCharacterTest.txt line 61, excluding the nonprinting controls.
                ['\u202ea\u202ab\u202c\u2066c\u2069\u202ad\u202ce\u202c', [11, 9, 6, 3, 1]]
            ];
            let checked = 0;
            for (const mode of ['normal', 'plaintext']) {
                for (const [i, [text, normal, plaintext = normal]] of samples.entries()) {
                    const element = document.createElement('div');
                    element.style.cssText = 'white-space:pre;direction:ltr;font:24px monospace;unicode-bidi:' + mode;
                    element.textContent = text;
                    document.body.appendChild(element);
                    if (getComputedStyle(element).unicodeBidi !== mode || element.textContent !== text)
                        throw new Error('unexpected direction style or source mutation');
                    const positions = [];
                    for (let k = 0; k < text.length;) {
                        const end = k + (text.codePointAt(k) > 0xffff ? 2 : 1);
                        if (!/[\u202a-\u202e\u2066-\u2069]/.test(text[k])) {
                            const range = document.createRange();
                            range.setStart(element.firstChild, k);
                            range.setEnd(element.firstChild, end);
                            const {left, right} = range.getBoundingClientRect();
                            if (!(right > left && Number.isFinite(right) && Number.isFinite(left)))
                                throw new Error('missing text geometry');
                            positions.push({k, left, right});
                        }
                        k = end;
                    }
                    element.remove();
                    positions.sort((a, b) => a.left - b.left);
                    const expected = mode === 'normal' ? normal : plaintext;
                    if (positions.length !== expected.length || positions.some(({k, left}, j) =>
                        k !== expected[j] || (j > 0 && positions[j - 1].right > left)))
                        return {mode, sample: i, actual: positions.map(p => p.k), expected};
                    ++checked;
                }
            }
            return checked;
        })()""", timeout=6)
        if result != 14:
            raise ValueError(f'Unicode bidi geometry failed at {result}')
        print('checked 14 bidi layouts')


def unicode_quotes(client: capture.Cdp) -> None:
    pairs = {
        'en': '“”‘’', 'de': '„“‚‘', 'fr': '«»«»', 'fr-CA': '«»”“', 'ja': '「」『』', 'zh-HK': '「」『』',
        'kk-CN': '»«›‹', 'pt-FR': '«»“”', 'ar': '”“’‘', 'sh': '„”’’', 'az-Arab': '“”‘’', 'ky-TR': '«»„“',
        'uz-AF': '“”‘’', 'qaa': '“”‘’', 'he': '””’’', 'ug': '»«›‹',
    }
    header = """<!doctype html><meta charset=utf-8><title>Quotes</title>
        <style>body{margin:0;background:white;color:black;font:30px/36px serif}
        div{display:inline-block;width:220px}q::before{content:open-quote}q::after{content:close-quote}</style>"""
    assets = {}
    for path in ('/auto', '/explicit', '/changed'):
        rows = []
        for language, marks in pairs.items():
            if path == '/changed' and language == 'en':
                marks = '“”‘!'
            quotes = 'auto' if path == '/auto' else ' '.join(f'"{mark}"' for mark in marks)
            rows.append(f"<div lang='{language}' style='quotes: {quotes}'><q>A<q>B</q>C</q></div>")
        assets[path] = ('text/html', (header + ''.join(rows)).encode())

    images = {}
    with application(ANSWER, assets=assets) as (url, _, _, _):
        for path in assets:
            with capture.visit(client, url.removesuffix('/menu') + path) as page:
                count = text(client, page, """String([...document.querySelectorAll('q')].filter(q => {
                    const r = q.getBoundingClientRect();
                    return r.width > 0 && r.height > 0 && r.left >= 0 && r.top >= 0 &&
                        r.bottom <= innerHeight && r.right <= innerWidth;
                }).length)""")
                if count != str(2 * len(pairs)):
                    raise ValueError(f'{path} rendered {count} visible quotes')
                images[path] = screenshot(client, page)
    if images['/auto'] != images['/explicit'] or images['/auto'] == images['/changed']:
        raise ValueError(f'unexpected automatic quotation marks {images}')


def runtime(client: capture.Cdp) -> None:
    with application(ANSWER) as (url, requests, _, _), capture.visit(client, url) as page:
        if requests.get(timeout=5)[0] != '/menu':
            raise ValueError('expected a single menu navigation')
        result = text(client, page, """(() => {
            const child = document.implementation.createHTMLDocument('child');
            const samples = Array.from({length: 8}, () => Math.random());
            const valid = samples.every(x => 0 <= x && x < 1) && new Set(samples).size > 1;
            const bytes = new Uint8Array([0,97,115,109,1,0,0,0,1,5,1,96,0,1,127,3,2,1,0,
                7,5,1,1,102,0,0,10,6,1,4,0,65,42,11]);
            const module = new WebAssembly.Module(bytes);
            const instance = new WebAssembly.Instance(module);
            let sum = 0;
            for (let i = 0; i < 1000; ++i) sum += instance.exports.f();
            return [child.title, document.title, valid, WebAssembly.validate(bytes),
                WebAssembly.validate(bytes.subarray(0, bytes.length - 1)), sum].join('|');
        })()""")
        if result != 'child|Order|true|true|false|42000' or not requests.empty():
            raise ValueError(f'unexpected detached document, random values or Wasm result {result!r}')
        print('script and module', result, flush=True)
        extent = text(client, page, VIEW_EXTENTS.read_text(encoding='utf-8'))
        if extent != 'view extents checked':
            raise ValueError(f'wrong DataView result {extent!r}')
        print(extent, flush=True)
        arrays = text(client, page, LARGE_ARRAYS.read_text(encoding='utf-8'))
        if arrays != 'large arrays checked':
            raise ValueError(f'wrong large array result {arrays!r}')
        print(arrays, flush=True)
        norm = text(client, page, HYPOT.read_text(encoding='utf-8'))
        if norm != 'hypot checked':
            raise ValueError(f'wrong hypot result {norm!r}')
        print(norm, flush=True)
        entropy = text(client, page, """(() => {
            const buffer = new Uint8Array(35).fill(91);
            const middle = buffer.subarray(1, 34);
            const same = crypto.getRandomValues(middle) === middle;
            const bounded = buffer[0] === 91 && buffer[34] === 91 && middle.some(byte => byte !== 91);
            let limit;
            try { crypto.getRandomValues(new Uint8Array(65537)); }
            catch (error) { limit = error.name; }
            const channel = new MessageChannel();
            channel.port1.close();
            channel.port2.close();
            return [same, bounded, limit].join('|');
        })()""")
        if entropy != 'true|true|QuotaExceededError':
            raise ValueError(f'unexpected page random result {entropy!r}')
        print('random span, size bound and message channel checked', flush=True)
        generated = client.evaluate(page, """(async () => {
            const {subtle} = crypto;
            const message = new Uint8Array([4, 18, 32]);
            const raw = async key => new Uint8Array(await subtle.exportKey('raw', key));
            const same = (a, b) => a.length === b.length && a.every((byte, i) => byte === b[i]);
            const checks = [];
            for (const [name, length] of [['Ed25519', 32], ['X25519', 32], ['Ed448', 57], ['X448', 56]]) {
                try {
                    const signing = name.startsWith('Ed');
                    const usages = signing ? ['sign', 'verify'] : ['deriveBits'];
                    const pair = () => subtle.generateKey(name, false, usages);
                    const first = await pair();
                    const second = await pair();
                    const a = await raw(first.publicKey);
                    const b = await raw(second.publicKey);
                    if (a.length !== length || b.length !== length || same(a, b)) return name + ': public bytes';
                    for (const key of [first, second]) {
                        const derived = await subtle.getPublicKey(key.privateKey, signing ? ['verify'] : []);
                        if (!same(await raw(key.publicKey), await raw(derived))) return name + ': public key';
                    }
                    if (signing) {
                        const sig = await subtle.sign(name, first.privateKey, message);
                        if (!await subtle.verify(name, first.publicKey, sig, message) ||
                            await subtle.verify(name, second.publicKey, sig, message)) return name + ': verify';
                        if (name === 'Ed448') {
                            const max = {name, context: new Uint8Array(255)};
                            const signed = await subtle.sign(max, first.privateKey, message);
                            if (!await subtle.verify(max, first.publicKey, signed, message) ||
                                await subtle.verify(name, first.publicKey, signed, message)) return name + ': context';
                            const long = {name, context: new Uint8Array(256)};
                            for (const operation of [
                                () => subtle.sign(long, first.privateKey, message),
                                () => subtle.verify(long, first.publicKey, signed, message),
                            ]) {
                                try { await operation(); return name + ': accepted long context'; }
                                catch (error) { if (error.name !== 'OperationError') throw error; }
                            }
                        }
                    } else {
                        const derive = async (key, peer) => new Uint8Array(await subtle.deriveBits(
                            {name, public: peer.publicKey}, key.privateKey, length * 8));
                        const secret = await derive(first, second);
                        if (secret.length !== length || !same(secret, await derive(second, first)))
                            return name + ': agreement';
                    }
                    checks.push(name);
                } catch (error) {
                    checks.push(name + ': ' + error.name);
                }
            }
            return checks.join('|');
        })()""", timeout=6)
        if generated != 'Ed25519|X25519|Ed448|X448':
            raise ValueError(f'wrong WebCrypto key generation result {generated!r}')
        print('WebCrypto key generation checked', generated, flush=True)
        ocb = client.evaluate(page, """(async () => {
            const name = 'AES-OCB';
            const {subtle} = crypto;
            const data = new Uint8Array([0, 9, 18, 255]);
            let count = 0;
            for (const size of [16, 24, 32]) {
                const key = await subtle.importKey('raw-secret', new Uint8Array(size), name, false, ['encrypt', 'decrypt']);
                for (const length of [1, 5, 6, 12, 15]) {
                    for (const tagLength of [64, 96, 128]) {
                        const iv = new Uint8Array(length).fill(tagLength);
                        const params = {name, iv, tagLength, additionalData: data};
                        const bytes = new Uint8Array(await subtle.encrypt(params, key, data));
                        if (bytes.length !== data.length + tagLength / 8) return 'length';
                        const decoded = new Uint8Array(await subtle.decrypt(params, key, bytes));
                        if (decoded.length !== data.length || !decoded.every((byte, i) => byte === data[i])) return 'content';
                        bytes[bytes.length - 1] ^= 1;
                        try { await subtle.decrypt(params, key, bytes); return 'accepted changed tag'; }
                        catch (error) { if (error.name !== 'OperationError') throw error; }
                        ++count;
                    }
                }
            }
            return count;
        })().catch(error => error.name + " " + error.message)""", timeout=6)
        if ocb != 45:
            raise ValueError(f'wrong WebCrypto AES-OCB result {ocb!r}')
        print('WebCrypto AES-OCB checked', ocb, flush=True)
        generated = client.evaluate(page, """(async () => {
            const {subtle} = crypto;
            const same = (x, y) => {
                const a = new Uint8Array(x);
                const b = new Uint8Array(y);
                return a.length === b.length && a.every((byte, i) => byte === b[i]);
            };
            const checks = [];
            for (const name of ['ML-DSA-44', 'ML-DSA-65', 'ML-DSA-87', 'ML-KEM-512', 'ML-KEM-768', 'ML-KEM-1024',
                                'MLKEM768-P256', 'MLKEM768-X25519', 'MLKEM1024-P384']) {
                try {
                    const signing = name.startsWith('ML-DSA');
                    const usages = signing ? ['sign', 'verify'] : ['decapsulateBits', 'encapsulateBits'];
                    const pair = await subtle.generateKey(name, true, usages);
                    const seed = await subtle.exportKey('raw-seed', pair.privateKey);
                    if (seed.byteLength !== (name.startsWith('ML-KEM-') ? 64 : 32)) return name + ': seed';
                    const key = await subtle.importKey('raw-seed', seed, name, false, [usages[0]]);
                    const publicKey = await subtle.getPublicKey(key, [usages[1]]);
                    const raw = key => subtle.exportKey('raw-public', key);
                    if (!same(await raw(publicKey), await raw(pair.publicKey))) return name + ': public';
                    if (signing) {
                        const params = {name, context: new Uint8Array([2, 0, 4])};
                        const message = new Uint8Array([2, 1]);
                        const signature = await subtle.sign(params, key, message);
                        if (!await subtle.verify(params, pair.publicKey, signature, message) ||
                            await subtle.verify(name, pair.publicKey, signature, message)) return name + ': signature';
                    } else {
                        const {sharedKey, ciphertext} = await subtle.encapsulateBits(name, pair.publicKey);
                        if (sharedKey.byteLength !== 32 ||
                            !same(sharedKey, await subtle.decapsulateBits(name, key, ciphertext))) return name + ': secret';
                    }
                    checks.push(name);
                } catch (error) {
                    checks.push(name + ': ' + error.name);
                }
            }
            for (const namedCurve of ['P-256', 'P-384', 'P-521']) {
                try {
                    const params = {name: 'ECDSA', hash: 'SHA-256'};
                    const signer = await subtle.generateKey({name: 'ECDSA', namedCurve}, false, ['sign', 'verify']);
                    const message = new Uint8Array([2, 1]);
                    const signature = await subtle.sign(params, signer.privateKey, message);
                    if (!await subtle.verify(params, signer.publicKey, signature, message) ||
                        await subtle.verify(params, signer.publicKey, signature, message.slice(1))) return namedCurve + ': signature';
                    const generate = () => subtle.generateKey({name: 'ECDH', namedCurve}, false, ['deriveBits']);
                    const left = await generate(), right = await generate();
                    const agree = (a, b) => subtle.deriveBits({name: 'ECDH', public: b.publicKey}, a.privateKey, null);
                    const secret = await agree(left, right);
                    if (!secret.byteLength || !same(secret, await agree(right, left))) return namedCurve + ': secret';
                    checks.push(namedCurve);
                } catch (error) {
                    checks.push(namedCurve + ': ' + error.name);
                }
            }
            return checks.join('|');
        })()""", timeout=6)
        if generated != ('ML-DSA-44|ML-DSA-65|ML-DSA-87|ML-KEM-512|ML-KEM-768|ML-KEM-1024|'
                         'MLKEM768-P256|MLKEM768-X25519|MLKEM1024-P384|P-256|P-384|P-521'):
            raise ValueError(f'wrong WebCrypto ML or EC result {generated!r}')
        print('WebCrypto ML and EC operations checked', generated, flush=True)
        rsa = client.evaluate(page, """(async () => {
            const {subtle} = crypto;
            const message = new Uint8Array([5, 0, 8]);
            const pair = await subtle.generateKey({
                name: 'RSA-PSS', hash: 'SHA-256', modulusLength: 2048, publicExponent: new Uint8Array([1, 0, 1])
            }, true, ['sign', 'verify']);
            const pkcs8 = await subtle.exportKey('pkcs8', pair.privateKey);
            const spki = await subtle.exportKey('spki', pair.publicKey);
            for (const name of ['RSA-PSS', 'RSASSA-PKCS1-v1_5', 'RSA-OAEP']) {
                const cipher = name === 'RSA-OAEP';
                const algorithm = {name, hash: 'SHA-256'};
                const key = await subtle.importKey('pkcs8', pkcs8, algorithm, false, [cipher ? 'decrypt' : 'sign']);
                const peer = await subtle.importKey('spki', spki, algorithm, false, [cipher ? 'encrypt' : 'verify']);
                if (cipher) {
                    const options = {name, label: new Uint8Array([0, 255])};
                    const encrypted = await subtle.encrypt(options, peer, message);
                    const bytes = new Uint8Array(await subtle.decrypt(options, key, encrypted));
                    if (String(bytes) !== String(message)) return name;
                } else {
                    const options = {name, saltLength: 20};
                    const signature = await subtle.sign(options, key, message);
                    if (!await subtle.verify(options, peer, signature, message) ||
                        await subtle.verify(options, peer, signature, message.subarray(1))) return name;
                }
            }
            return 'ok';
        })()""", timeout=6)
        if rsa != 'ok':
            raise ValueError(f'wrong WebCrypto RSA result {rsa!r}')
        print('WebCrypto RSA key, signature and encryption checks passed', flush=True)


def check(client: capture.Cdp, answer: str, cancel: bool) -> None:
    with application(answer) as (url, requests, release, delivered), capture.visit(client, url) as page:
        agent = text(client, page, 'navigator.userAgent')
        if not agent or requests.get(timeout=5) != ('/menu', agent):
            raise ValueError('navigation and navigator user agents differ')
        if text(client, page, 'document.URL') != url or text(client, page, 'document.title') != 'Order':
            raise ValueError('wrong URL or title')
        if text(client, page, 'phase') != 'loadinginteractivecomplete':
            raise ValueError('wrong parser and lifecycle readiness')
        probe = "state + '|' + item.textContent + '|' + item.className"
        initial = text(client, page, probe)
        if initial != 'ready|Order tea|':
            raise ValueError(f'wrong initial script state {initial!r}')
        client.send('Network.enable', session=page)
        before = '' if cancel else screenshot(client, page)
        print('loaded', initial, before, flush=True)
        click(client, page, 41, 38)
        pending = text(client, page, probe)
        if pending != 'waiting|Order tea|' or requests.get(timeout=5) != ('/next', agent):
            raise ValueError(f'wrong pending request state {pending!r}')
        print('pending', pending, flush=True)
        if cancel:
            root = url.removesuffix('menu')
            replace(client, page, root, root)
            check_late_response(client, page, root, release, delivered)
            if requests.get(timeout=5) != ('/replacement', agent) or not requests.empty():
                raise ValueError('unexpected requests during replacement')
            print('canceled XHR and discarded late cookie', flush=True)
            return
        release.set()
        end = time.monotonic() + 5
        while (observed := text(client, page, probe)) == pending and time.monotonic() < end:
            time.sleep(.02)
        if observed != f'status 200 done|{answer}|served':
            raise ValueError(f'wrong completion {observed!r}')
        after = screenshot(client, page)
        if before == after or not requests.empty():
            raise ValueError('unchanged screenshot or unexpected request')
        cookies = client.send('Network.getCookies', {'urls': [url.removesuffix('menu') + 'next']}, session=page)
        match cookies.get('cookies'):
            case [{'name': 'late', 'value': 'one', 'httpOnly': True}]:
                pass
            case other:
                raise ValueError(f'expected the completion cookie, got {other!r}')
        print('completed', observed, after, flush=True)


def child_input(client: capture.Cdp) -> None:
    with editing(client) as page:
        state = text(client, page, """
            const frame = document.createElement('iframe');
            frame.style.cssText='position:absolute;left:47px;top:76px;border:3px solid;width:180px;height:76px';
            document.body.appendChild(frame);
            const child = frame.contentDocument;
            child.body.style.margin='0';
            child.body.innerHTML='<input id=inner style="width:140px;height:36px">';
            const input = child.getElementById('inner');
            window.events=[];
            document.onclick = () => events.push('parent');
            input.onclick = e => events.push([e.isTrusted,e.clientX,e.clientY].join(','));
            input.oninput = e => events.push(e.isTrusted);
            window.controls = {frame,child,input};
            String(child.activeElement===child.body && document.activeElement===field)
        """)
        if state != 'true':
            raise ValueError(f'unexpected initial focus: {state!r}')
        click(client, page, 69, 93)
        client.send('Input.insertText', {'text': 'π'}, session=page)
        send_key(client, page, KeyPhase.DOWN, ' ', 'Space', 32, ' ')
        send_key(client, page, KeyPhase.UP, ' ', 'Space', 32)
        actual = text(client, page, """[document.activeElement===controls.frame,
            controls.child.activeElement===controls.input, controls.input.value, field.value, ...events].join('|')""")
        if actual != 'true|true|π ||true,19,14|true|true':
            raise ValueError(f'child focus, coordinates or input: {actual!r}')
        text(client, page, "controls.frame.remove();'removed'")
        click(client, page, 69, 93)
        if text(client, page, "events.join('|')") != 'true,19,14|true|true|parent':
            raise ValueError('parent did not regain the child hit region after removal')
        print('child received a trusted click and text, parent regained hit region after removal', flush=True)


def child_form(client: capture.Cdp) -> None:
    destination = '/search?q=tea+%26+coffee&q.dir=ltr&tag=a%2Fb&tag=%CE%B2'
    assets = {
        '/form': ('text/html', """<!doctype html><meta charset=utf-8>
            <form action="/search?old=value" method=get target=results>
                <input name=q value="tea &amp; coffee" dirname="q.dir">
                <input name=tag value="a/b"><input name=tag value="β">
                <button type=submit>search</button>
            </form>
            <iframe name=other></iframe><iframe name=results></iframe>
            <script>document.querySelector('button').click()</script>""".encode()),
        destination: ('text/html', b'<!doctype html><title>results</title><body>found'),
    }
    with application('', assets=assets) as (url, requests, _, _):
        base = url.removesuffix('/menu')
        with capture.visit(client, base + '/form') as page:
            result = text(client, page, """[location.pathname, frames.length, frames[0].location.href,
                frames.results === frames[1], frames.results.location.href, frames.results.document.body.textContent,
                ...new URLSearchParams(frames.results.location.search).getAll('tag')].join('|')""")
            expected = f'/form|2|about:blank|true|{base}{destination}|found|a/b|β'
            if result != expected:
                raise ValueError(f'wrong submitted document {result!r}, expected {expected!r}')
        paths = []
        while not requests.empty():
            path, _ = requests.get_nowait()
            if path != '/favicon.ico':
                paths.append(path)
        if paths != ['/form', destination]:
            raise ValueError(f'unexpected requests for form submission {paths!r}')
        print('form submitted to the child with direction, repeated fields and UTF-8 encoding')


def child_tree(client: capture.Cdp) -> None:
    parent = b"""<!doctype html><title>root</title><body><iframe name="billing" src="/first?a"></iframe>
        <iframe srcdoc="<body>inline"></iframe><iframe name="spare"></iframe>
        <iframe id="used" src="/first?a"></iframe>"""
    assets = {'/tree': ('text/html', parent), '/first?a': ('text/html', b'<!doctype html><body>first')}
    with application('', assets=assets) as (url, _, _, _):
        base = url.removesuffix('/menu')
        with capture.visit(client, base + '/tree') as page:
            labels = text(client, page, "Array.from(frames, f => f.document.body.textContent).join('|')")
            if labels != 'first|inline||first':
                raise ValueError(f'wrong child contents {labels!r}')
            tree = client.send('Page.getFrameTree', session=page)['frameTree']
            root = tree['frame']
            children = tree.get('childFrames', [])
            if root['url'] != base + '/tree' or 'parentId' in root or len(children) != 4:
                raise ValueError(f'incomplete or invalid frame tree {tree!r}')
            frames = {root['id']}
            loaders = {root['loaderId']}
            expected = [('billing', base + '/first?a'), ('', 'about:srcdoc'),
                        ('spare', 'about:blank'), ('used', base + '/first?a')]
            for child, (name, address) in zip(children, expected, strict=True):
                frame = child['frame']
                fetched = address.startswith(base)
                if (frame['name'] != name or frame['url'] != address or frame['parentId'] != root['id']
                        or frame['securityOrigin'] != (base if fetched else '://')
                        or frame['securityOriginDetails']['isLocalhost'] is not fetched
                        or frame['secureContextType'] != 'SecureLocalhost' or frame['mimeType'] != 'text/html'
                        or not frame['id'] or not frame['loaderId'] or frame['id'] in frames
                        or frame['loaderId'] in loaders or child.get('childFrames')):
                    raise ValueError(f'unexpected local frame {frame!r}')
                frames.add(frame['id'])
                loaders.add(frame['loaderId'])
            for index in range(1, len(children) + 1):
                remaining = text(client, page, "document.querySelector('iframe').remove();String(frames.length)")
                tree = client.send('Page.getFrameTree', session=page)['frameTree']
                if (remaining != str(len(children) - index) or tree['frame'] != root
                        or tree.get('childFrames', []) != children[index:]):
                    raise ValueError(f'stale or changed survivors after removal {index}: {tree!r}')
            print('same URL, inline and blank siblings kept distinct frame and loader IDs through removal')


def child_missing(client: capture.Cdp) -> None:
    assets = {'/parent': ('text/html', b'<!doctype html><title>parent</title><iframe src="/absent?a"></iframe>')}
    with application('', assets=assets) as (url, _, _, _):
        base = url.removesuffix('/menu')
        with capture.visit(client, base + '/parent') as page:
            shown = text(client, page, """[document.title, frames[0].location.pathname + frames[0].location.search, frames[0].document.title,
                /Error code: 404/.test(frames[0].document.body.textContent)].join('|')""")
            if shown != 'parent|/absent?a|Error response|true':
                raise ValueError(f'missing child replaced its parent or hid the error page: {shown!r}')
            tree = client.send('Page.getFrameTree', session=page)['frameTree']
            if [child['frame']['url'] for child in tree.get('childFrames', [])] != [base + '/absent?a']:
                raise ValueError(f'missing child left the frame tree: {tree!r}')
        print('a child showed its HTTP 404 document and the parent stayed usable')


def script_link(client: capture.Cdp) -> None:
    assets = {'/links': ('text/html', b"""<!doctype html><title>links</title>
        <style>body{margin:0}a{display:block;width:200px;height:40px}</style>
        <a href="javascript:void(document.title+='+ran')">run</a>
        <a href="javascript:void(document.title+='+stopped')" onclick="event.preventDefault()">stop</a>""")}
    with application('', assets=assets) as (url, requests, _, _):
        base = url.removesuffix('/menu')
        with capture.visit(client, base + '/links') as page:
            before = text(client, page, 'String(history.length)')
            click(client, page, 20, 60)
            click(client, page, 20, 20)
            shown = text(client, page, "[document.title, location.pathname, history.length].join('|')")
            if shown != f'links+ran|/links|{before}':
                raise ValueError(f'javascript: link changed the page or did not run: {shown!r}')
            client.send('Page.captureScreenshot', session=page)
        paths = []
        while not requests.empty():
            path, _ = requests.get_nowait()
            if path != '/favicon.ico':
                paths.append(path)
        if paths != ['/links']:
            raise ValueError(f'javascript: link reached the network: {paths!r}')
        print('a clicked javascript: link ran once without a request or a history entry')


def child_network(client: capture.Cdp) -> None:
    bodies = {
        '/tree': b'<!doctype html><body><iframe src="/first"></iframe><iframe src="/second"></iframe>',
        '/first': b'<!doctype html><body>first child',
        '/second': b'<!doctype html><body>second child',
    }
    assets = {path: ('text/html', body) for path, body in bodies.items()}
    with application('', assets=assets) as (url, _, _, _), capture.visit(client, url) as page:
        client.send('Network.enable', session=page)
        base = url.removesuffix('/menu')
        reply = client.send('Page.navigate', {'url': base + '/tree'}, session=page)
        if reply.get('errorText') or not reply.get('loaderId'):
            raise capture.NavigationError(reply)
        deadline = time.monotonic() + 15
        while True:
            event = client.wait_event('Page.lifecycleEvent', session=page, timeout=deadline - time.monotonic())
            if event.get('loaderId') == reply['loaderId'] and event.get('name') == 'load':
                break
        labels = text(client, page, "Array.from(frames, frame => frame.document.body.textContent).join('|')")
        if labels != 'first child|second child':
            raise ValueError(f'unexpected frame contents {labels!r}')
        requests = {}
        responses = {}
        finished = []
        for event in client.events:
            if event.get('sessionId') != page:
                continue
            params = event.get('params', {})
            if event['method'] == 'Network.loadingFinished':
                finished.append(params['requestId'])
            if params.get('type') != 'Document':
                continue
            if event['method'] == 'Network.requestWillBeSent':
                url = params['request']['url']
                if url in requests or params['documentURL'] != url:
                    raise ValueError(f'invalid frame document request {params!r}')
                requests[url] = params
            if event['method'] == 'Network.responseReceived':
                url = params['response']['url']
                if url in responses or params['response']['status'] != 200:
                    raise ValueError(f'invalid frame response {params!r}')
                responses[url] = params
        urls = {base + path for path in bodies}
        if requests.keys() != urls or responses.keys() != urls:
            raise ValueError(f'expected three documents, got {requests.keys()=} {responses.keys()=}')
        frames = set()
        loaders = set()
        for path, body in bodies.items():
            request, response = requests[base + path], responses[base + path]
            frame, loader = request['frameId'], request['loaderId']
            if (not frame or not loader or frame in frames or loader in loaders or request['requestId'] != loader
                    or response['frameId'] != frame or response['loaderId'] != loader
                    or response['requestId'] != loader or finished.count(loader) != 1):
                raise ValueError(f'frame network identity {path}: {request!r} {response!r}')
            if path == '/tree' and (reply['frameId'], reply['loaderId']) != (frame, loader):
                raise ValueError(f'main navigation does not own its request: {reply!r}')
            frames.add(frame)
            loaders.add(loader)
            result = client.send('Network.getResponseBody', {'requestId': loader}, session=page)
            if result != {'body': body.decode(), 'base64Encoded': False}:
                raise ValueError(f'wrong frame response body for {path}: {result!r}')
        tree = client.send('Page.getFrameTree', session=page)['frameTree']
        reported = [tree['frame'], *(child['frame'] for child in tree.get('childFrames', []))]
        if [frame['url'] for frame in reported] != [base + path for path in bodies]:
            raise ValueError(f'wrong document order {tree!r}')
        for frame in reported:
            event = requests[frame['url']]
            if (frame['id'], frame['loaderId']) != (event['frameId'], event['loaderId']):
                raise ValueError(f'frame and network identities disagree: {frame!r} {event!r}')
        print('parent and both child documents retained distinct frames, loaders and bodies')


def child_budget(client: capture.Cdp, desktop: tuple[Path, Path] | None = None) -> None:
    with editing(client) as page:
        text(client, page, """
            window.position = 'position:absolute;left:0;top:0;border:0;';
            document.body.innerHTML =
                '<div style="' + position + 'width:256px;height:512px;background:red"></div>';
            'reference'
        """)
        reference = screenshot(client, page)
        count = text(client, page, """
            window.tile = (width, height) => {
                const frame = document.createElement('iframe');
                frame.style.cssText = position + 'width:' + width + 'px;height:' + height + 'px';
                document.body.append(frame);
                frame.contentDocument.body.style.cssText = 'margin:0;background:red';
                return frame;
            };
            document.body.replaceChildren();
            window.tiles = Array.from({length:16}, () => tile(256, 512));
            String(frames.length)
        """)
        if count != '16' or screenshot(client, page) != reference:
            raise ValueError(f'child surface at exact pixel and frame limits: {count=}')
        def refused_tree() -> None:
            try:
                client.send('Page.getFrameTree', session=page)
            except CdpError as error:
                if error.error != {'code': -32000, 'message': 'unsupported page feature'} or error.cleanup_failed:
                    raise
            else:
                raise ValueError('accepted an over-limit child inventory')

        label = 'π' * 120 + 'a'
        text(client, page, f"for (const tile of tiles) tile.contentWindow.name = '{label}'; 'named'")
        tree = client.send('Page.getFrameTree', session=page)['frameTree']
        children = tree['childFrames']
        if len(children) != 16 or any(child['frame']['name'] != label for child in children):
            raise ValueError('lost a child or truncated a name within the frame tree limits')
        text(client, page, "tiles.at(-1).contentWindow.name += 'b'; 'long'")
        refused_tree()
        text(client, page, f"tiles.at(-1).contentWindow.name = '{label}'; 'restored'")
        if client.send('Page.getFrameTree', session=page)['frameTree'] != tree:
            raise ValueError('frame identity changed after a refused name')
        if desktop:
            presented_png(desktop[1], screenshot_png(client, page))
            text(client, page, "window.hits = 0; document.onclick = () => hits++; 'watch'")
        text(client, page, "tiles[0].style.width = '257px'; 'excess pixels'")
        if desktop:
            runtime, output = desktop
            wait_color(output, bytes.fromhex('edf1f5ff'))
            peer_click(runtime, 500, 300)
        require_incomplete(client, page)
        text(client, page, "tiles[0].style.width = '256px'; 'restored'")
        if screenshot(client, page) != reference:
            raise ValueError('child surfaces failed to recover after pixel overflow')
        if desktop:
            presented_png(output, screenshot_png(client, page))
            if text(client, page, 'String(hits)') != '0':
                raise ValueError('unavailable page received a click')
            peer_click(runtime, 500, 300)
            end = time.monotonic() + 4
            while text(client, page, 'String(hits)') != '1':
                if time.monotonic() >= end:
                    raise ValueError('visible page did not receive the click')
                time.sleep(.025)
            print('Tinyland refused excess frame pixels, suppressed input and recovered', flush=True)
        text(client, page, """
            for (const frame of tiles) {
                frame.style.width = frame.style.height = '1px';
            }
            window.extra = tile(1, 1);
            'excess frames'
        """)
        require_incomplete(client, page)
        refused_tree()
        text(client, page, "extra.remove(); 'restored'")
        if client.send('Page.getFrameTree', session=page)['frameTree'] != tree:
            raise ValueError('frame identity changed after a refused child count')
        tiny = screenshot(client, page)
        if tiny == reference:
            raise ValueError('capture retained stale child surfaces after resize')
        for side in ('width', 'height'):
            text(client, page, f"tiles[0].style.{side} = '8192px'; 'maximum'")
            if screenshot(client, page) == tiny:
                raise ValueError(f'maximum child {side} did not paint')
            text(client, page, f"tiles[0].style.{side} = '8193px'; 'excess'")
            require_incomplete(client, page)
            text(client, page, f"tiles[0].style.{side} = '1px'; 'restored'")
            if screenshot(client, page) != tiny:
                raise ValueError(f'child surfaces failed to recover after {side} overflow')


def child_pixels(client: capture.Cdp) -> None:
    with editing(client) as page:
        state = text(client, page, """
            document.body.style.margin = '0';
            document.body.innerHTML =
                '<div id=clip style="margin:13px;width:74px;height:52px;overflow:hidden">' +
                '<iframe id=tile style="display:block;width:96px;height:64px;border:none;transform:translateX(12px)"></iframe></div>';
            window.embedded = tile;
            window.doc = embedded.contentDocument;
            doc.body.style.margin = '0';
            doc.body.style.background = 'red';
            [frames.length, embedded.contentWindow === frames[0], doc.URL,
              embedded.contentWindow.parent === window].join('|')
        """)
        if state != '1|true|about:blank|true':
            raise ValueError(f'blank child identity: {state}')
        red = screenshot(client, page)
        text(client, page, "doc.body.style.background = 'blue'; 'blue'")
        blue = screenshot(client, page)
        text(client, page, "embedded.style.width='28px'; 'narrow'")
        narrow = screenshot(client, page)
        removed = text(client, page, """
            window.style = embedded.style.cssText;
            embedded.remove();
            [frames.length, embedded.contentWindow === null, doc.body.style.background].join('|')
        """)
        if removed != '0|true|blue':
            raise ValueError(f'child teardown: {removed}')
        blank = screenshot(client, page)
        if len({red, blue, narrow, blank}) != 4:
            raise ValueError(f'child frame mismatch: {red=} {blue=} {narrow=} {blank=}')
        text(client, page, """
            const substitute = document.createElement('div');
            substitute.style.cssText = window.style;
            substitute.style.background = 'blue';
            clip.appendChild(substitute);
            window.box = substitute;
            'box'
        """)
        if screenshot(client, page) != narrow:
            raise ValueError('resized child did not match a clipped CSS box')
        text(client, page, "box.style.width='96px'; 'wide'")
        if screenshot(client, page) != blue:
            raise ValueError('changed child did not match a clipped CSS box')
        text(client, page, "box.style.background='red'; 'red'")
        if screenshot(client, page) != red:
            raise ValueError('initial child did not match a clipped CSS box')
        print('clipped about:blank frame matched reference boxes on change, resize and removal', flush=True)


def child_inline(client: capture.Cdp) -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        (root / 'leaf').mkdir()
        (root / 'leaf' / 'child.js').write_text(
            "window.childValue='local'; parent.trace.push('script');", encoding='utf-8')
        (root / 'leaf' / 'main.html').write_text("""<!doctype html><meta charset=utf-8>
            <script>window.trace=[]</script><body>
            <iframe id=plain hidden srcdoc='example'></iframe>
            <iframe id=code hidden srcdoc='<!doctype html><meta charset=utf-8><title>π</title>
                <body><script src=child.js></script>' onload="trace.push('load')"></iframe>""", encoding='utf-8')
        with capture.serve(root) as origin, capture.visit(client, origin + '/leaf/main.html') as page:
            result = text(client, page, """[frames.length,plain.contentDocument.body.textContent,
                code.contentDocument.title,code.contentDocument.URL,code.contentDocument.baseURI===location.href,
                code.contentWindow.origin===origin,code.contentWindow.childValue,typeof childValue,...trace].join('|')""")
            if result != '2|example|π|about:srcdoc|true|true|local|undefined|script|load':
                raise ValueError(f'unexpected inline child document, script order or origin: {result!r}')
            print('inline child inherited the parent origin and base with its own document and globals', flush=True)


def remote_input(client: capture.Cdp) -> None:
    child = b"""<!doctype html><style>body{margin:0}button{width:120px;height:64px}</style>
    <button>Order</button>
    <script>
      const send = e => parent.postMessage([e.type, e.isTrusted, e.target.localName, e.clientX, e.clientY,
                                              e.type === 'wheel' ? e.deltaY : e.button], '*');
      onclick = send;
      addEventListener('wheel', e => { e.preventDefault(); send(e); }, {passive:false});
      parent.postMessage('ready', '*');
    </script>"""
    with application('', assets={'/cart': ('text/html', child)}) as (remote, child_requests, _, _):
        origin = remote.removesuffix('/menu').replace('127.0.0.1', 'localhost')
        html = f"""<!doctype html><link rel=icon href=data:,><style>
            body {{ margin:0 }}
            #clip {{ position:absolute;left:35px;top:17px;width:113px;height:58px;overflow:hidden }}
            #cover {{ position:absolute;left:55px;top:32px;width:35px;height:24px;background:green }}
            iframe {{ display:block;width:120px;height:64px;border:2px solid black }}
        </style><script>
            const seen = [];
            onmessage = e => {{
                if (e.origin === '{origin}' && e.source === frames[0]) seen.push(e.data);
            }};
            onclick = e => seen.push([e.type, e.isTrusted, e.target.id]);
        </script>
        <div id=clip><iframe src="{origin}/cart"></iframe></div><div id=cover></div>"""
        with application('', assets={'/menu': ('text/html', html.encode())}) as (url, requests, _, _):
            with capture.visit(client, url) as page:
                expected: list[object] = []

                def observe(item: object) -> None:
                    expected.append(item)
                    end = time.monotonic() + 4
                    while (actual := json.loads(text(client, page, 'JSON.stringify(seen)'))) != expected:
                        if len(actual) >= len(expected) or time.monotonic() >= end:
                            raise ValueError(f'cross-site input: {actual!r}, expected {expected!r}')
                        time.sleep(.02)

                observe('ready')
                click(client, page, 64, 40)
                observe(['click', True, 'cover'])
                click(client, page, 150, 50)
                observe(['click', True, ''])
                click(client, page, 137, 61)
                observe(['click', True, 'button', 100, 42, 0])
                client.send('Input.dispatchMouseEvent', {
                    'type': 'mouseWheel', 'x': 137, 'y': 61, 'deltaX': 0, 'deltaY': 40,
                }, session=page)
                observe(['wheel', True, 'button', 100, 42, 40])
                text(client, page, "document.querySelector('iframe').remove(); 'removed'")
                click(client, page, 137, 61)
                observe(['click', True, 'clip'])
            expect_paths(requests, '/menu')
        expect_paths(child_requests, '/cart')
        print('trusted remote click and wheel, clipped and covered hits, frame removal', flush=True)


def pending_frame(client: capture.Cdp, desktop: tuple[Path, Path] | None = None) -> None:
    tile = b"""<!doctype html><body style="margin:0;background:#8020dc">
        <script>parent.postMessage('ready','*')</script>"""
    with application('', assets={'/delayed-frame': ('text/html', tile)}) as (remote, child, release, _):
        origin = remote.removesuffix('/menu').replace('127.0.0.1', 'localhost')
        page_html = b"""<!doctype html><link rel=icon href=data:,><body style="margin:0;background:#298441">
            <script>const loaded = new Promise(resolve => onmessage = e => {
                if (e.source === frames[0]) resolve(e.data)
            });</script>"""
        with application('', assets={'/hold': ('text/html', page_html)}) as (app, requests, _, _), \
                capture.visit(client, app.removesuffix('/menu') + '/hold') as page:
            if desktop:
                wait_color(desktop[1], bytes.fromhex('298441ff'))
            text(client, page, f"""
                const tile = document.createElement('iframe');
                tile.src = '{origin}/delayed-frame';
                tile.style = 'position:absolute;left:240px;top:370px;width:100px;height:50px;border:none';
                document.body.appendChild(tile); 'added'
            """)
            expect_paths(child, '/delayed-frame')
            try:
                if desktop:
                    wait_color(desktop[1], bytes.fromhex('ffffffff'))
                    peer_click(desktop[0], 256, 384)
                require_incomplete(client, page)
            finally:
                release.set()
            if client.evaluate(page, 'loaded', timeout=6) != 'ready':
                raise ValueError('remote frame did not finish')
            image = screenshot_png(client, page)
            if desktop:
                wait_color(desktop[1], bytes.fromhex('8020dcff'))
                presented_png(desktop[1], image)
            expect_paths(requests, '/hold')
            print('remote frame reserved its box, refused early capture and committed', flush=True)


def remote_paint(client: capture.Cdp) -> None:
    pending_frame(client)
    tile = """<style>
        body { margin:0 }
        .tile { position:relative;width:120px;height:64px;background:#2040c0 }
        .stripe { position:absolute;inset:0 41px 0 0;background:#c03010 }
    </style><div class="tile"><div class="stripe"></div></div>"""
    child = f"""<!doctype html>{tile}
        <script>parent.postMessage([innerWidth,innerHeight],'*')</script>"""
    with application('', assets={'/tile': ('text/html', child.encode())}) as (remote, child_requests, _, _):
        origin = remote.removesuffix('/menu').replace('127.0.0.1', 'localhost')
        body = """<!doctype html><link rel="icon" href="data:,"><style>
            body { margin:0;background:white }
            #clip { position:absolute;left:35px;top:17px;width:113px;height:58px;overflow:hidden }
            #cover { position:absolute;left:55px;top:32px;width:35px;height:24px;background:#10b020 }
            iframe { display:block;width:120px;height:64px;border:0 }
        </style>"""
        receive = f"""<script>
            window.size = new Promise(resolve => onmessage = e => {{
                if (e.origin === '{origin}' && e.source === frames[0]) resolve(e.data.join('x'));
            }});
        </script>"""
        pages = {
            '/reference': tile,
            '/empty': '',
            '/remote': receive + f'<iframe src="{origin}/tile"></iframe>',
        }
        assets = {
            name: ('text/html', (body + '<div id="clip">' + inner + '</div><div id="cover"></div>').encode())
            for name, inner in pages.items()
        }
        with application('', assets=assets) as (app, requests, _, _):
            base = app.removesuffix('/menu')
            with capture.visit(client, base + '/empty') as page:
                empty = screenshot(client, page)
            with capture.visit(client, base + '/reference') as page:
                reference = screenshot(client, page)
            if empty == reference:
                raise ValueError('the reference did not paint the tile')
            with capture.visit(client, base + '/remote') as page:
                size = client.evaluate(page, 'size', timeout=5)
                if size != '120x64':
                    raise ValueError(f'incorrect child viewport: {size!r}')
                deadline = time.monotonic() + 3
                while (actual := screenshot(client, page)) != reference:
                    if time.monotonic() > deadline:
                        raise ValueError(f'wrong clipped tile: {actual=} {reference=} {empty=}')
                if text(client, page, "document.querySelector('iframe').remove();'removed'") != 'removed':
                    raise ValueError('could not remove the child')
                deadline = time.monotonic() + 3
                while (actual := screenshot(client, page)) != empty:
                    if time.monotonic() > deadline:
                        raise ValueError(f'child still visible after removal: {actual=} {empty=}')
            expect_paths(requests, '/empty', '/reference', '/remote')
            expect_paths(child_requests, '/tile')
            print('remote child matched the clipped, occluded local tile', reference, flush=True)


def post(client: capture.Cdp) -> None:
    posts: SimpleQueue[tuple[str, dict[str, str], bytes]] = SimpleQueue()
    page = b'<!doctype html><meta charset=utf-8><title>Submit</title><link rel=icon href=data:,>'
    with application('', assets={'/menu': ('text/html', page)}, posts=posts) as (url, paths, _, _), \
            capture.visit(client, url) as session:
        started = text(client, session, """
            window.result = '';
            (async () => {
                const initial = await (await fetch('/order')).text();
                const again = await (await fetch('/order')).text();
                const order = await fetch('/order', {method:'POST',body:'tea=煎茶'});
                const count = await order.text();
                const status = await (await fetch('/order')).text();
                const payload = Uint8Array.from({length:150000}, (_,i) => i % 256);
                const file = await fetch('/upload', {method:'POST',body:new Blob([payload])});
                const receipt = await fetch('/receipt', {method:'POST',body:'item=tea'});
                const submission = await fetch('/submit', {method:'POST',
                    body:new URLSearchParams({order:'tea-17', initial:'j'})});
                const empty = await fetch('/empty', {method:'POST'});
                return [initial, again, order.status, count, status, await file.text(), await receipt.text(),
                        submission.redirected, await submission.text(), await empty.text()].join('|');
            })().then(v=>window.result=v, e=>window.result=String(e)); 'started'
        """)
        if started != 'started':
            raise ValueError(started)
        limit = time.monotonic() + 15
        while not (result := text(client, session, 'window.result')):
            if time.monotonic() > limit:
                raise TimeoutError('POST sequence did not settle')
            time.sleep(.025)
        if result != 'open|open|201|10|accepted|150000|ack|true|22|0':
            raise ValueError(result)
        for path, content, payload in [
            ('/order', 'text/plain;charset=utf-8', 'tea=煎茶'.encode()),
            ('/upload', '', (bytes(range(256)) * 586)[:150000]),
            ('/receipt', 'text/plain;charset=utf-8', b'item=tea'),
            ('/submit', 'application/x-www-form-urlencoded;charset=utf-8', b'order=tea-17&initial=j'),
            ('/confirm', 'application/x-www-form-urlencoded;charset=utf-8', b'order=tea-17&initial=j'),
            ('/empty', '', b''),
        ]:
            target, headers, body = posts.get(timeout=5)
            if (path != target or body != payload or headers.get('origin') != url.removesuffix('/menu')
                    or headers.get('content-type', '').lower() != content or headers.get('content-length') != str(len(payload))):
                raise ValueError((path, target, headers, len(body)))
        expect_paths(paths, '/menu', '/order', '/order', '/order', '/upload', '/receipt', '/callback', '/submit', '/confirm', '/empty')
        if not posts.empty() or not paths.empty():
            raise ValueError('unexpected retry or request')
        print('POST changed a cached order, uploaded 150000 bytes, followed 303 as GET and sent an empty body', flush=True)


def wait_for_navigation(client: capture.Cdp, page: str, navigation: int) -> None:
    deadline = time.monotonic() + 8
    loader = None
    loaded = set()
    fired = False
    while not fired or not loader or loader not in loaded:
        item = client.next_message(deadline)
        if item.get('sessionId') != page:
            continue
        if item.get('id') == navigation:
            reply = item.get('result', {})
            loader = reply.get('loaderId')
            if reply.get('errorText') or not loader:
                raise ValueError(f'HTTPS navigation failed: {item!r}')
        elif item.get('method') == 'Page.lifecycleEvent' and item['params']['name'] == 'load':
            loaded.add(item['params']['loaderId'])
        elif item.get('method') == 'Page.loadEventFired':
            fired = True


def secure_document(client: capture.Cdp) -> None:
    origin = 'https://verified.https.test'
    menu = """<!doctype html><meta charset=utf-8><link rel=icon href=data:,>
        <button style="width:160px;height:80px" onclick="order()">Order</button>
        <script>
        document.cookie='order=green; Path=/; Secure; SameSite=Strict';
        function order() {
            const xhr = new XMLHttpRequest();
            xhr.open('POST','/orders');
            xhr.onload = () => { document.title = xhr.status + ':' + xhr.responseText; };
            xhr.onerror = () => { document.title = 'failed'; };
            xhr.send('green tea');
        }
        </script>"""

    with capture.visit(client, 'data:text/html,Menu') as page:
        def fulfill(path: str, method: str, response: str, status: int, mime: str) -> None:
            pause = client.wait_event('Fetch.requestPaused', session=page, timeout=6)
            request = pause['request']
            if request['url'] != origin + path or request['method'] != method:
                raise ValueError(f'wrong request for {path}: {request!r}')
            client.send('Fetch.fulfillRequest', {
                'requestId': pause['requestId'], 'responseCode': status,
                'responseHeaders': [{'name': 'Content-Type', 'value': mime}],
                'body': base64.b64encode(response.encode()).decode(),
            }, session=page)

        client.send('Fetch.enable', {'patterns': [{'urlPattern': origin + '/*', 'requestStage': 'Request'}]}, session=page)
        client.events.clear()
        navigation = enqueue(client, page, 'Page.navigate', {'url': origin + '/menu'})
        fulfill('/menu', 'GET', menu, 200, 'text/html')
        wait_for_navigation(client, page, navigation)
        state = text(client, page, "[location.origin, isSecureContext, document.cookie].join('|')")
        if state != f'{origin}|true|order=green':
            raise ValueError(f'unexpected HTTPS state {state!r}')
        click(client, page, 40, 40)
        fulfill('/orders', 'POST', 'accepted', 201, 'text/plain')
        deadline = time.monotonic() + 6
        while (answer := text(client, page, 'document.title')) != '201:accepted':
            if time.monotonic() >= deadline:
                raise ValueError(f'unexpected HTTPS order {answer!r}')
            time.sleep(.025)
        client.send('Network.enable', session=page)
        client.send('Runtime.enable', session=page)
        frame = client.send('Page.getFrameTree', session=page)['frameTree']['frame']
        receipt = """<!doctype html><link rel=icon href=data:,><title>Paid</title>
            <script>window.receipt = [document.referrer, isSecureContext, document.cookie, typeof window.menu].join('|')</script>"""
        for method, path in [('assign', '/receipt?order=tea'), ('replace', '/paid')]:
            client.events.clear()
            text(client, page, f"window.menu=1; location.{method}('{path}'); 'leaving'")
            fulfill(path, 'GET', receipt, 200, 'text/html')
            source = frame['url']
            frame = document_change(client, page, frame, method, origin + path)
            result = text(client, page, 'window.receipt')
            if result != f'{source}|true|order=green|undefined':
                raise ValueError(f'unexpected HTTPS receipt after {method}: {result!r}')
        history = client.send('Page.getNavigationHistory', session=page)
        if (history['currentIndex'] != len(history['entries']) - 1
                or [item['url'] for item in history['entries'][-2:]] != [origin + '/menu', origin + '/paid']):
            raise ValueError(f'wrong HTTPS history: {history!r}')
        client.send('Fetch.disable', session=page)
        print('intercepted HTTPS document, Secure cookie, order and receipt', state, answer, flush=True)


def session_storage(client: capture.Cdp) -> None:
    def check(page: str, expected: str, script: str = '') -> None:
        state = text(client, page, script + """
            [location.port, window.first, sessionStorage.length, sessionStorage.order,
             sessionStorage.getItem('empty') === '', localStorage.order].join('|')""")
        if state != expected:
            raise ValueError(f'session storage expected {expected!r}, saw {state!r}')

    def replace(page: str, destination: str) -> None:
        reply = client.send('Page.navigate', {'url': destination}, session=page)
        if reply.get('errorText') or not reply.get('loaderId'):
            raise capture.NavigationError(reply)
        deadline = time.monotonic() + 10
        while True:
            event = client.wait_event('Page.lifecycleEvent', session=page, timeout=deadline - time.monotonic())
            if event.get('loaderId') == reply['loaderId'] and event.get('name') == 'load':
                return

    menu = b"""<!doctype html><link rel=icon href=data:,>
        <script>window.first = sessionStorage.getItem('order') ?? 'new'</script><title>Menu</title>"""
    assets = {'/menu': ('text/html', menu), '/review': ('text/html', menu)}
    with application('', assets=assets) as (url, _, _, _), application('', assets=assets) as (other, _, _, _):
        origin = url.removesuffix('/menu')
        a = origin.rsplit(':', 1)[1]
        b = other.removesuffix('/menu').rsplit(':', 1)[1]
        with capture.visit(client, url) as first:
            check(first, f'{a}|new|0||false|')
            check(first, f'{a}|new|2|茶|true|shared', """
                sessionStorage.order = '茶';
                sessionStorage.setItem('empty','');
                localStorage.order = 'shared';
            """)
            with capture.visit(client, url) as second:
                check(second, f'{a}|new|0||false|shared')
                check(second, f'{a}|new|1|coffee|false|shared', "sessionStorage.order='coffee';")
                replace(first, origin + '/review')
                check(first, f'{a}|茶|2|茶|true|shared')
                keys = text(client, first, "Object.keys(sessionStorage).sort().join(',')")
                if keys != 'empty,order':
                    raise ValueError(keys)
                replace(first, other)
                check(first, f'{b}|new|0||false|')
                check(first, f'{b}|new|1|juice|false|', "sessionStorage.order='juice';")
                replace(first, url)
                check(first, f'{a}|茶|1|茶|false|shared', "sessionStorage.removeItem('empty');")
                check(first, f'{a}|茶|0||false|shared', 'sessionStorage.clear();')
                check(second, f'{a}|new|1|coffee|false|shared')
                replace(first, other)
                check(first, f'{b}|juice|1|juice|false|')
        with capture.visit(client, url) as fresh:
            check(fresh, f'{a}|new|0||false|shared')
        with capture.visit(client, other) as fresh:
            check(fresh, f'{b}|new|0||false|')
        print('sessionStorage retained across documents, separated by tab and origin, discarded on close', flush=True)


def web_locks(client: capture.Cdp) -> None:
    def wait(page: str, expected: str) -> None:
        deadline = time.monotonic() + 5
        while (state := text(client, page, 'globalThis.result')) != expected:
            if time.monotonic() >= deadline:
                raise ValueError(f'Web Locks expected {expected!r}, got {state!r}')
            time.sleep(.025)

    hold = """globalThis.result = 'asking';
        navigator.locks.request('edit', lock => new Promise(finish => {
            globalThis.result = lock.name + '/' + lock.mode;
            globalThis.finish = finish;
        })).then(value => { globalThis.result = value; });
        'requested'"""
    check = """globalThis.result = 'checking';
        navigator.locks.request('edit', {ifAvailable: true}, lock => {
            globalThis.result = lock ? lock.name : 'busy';
        });
        'checked'"""
    snapshot = """globalThis.result = 'querying';
        navigator.locks.query().then(s => {
            const label = list => list.map(lock => lock.name + '/' + lock.mode).join(',');
            globalThis.result = label(s.held) + '|' + label(s.pending);
        });
        'queried'"""
    menu = b'<!doctype html><title>Orders</title><link rel=icon href=data:,>'
    assets = {'/menu': ('text/html', menu)}
    with application('', assets=assets) as (url, _, _, _), application('', assets=assets) as (other, _, _, _):
        with capture.visit(client, url) as waiter, capture.visit(client, other) as independent:
            with capture.visit(client, url) as owner:
                text(client, owner, hold)
                wait(owner, 'edit/exclusive')
                text(client, waiter, check)
                wait(waiter, 'busy')
                text(client, independent, check)
                wait(independent, 'edit')
                text(client, waiter, hold)
                text(client, owner, snapshot)
                wait(owner, 'edit/exclusive|edit/exclusive')
            wait(waiter, 'edit/exclusive')
            text(client, waiter, "finish('saved'); 'finishing'")
            wait(waiter, 'saved')
            text(client, waiter, snapshot)
            wait(waiter, '|')
            print('Web Locks same-origin exclusion, independent origin, queue, close and release', flush=True)

        readers = """globalThis.result = 'reading';
            navigator.locks.request('茶', {mode:'shared'}, lock => new Promise(finish => {
                globalThis.result = lock.name + '/' + lock.mode;
                globalThis.finish = finish;
            })).catch(error => { globalThis.result = error.name; });
            'read'"""
        writing = """globalThis.cancel = new AbortController();
            globalThis.result = 'waiting';
            navigator.locks.request('茶', {signal: cancel.signal}, () => {
                globalThis.result = 'unexpected grant';
            }).catch(error => { globalThis.result = error.name; });
            'queued'"""
        with capture.visit(client, url) as first, capture.visit(client, url) as second, capture.visit(client, url) as writer:
            for page in first, second:
                text(client, page, readers)
                wait(page, '茶/shared')
            text(client, writer, writing)
            text(client, writer, """globalThis.queue = '';
                navigator.locks.query().then(s => {
                    const owners = new Set([...s.held, ...s.pending].map(lock => lock.clientId));
                    globalThis.queue = [s.held.length, s.pending[0]?.mode, owners.size].join('/');
                });
                'query'""")
            deadline = time.monotonic() + 5
            while not (queue := text(client, writer, 'globalThis.queue')):
                if time.monotonic() >= deadline:
                    raise ValueError('lock query did not complete')
                time.sleep(.025)
            if queue != '2/exclusive/3':
                raise ValueError(f'expected distinct clients and a queued writer, got {queue!r}')
            text(client, writer, "cancel.abort(); 'canceled'")
            wait(writer, 'AbortError')
            text(client, writer, """globalThis.result = 'stealing';
                navigator.locks.request('茶', {steal:true}, lock => lock.mode)
                    .then(value => { globalThis.result = value; });
                'requested'""")
            wait(writer, 'exclusive')
            for page in first, second:
                wait(page, 'AbortError')
            text(client, writer, snapshot)
            wait(writer, '|')
            print('Web Locks shared readers, queued writer abort, client identities and exclusive steal', flush=True)


def remote_frame(client: capture.Cdp) -> None:
    child = ('text/html', b"""<!doctype html><title>Order</title>
        <body style="margin:0;background:#0080ff"><script>
            let blocked = false;
            try { parent.document.title; } catch (e) { blocked = e.name === 'SecurityError'; }
            onmessage = e => {
                if (e.source !== parent) return;
                if (e.data === 'reload') location.reload();
                else parent.postMessage([document.title, e.data.kind, e.origin], e.origin);
            };
            const initial = [innerWidth, innerHeight];
            function report() {
                if (!innerWidth && !innerHeight) {
                    requestAnimationFrame(report);
                    return;
                }
                parent.postMessage([location.pathname, top === parent, parent !== window, blocked,
                                    innerWidth, innerHeight, initial], '*');
            }
            report();
        </script>""")
    final = ('text/html', b'<!doctype html><link rel=icon href=data:,><title>Receipt</title>done')
    with application('', assets={'/order': child, '/receipt': final}) as (shop, remote, _, _):
        destination = shop.removesuffix('/menu').replace('127.0.0.1', 'localhost')
        content = f"""<!doctype html><link rel=icon href=data:,><title>Checkout</title>
            <script>
                window.log = [];
                window.first = null;
                window.complete = new Promise(resolve => window.finish = resolve);
                onmessage = e => {{
                    const child = document.querySelector('iframe');
                    if (e.origin !== '{destination}' || e.source !== child.contentWindow) return;
                    if (!first) first = e.source;
                    let blocked = false;
                    try {{ e.source.document; }} catch (err) {{ blocked = err.name === 'SecurityError'; }}
                    log.push([e.data, first === e.source, child.contentDocument === null, blocked]);
                    if (e.data[0] === '/order') {{
                        e.source.postMessage({{kind:'wrong'}}, location.origin);
                        e.source.postMessage({{kind:'tea'}}, e.origin);
                    }}
                    if (log.length === 2) e.source.postMessage('reload', e.origin);
                    if (log.length === 4) finish();
                }};
            </script>
            <body style="margin:0">Checkout
            <iframe style="position:absolute;top:40px;left:20px;width:160px;height:80px;border:0"
                src="{destination}/order"></iframe>
            <script>window.hostSize = document.querySelector('iframe').offsetWidth;</script>"""
        with application('', assets={'/checkout': ('text/html', content.encode())}) as (source, local, _, _):
            origin = source.removesuffix('/menu')
            with capture.visit(client, origin + '/checkout') as page:
                value = client.evaluate(page, "complete.then(() => JSON.stringify([hostSize, frames.length, log]))", timeout=6)

                def exchange(initial: list[int]) -> list:
                    return [
                        [['/order', True, True, True, 160, 80, initial], True, True, True],
                        [['Order', 'tea', origin], True, True, True],
                    ]

                # Chromium can start the first script before the child has a layout viewport.
                outcomes = [([160, 1, exchange(first) + exchange([160, 80])], first) for first in ([0, 0], [160, 80])]
                actual = json.loads(value) if isinstance(value, str) else None
                for expected, first in outcomes:
                    if actual == expected:
                        print(f'first script viewport {first}, settled and reloaded at 160x80', flush=True)
                        break
                else:
                    raise ValueError(f'wrong cross-origin exchange: {value!r}')
                expect_paths(local, '/checkout')
                expect_paths(remote, '/order', '/order')
                print('cross-origin frame isolated globals and exchanged messages over reload', flush=True)
                client.events.clear()
                text(client, page, f"setTimeout(() => location.assign('{destination}/receipt'), 30); 'leaving'")
                expect_paths(remote, '/receipt')
                deadline = time.monotonic() + 5
                while True:
                    event = client.wait_event('Page.lifecycleEvent', session=page, timeout=deadline - time.monotonic())
                    if event['name'] == 'load':
                        break
                if text(client, page, 'document.title') != 'Receipt':
                    raise ValueError('wrong checkout receipt title')
                if text(client, page, "JSON.stringify([location.href, frames.length, typeof first])") != json.dumps(
                        [destination + '/receipt', 0, 'undefined'], separators=(',', ':')):
                    raise ValueError('cross-origin checkout retained prior state')
                if not local.empty() or not remote.empty():
                    raise ValueError('checkout made additional requests')
                print('cross-origin navigation replaced the frame tree', flush=True)


def refused_children(client: capture.Cdp) -> None:
    with (
        application(ANSWER) as (other, peer, _, _),
        application(ANSWER, image_origin=other.removesuffix('/menu')) as (menu, requests, _, _),
    ):
        root = menu.removesuffix('/menu')
        for path, fetches in [
            ('/child-cross', []), ('/child-sandbox', []), ('/child-fragment', []), ('/child-userinfo', []),
            ('/child-restricted', ['/restricted']), ('/child-nested', ['/nested']),
        ]:
            try:
                with capture.visit(client, root + path):
                    raise ValueError(f'unexpected child navigation success for {path}')
            except capture.NavigationError as error:
                if error.cleanup_failed or error.kind != capture.NavigationFailure.UNSUPPORTED:
                    raise
            for expected in [path, *fetches]:
                if requests.get(timeout=2)[0] != expected:
                    raise ValueError(f'unexpected child request, expected {expected}')
        with capture.visit(client, root + '/replacement') as page:
            screenshot(client, page)
        if requests.get(timeout=2)[0] != '/replacement' or not requests.empty() or not peer.empty():
            raise ValueError('a refused child generated an extra request')
        address = other.removesuffix('/menu').replace('127.0.0.1', 'localhost') + '/restricted'
        with capture.visit(client, root + '/replacement') as page:
            client.send('Network.enable', session=page)
            text(client, page, f"""
                const child = document.createElement('iframe');
                child.src = '{address}';
                document.body.appendChild(child);
                'requested'
            """)
            sent = client.wait_event('Network.requestWillBeSent', session=page, timeout=5)
            failed = client.wait_event('Network.loadingFailed', session=page, timeout=5)
            if (sent['request']['url'] != address or failed['requestId'] != sent['requestId']
                    or failed['type'] != 'Document' or failed['errorText'] != 'Unsupported frame response'):
                raise ValueError(f'wrong cross-site failure: {sent!r}, {failed!r}')
            if text(client, page, "child.remove(); location.pathname") != '/replacement':
                raise ValueError('cross-site frame refusal lost its parent')
            screenshot(client, page)
        expect_paths(requests, '/replacement')
        expect_paths(peer, '/restricted')
        print('cross-port, sandboxed, fragmented, userinfo, restricted and nested child loads refused', flush=True)


def child_load(client: capture.Cdp) -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        (root / 'nested').mkdir()
        (root / 'nested' / 'child.html').write_text("""<!doctype html>
            <body onload="parent.trace.push(name + '-body')">
            <script src="mark.js"></script>
            <script>parent.trace.push(name + '-script');</script>""", encoding='utf-8')
        (root / 'nested' / 'mark.js').write_text(
            "window.marker = name + ':' + location.pathname;", encoding='utf-8')
        (root / 'step.js').write_text("window.steps=(window.steps||0)+1;", encoding='utf-8')
        (root / 'main.html').write_text('<!doctype html><body>' + '<script src="step.js"></script>' * 8 + """
            <script>
            window.trace = [];
            function attach(name) {
                const node = document.createElement('iframe');
                node.name = name;
                node.hidden = true;
                document.body.appendChild(node);
                return node;
            }
            const left = attach('first'), right = attach('second');
            left.onload = () => {
                trace.push('first-load');
                right.onload = () => {
                    trace.push('second-load');
                    left.contentDocument.body.textContent = 'one';
                    right.contentDocument.body.textContent = 'two';
                };
                right.src = 'nested/child.html';
            };
            left.src = 'nested/child.html';
            </script>""", encoding='utf-8')
        with capture.serve(root) as origin, capture.visit(client, origin + '/main.html') as page:
            result = text(client, page, """[window.steps, frames.length, window.marker === undefined,
                frames[0] !== frames[1], ...trace,
                frames[0].marker, frames[1].marker,
                frames[0].document.body.textContent, frames[1].document.body.textContent].join('|')""")
            expected = ('8|2|true|true|first-script|first-body|first-load|second-script|second-body|second-load|'
                        'first:/nested/child.html|second:/nested/child.html|one|two')
            if result != expected:
                raise ValueError(f'unexpected child order, globals or documents: {result!r}')
            print('two hidden child documents loaded local scripts and retained separate globals and bodies', flush=True)


SAMPLE_JPEG = Path(__file__).resolve().parents[2] / 'probes/capability/fixtures/sample.jpg'
SAMPLE_WEBP = SAMPLE_JPEG.with_suffix('.webp')


def instruction_filters(client: capture.Cdp) -> None:
    with editing(client) as page:
        observed = text(client, page, """(() => {
            const div = document.createElement('div');
            const groups = [];
            for (const sanitizer of [
                {processingInstructions:['keep'], comments:false},
                {removeProcessingInstructions:['drop'], comments:true},
                {processingInstructions:[], comments:true},
                {removeProcessingInstructions:[], comments:false},
            ]) {
                div.setHTMLUnsafe('<?keep data?><?drop bad?><!--ok-->', {sanitizer});
                groups.push([...div.childNodes].map(n => [n.nodeType,n.nodeName,n.data].join(':')).join(','));
            }
            return groups.join('|');
        })()""")
        if observed != '7:keep:data|7:keep:data,8:#comment:ok|8:#comment:ok|7:keep:data,7:drop:bad':
            raise ValueError(f'unexpected processing instruction or comment filter: {observed}')
        print('instruction filters', observed, flush=True)


def webp(client: capture.Cdp) -> None:
    painted_resource(client, Case.WEBP)
    with editing(client) as page:
        script = """(async()=>{
          const canvas = document.createElement('canvas');
          canvas.width=3; canvas.height=1;
          const offscreen = new OffscreenCanvas(3,1);
          for (const surface of [canvas,offscreen]) {
            const ctx = surface.getContext('2d');
            ctx.fillStyle='#ff0000';ctx.fillRect(0,0,1,1);
            ctx.fillStyle='#00ff0080';ctx.fillRect(1,0,1,1);
          }
          const mime='image/webp';
          const encoded=canvas.toDataURL('IMAGE/WEBP',1);
          const serialize=async blob=>{
            if (!blob || blob.type!==mime) throw Error('expected WebP blob');
            return 'data:'+blob.type+';base64,'+btoa(String.fromCharCode(...new Uint8Array(await blob.arrayBuffer())));
          };
          const html=await serialize(await new Promise(resolve=>canvas.toBlob(resolve,mime,1)));
          const offscreenFile=await serialize(await offscreen.convertToBlob({type:mime,quality:1}));
          return JSON.stringify([encoded,html,offscreenFile,canvas.toDataURL(mime),canvas.toDataURL(mime,0.8),
            canvas.toDataURL(mime,4),canvas.toDataURL(mime,0),canvas.toDataURL('image/webp;invalid')]);
        })()"""
        result = client.send('Runtime.evaluate', {'expression': script, 'returnByValue': True, 'awaitPromise': True},
                             session=page, timeout=10)
        value = result.get('result', {}).get('value')
        if 'exceptionDetails' in result or not isinstance(value, str):
            raise ValueError(f'WebP canvas export failed: {result!r}')
        exact, html, offscreen, normal, medium, invalid, low, fallback = json.loads(value)
        if exact != html or exact != offscreen or normal != medium or invalid != normal or normal == low:
            raise ValueError(f'WebP quality or blob mismatch: {value}')
        if not fallback.startswith('data:image/png;base64,iVBORw0KGgo'):
            raise ValueError('unsupported type did not fall back to PNG')

        def unpack(url: str, codec: bytes) -> bytes:
            prefix, body = url.split(',', 1)
            data = base64.b64decode(body, validate=True)
            if (prefix != 'data:image/webp;base64' or data[:4] != b'RIFF' or data[8:12] != b'WEBP'
                    or int.from_bytes(data[4:8], 'little') + 8 != len(data) or codec not in data[12:]):
                raise ValueError(f'wrong WebP container: {prefix} {data[:48]!r}')
            return data

        pixels = unpack(exact, b'VP8L')
        unpack(normal, b'VP8 ')
        unpack(low, b'VP8 ')
    assets = {'/result.webp': ('image/webp', pixels),
              '/menu': ('text/html', b'<!doctype html><img src=result.webp id=sample>')}
    with application('', assets=assets) as (url, _, _, _), capture.visit(client, url) as page:
        decoded = text(client, page, """(()=>{
          const ctx=document.createElement('canvas').getContext('2d');
          ctx.drawImage(sample,0,0);
          return [sample.naturalWidth,sample.naturalHeight,...ctx.getImageData(0,0,3,1).data].join();
        })()""")
        if decoded != '3,1,255,0,0,255,0,255,0,128,0,0,0,0':
            raise ValueError(f'WebP pixel mismatch: {decoded}')
        print('WebP canvas and offscreen round trip', decoded, flush=True)


def painted_resource(client: capture.Cdp, case: Case) -> None:
    color = 'red'
    if case in (Case.JPEG_IMAGE, Case.WEBP):
        image, mime, color = ((SAMPLE_JPEG, 'image/jpeg', '#fe0000') if case is Case.JPEG_IMAGE
                              else (SAMPLE_WEBP, 'image/webp', '#ff0002'))
        path = '/' + image.name
        body = image.read_bytes()
        element = f'<img id=tile src={path}>'
        ready = "tile.complete && tile.naturalWidth===2 && tile.naturalHeight===2"
    elif case is Case.IMAGE:
        path, mime = '/red.png', 'image/png'
        body = base64.b64decode(
            'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==')
        element = '<img id=tile src=red.png>'
        ready = "tile.complete && tile.naturalWidth===1 && tile.naturalHeight===1"
    else:
        path, mime = '/child.html', 'text/html'
        body = (b"<!doctype html><body><script>document.body.style.background='red';"
                b"window.color=()=>document.body.style.background</script>")
        element = '<iframe id=tile src=child.html></iframe>'
        ready = "frames.length===1 && tile.contentWindow.color()==='red'"
    html = ('<!doctype html><style>body{background:white;margin:0}#tile{display:block;border:0;'
            'width:96px;height:96px}</style>' + element).encode()
    assets = {'/menu': ('text/html', html), path: (mime, body)}
    with application('', assets=assets) as (url, _, _, _), capture.visit(client, url) as page:
        if case in (Case.JPEG_IMAGE, Case.WEBP) and text(client, page, '[innerWidth,innerHeight].join()') != '800,600':
            client.send('Emulation.setDeviceMetricsOverride', {
                'width': 800, 'height': 600, 'deviceScaleFactor': 1, 'mobile': False,
            }, session=page)
        if text(client, page, f'String({ready})') != 'true':
            raise ValueError(f'{case} did not finish loading')
        painted = screenshot(client, page)
        text(client, page, "tile.remove();'empty'")
        blank = screenshot(client, page)
        text(client, page, f"document.body.innerHTML='<div id=tile style=background:{color}></div>'; 'red'")
        reference = screenshot(client, page)
        if painted != reference or painted == blank:
            raise ValueError(f'{case} failed paint comparison {painted=} {blank=} {reference=}')
        print(f'{case} loaded and matched the red box {painted}', flush=True)


def canvas_jpeg(client: capture.Cdp) -> None:
    with editing(client) as page:
        def compare(name: str, draw: str, normal: str, low: str, fraction: str, high: str) -> None:
            actual = text(client, page, """
                window.photo = document.createElement('canvas');
                photo.width=23; photo.height=17;
                window.pen=photo.getContext('2d');
                """ + draw + "'ready'")
            if actual != 'ready':
                raise ValueError(f'failed to draw {name}')
            for q, expected in [('undefined', normal), ('0', low), ('0.755', fraction), ('0.92', normal),
                                ('1', high), ('4', normal)]:
                url = text(client, page, f"photo.toDataURL('image/jpeg',{q})")
                prefix, body = url.split(',', 1)
                digest = hashlib.sha256(base64.b64decode(body, validate=True)).hexdigest()
                if prefix != 'data:image/jpeg;base64' or digest != expected:
                    raise ValueError(f'JPEG {name} at {q}: {prefix}, sha256 {digest}, expected {expected}')

        compare('solid', "pen.fillStyle='#966a33';pen.fillRect(0,0,23,17);",
                '5ba88f48fd20c95ec896d44de6f4b7a9c1e5aa5c853a2f67edd3d46c9a419a30',
                '29f4ed05797411eed41e78b212abef3ca69fa89eca1592164ca700c94f86d2f5',
                '85d51fdf3555689906e9ce70e40057cf15caed0ba85a700a7fa3de2d9647ab16',
                'c8cfcb31c7b5256afeaec5c58a95205b3f2b60038d114e2793533adae0c47eb1')
        compare('translucent', "pen.fillStyle='rgba(200,100,50,0.5)';pen.fillRect(0,0,23,17);",
                'ba39f64ffa7e20154315499b0e32f5f1f4964b373cd129f414bedac1e1053592',
                'c7902315be4a24f51e26b8c2bd9f3e2216c4c5038973d6820416060113e79b47',
                '313c67e8457281b4d2cb3b16fc2eadd4f44ec35077196d940863a48e296a8aa7',
                '61419913a0d74ae7612996b3c832eca8fc65fa4185fac4130b58c300013104ce')
        compare('pattern', "pen.fillStyle='red';pen.fillRect(0,0,10,17);pen.fillStyle='blue';pen.fillRect(10,0,13,17);",
                '6bfbbb6b9de33b267dc9246ffcf2570fbbb99c60c01ee3f3080d5ba8316bd31e',
                '8e17d82787640d2486b5460ae212b673979e759b038934173b992bece1e8bbbb',
                '928df2beacbb5bf2be7ffeb7a63c22a4b4e580cf50fcf58e23c1a0a22b3f2486',
                'c13f112087da1d66ebe0cf6f1a76d36fa823ae84df2bb5984489ce85de617522')
        print('all 18 JPEG exports matched Hydrogen r2 byte for byte', flush=True)


def canvas_pixels(client: capture.Cdp) -> None:
    with editing(client) as page:
        def check(source: str, expected: str) -> None:
            actual = text(client, page, source)
            if actual != expected:
                raise ValueError(f'{source}: {actual!r}, expected {expected!r}')

        check("""document.body.innerHTML='<canvas id=paper width=128 height=96 style="display:block"></canvas>';
            document.body.style='background:white;margin:0';
            window.paper=document.querySelector('canvas');
            String(paper.toDataURL().startsWith('data:image/png;base64,'))""", 'true')
        check("""window.brush=paper.getContext('2d');
            window.sample=(x,y)=>brush.getImageData(x,y,1,1).data.join();
            sample(1,1)""", '0,0,0,0')
        empty = screenshot(client, page)
        check("""brush.fillStyle='red'; brush.fillRect(0,0,128,96);
            brush.save(); brush.translate(0,48); brush.beginPath();
            brush.rect(0,0,128,48); brush.clip(); brush.fillStyle='blue';
            brush.fillRect(0,-48,128,96); brush.restore();
            sample(1,47)+'|'+sample(1,48)""", '255,0,0,255|0,0,255,255')
        painted = screenshot(client, page)
        if painted == empty:
            raise ValueError('painted canvas was empty')
        for mime, prefix in [('image/png', b'\x89PNG\r\n\x1a\n'), ('image/jpeg', b'\xff\xd8\xff')]:
            encoded = text(client, page, f"paper.toDataURL('{mime}')")
            kind, payload = encoded.split(',', 1)
            data = base64.b64decode(payload, validate=True)
            if kind != f'data:{mime};base64' or not data.startswith(prefix):
                raise ValueError(f'missing {mime} export')
            if mime == 'image/png' and struct.unpack_from('>II', data, 16) != (128, 96):
                raise ValueError('wrong canvas export dimensions')
            print(mime, len(data), hashlib.sha256(data).hexdigest(), flush=True)
        check("""window.patch=brush.getImageData(2,64,1,1);brush.putImageData(patch,1,1);
            sample(1,1)+'|'+sample(2,1)""", '0,0,255,255|255,0,0,255')
        check("""window.other=new OffscreenCanvas(8,8);window.copy=other.getContext('2d');
            copy.drawImage(paper,0,0);
            copy.getImageData(1,1,2,1).data.join()""", '0,0,255,255,255,0,0,255')
        check("""brush.clearRect(0,0,128,96); sample(1,1)+'|'+patch.data.join()""", '0,0,0,0|0,0,255,255')
        if screenshot(client, page) != empty:
            raise ValueError('clearRect did not clear visible pixels')
        check("""brush.drawImage(other,0,0);sample(1,1)+'|'+sample(2,1)""", '0,0,255,255|255,0,0,255')
        check("paper.width=128;sample(1,1)", '0,0,0,0')
        if screenshot(client, page) != empty:
            raise ValueError('canvas resize retained the old surface')
        check("""paper.outerHTML='<div style="width:128px;height:48px;background:red"></div>' +
            '<div style="width:128px;height:48px;background:blue"></div>'; 'reference'""", 'reference')
        if screenshot(client, page) != painted:
            raise ValueError('visible canvas differs from CSS boxes')
        print('2D and offscreen canvas draw, read, export, clear and resize passed', flush=True)


def painted_stripes(client: capture.Cdp, page: str) -> None:
    painted = screenshot(client, page)
    text(client, page, "tile.style.visibility='hidden';'hidden'")
    blank = screenshot(client, page)
    text(client, page, "tile.style.visibility='visible';'shown'")
    if painted == blank or screenshot(client, page) != painted:
        raise ValueError('lost PNG on repaint')
    text(client, page, """tile.outerHTML='<div style="width:128px;height:48px;background:red"></div>' +
      '<div style="width:128px;height:48px;background:blue"></div>'; 'reference'""")
    if screenshot(client, page) != painted:
        raise ValueError('PNG rows do not match red and blue boxes')
    print(f'painted stripes {painted}', flush=True)


def intercepted_images(client: capture.Cdp) -> None:
    with (
        application(ANSWER) as (other, peer, _, _),
        application(ANSWER, image_origin=other.removesuffix('/menu')) as (url, requests, _, _),
        capture.visit(client, url) as page,
    ):
        if requests.get(timeout=5)[0] != '/menu':
            raise ValueError('missing initial page')
        root = url.removesuffix('/menu')
        client.send('Network.enable', session=page)
        client.send('Fetch.enable', {'patterns': [{'resourceType': 'Image', 'requestStage': 'Request'}]}, session=page)
        for path, decision in [
            ('/cross', 'failRequest'), ('/cross', 'continueRequest'), ('/cross', 'fulfillRequest'),
            ('/stripes', 'failRequest'), ('/stripes', 'continueRequest'),
        ]:
            client.events.clear()
            navigation = enqueue(client, page, 'Page.navigate', {'url': root + path})
            paused = client.wait_event('Fetch.requestPaused', session=page, timeout=5)
            expected = (root if path == '/stripes' else other.removesuffix('/menu')) + '/stripes.png'
            network = paused['networkId']
            sent = [e['params'] for e in client.events if e.get('sessionId') == page
                    and e.get('method') == 'Network.requestWillBeSent' and e['params']['requestId'] == network]
            if (paused['resourceType'] != 'Image' or paused['request']['url'] != expected or len(sent) != 1
                    or sent[0]['type'] != 'Image' or sent[0]['frameId'] != paused['frameId']
                    or sent[0]['request']['url'] != expected or sent[0]['loaderId'] == network
                    or sent[0]['request']['initialPriority'] != paused['request']['initialPriority']):
                raise ValueError(f'incorrect image pause: {paused!r} {sent!r}')
            if path == '/cross' and (paused['request']['headers'] or sent[0]['request']['headers']):
                raise ValueError('constructed headers for an off-origin image')
            if requests.get(timeout=2)[0] != path or not requests.empty() or not peer.empty():
                raise ValueError('image was dispatched before the pause')
            params = {'requestId': paused['requestId']}
            if decision == 'failRequest':
                params['errorReason'] = 'BlockedByClient'
            elif decision == 'fulfillRequest':
                params.update({
                    'responseCode': 200,
                    'responseHeaders': [{'name': 'Content-Type', 'value': 'image/png'}],
                    'body': base64.b64encode(striped_png(indexed=False)).decode(),
                })
            client.send('Fetch.' + decision, params, session=page)
            outcomes = []
            ready = False
            reply = None
            deadline = time.monotonic() + 5
            while not ready or reply is None:
                message = client.next_message(deadline)
                if message.get('sessionId') != page:
                    continue
                if message.get('id') == navigation:
                    reply = message
                    if reply.get('result', {}).get('loaderId') != sent[0]['loaderId']:
                        raise ValueError(f'wrong document after interception: {reply!r}')
                elif message.get('method') == 'Page.loadEventFired':
                    ready = True
                elif (message.get('method') in ('Network.loadingFinished', 'Network.loadingFailed')
                      and message['params']['requestId'] == network):
                    outcomes.append(message)
            allowed = path == '/stripes' and decision == 'continueRequest'
            finished = 'Network.loadingFinished' if allowed else 'Network.loadingFailed'
            if (len(outcomes) != 1 or outcomes[0]['method'] != finished
                    or (not allowed and outcomes[0]['params']['errorText'] != 'net::ERR_BLOCKED_BY_CLIENT')):
                raise ValueError(f'wrong image outcome for {path} {decision}: {outcomes!r}')
            state = text(client, page, '[tile.complete, tile.naturalWidth, tile.naturalHeight].join()')
            if state != ('true,128,96' if allowed else 'true,0,0'):
                raise ValueError(f'wrong image after {decision}: {state!r}')
            if allowed and requests.get(timeout=2)[0] != '/stripes.png':
                raise ValueError('expected the local PNG')
            if not requests.empty() or not peer.empty():
                raise ValueError('unexpected transfer after interception')


def network_png(client: capture.Cdp) -> None:
    with (
        application(ANSWER) as (other, peer, _, _),
        application(ANSWER, image_origin=other.removesuffix('/menu')) as (menu, requests, _, _),
    ):
        root = menu.removesuffix('/menu')
        for path in ['/bad', '/wrong-type', '/missing', '/large', '/cross', '/gone',
                     '/png-as-jpeg', '/jpeg-as-png', '/truncated-jpeg',
                     '/png-as-webp', '/webp-as-png', '/truncated-webp', '/stripes', '/pattern']:
            with capture.visit(client, root + path) as page:
                paths = [path] if path == '/cross' else [path, path + '.png']
                for expected in paths:
                    actual = requests.get(timeout=2)[0]
                    if actual != expected:
                        raise ValueError(f'expected {expected}, got {actual}')
                if path not in ('/pattern', '/gone'):
                    state = text(client, page, "[tile.complete,tile.naturalWidth,tile.naturalHeight].join()")
                    expected = 'true,128,96' if path == '/stripes' else 'true,0,0'
                    if state != expected:
                        raise ValueError(f'image {path} reported {state}, expected {expected}')
                if path in ('/stripes', '/pattern'):
                    painted_stripes(client, page)
                    continue
                require_incomplete(client, page)
                text(client, page, "tile.remove();'removed'")
                require_incomplete(client, page)
        if not requests.empty() or not peer.empty():
            raise ValueError('unexpected image request or refetch')
        with capture.visit(client, other.removesuffix('/menu') + '/stripes') as page:
            painted_stripes(client, page)
        if [peer.get(timeout=2)[0] for _ in range(2)] != ['/stripes', '/stripes.png'] or not peer.empty():
            raise ValueError('second origin must serve its own image exactly once')
        print('PNG and CSS background dimensions, repaint, colors, origin, size, type, status and corrupt input passed', flush=True)


def require_incomplete(client: capture.Cdp, page: str) -> None:
    try:
        screenshot(client, page)
        raise ValueError('accepted a capture with missing content')
    except CdpError as error:
        if not error.unsupported_capture or error.cleanup_failed:
            raise


def incomplete(client: capture.Cdp) -> None:
    with application(ANSWER) as (menu, requests, _, _):
        root = menu.removesuffix('/menu')
        with capture.visit(client, root + '/encoding') as page:
            result = text(client, page, "[document.characterSet, document.body.innerText.trim(), new Document().characterSet].join('|')")
            if result != 'windows-1252|legacy|UTF-8':
                raise ValueError(f'wrong document encoding or inherited character set: {result!r}')
        rejected = ['/encoding-unsupported', '/encoding-conflict', '/encoding-1252-conflict', '/frame']
        for path in rejected:
            try:
                with capture.visit(client, root + path):
                    raise ValueError(f'unexpected navigation success for {path}')
            except capture.NavigationError as error:
                if error.cleanup_failed or error.kind != capture.NavigationFailure.UNSUPPORTED:
                    raise
        with capture.visit(client, root + '/background') as page:
            require_incomplete(client, page)
            if text(client, page, 'document.body.innerText.trim()') != 'Still here':
                raise ValueError('lost page after failed capture')
        with capture.visit(client, root + '/replacement') as page:
            screenshot(client, page)
        for path in ['/encoding', *rejected, '/background', '/replacement']:
            if requests.get(timeout=2)[0] != path:
                raise ValueError(f'expected {path} without a separate image request')
        if not requests.empty():
            raise ValueError('unexpected additional request')
        print('unsupported navigation and incomplete capture, live DOM and fresh page', flush=True)


def module_worker(client: capture.Cdp) -> None:
    assets = {
        '/reader': ('text/html', b"""<!doctype html><title>Totals</title><link rel=icon href=data:,>
            <script>
            window.total = new Promise(resolve => {
                const agent = window.reader = new Worker('/order/index.js?version=1', {type:'module', name:'invoice'});
                agent.onerror = error => resolve('error: ' + error.message);
                agent.onmessage = event => resolve(JSON.stringify(event.data));
                agent.postMessage([4, 7]);
            });
            </script>"""),
        '/order/index.js?version=1': ('application/javascript', b"""
            import { total, priceURL } from './price.js';
            import './price.js';
            const url = new URL(import.meta.url);
            self.onmessage = async event => {
                const result = await total(event.data);
                postMessage([result, name, self === globalThis, this === undefined,
                             typeof document, url.href === location.href, url.pathname,
                             url.search, priceURL, self.imports]);
            };
        """),
        '/order/price.js': ('text/javascript', b"""
            self.imports = (self.imports || 0) + 1;
            export const priceURL = new URL(import.meta.url).pathname;
            export async function total(quantities) {
                return quantities[0] * 3 + quantities[1] * 5;
            }
        """),
        '/bad-import.js': ('text/javascript', b"import './wrong.js'; postMessage('imported');"),
        '/wrong.js': ('text/html', b"postMessage('ran');"),
        '/broken.js': ('text/javascript', b"export const = 1"),
        '/rejected.js': ('text/html', b"postMessage('ran');"),
    }
    with application('', assets=assets) as (url, requests, _, _):
        with capture.visit(client, url.removesuffix('menu') + 'reader') as page:
            value = client.evaluate(page, 'total', timeout=6)
            expected = [47, 'invoice', True, True, 'undefined', True, '/order/index.js', '?version=1', '/order/price.js', 1]
            if not isinstance(value, str) or value != json.dumps(expected, separators=(',', ':')):
                raise ValueError(f'wrong module worker result: {value!r}')
            expect_paths(requests, '/reader', '/order/index.js?version=1', '/order/price.js')
            text(client, page, "reader.terminate(); 'closed'")
            for path, hops in [
                ('/rejected.js', ['/rejected.js']),
                ('/bad-import.js', ['/bad-import.js', '/wrong.js']),
                ('/broken.js', ['/broken.js']),
            ]:
                wrong = client.evaluate(page, """new Promise(resolve => {
                    const rejected = new Worker(PATH, {type:'module'});
                    rejected.onerror = () => { rejected.terminate(); resolve('error'); };
                    rejected.onmessage = event => resolve(event.data);
                })""".replace('PATH', json.dumps(path)), timeout=6)
                if wrong != 'error':
                    raise ValueError(f'unexpected module script outcome for {path}: {wrong!r}')
                expect_paths(requests, *hops)
            if not requests.empty():
                raise ValueError('unexpected module request')
    print('module worker resolved a shared import once and rejected wrong MIME and syntax', flush=True)


def worker_fetch(client: capture.Cdp) -> None:
    assets = {
        '/owner': ('text/html', b'<!doctype html><link rel=icon href="data:,"><title>Owner</title>'),
        '/thread.js': ('application/javascript', b"""
            let transfer;
            self.onmessage = async event => {
                if (event.data === 'cancel') { transfer.abort(); return; }
                transfer = new AbortController();
                try {
                    const response = await fetch(event.data, {signal: transfer.signal});
                    postMessage([response.status, await response.text()]);
                } catch (error) {
                    postMessage(['failed', error.name]);
                }
            };
            postMessage('ready');
        """),
        '/api/tea?id=1': ('text/plain', b'jasmine'),
        '/api/blocked': ('text/plain', b'not intercepted'),
    }
    with application('', assets=assets) as (menu, requests, _, _), capture.visit(client, menu.removesuffix('menu') + 'owner') as page:
        frame = client.send('Page.getFrameTree', session=page)['frameTree']['frame']['id']
        client.send('Target.setAutoAttach', {
            'autoAttach': True, 'flatten': True, 'waitForDebuggerOnStart': True,
            'filter': [{'type': 'worker'}, {'exclude': True}],
        }, session=page)
        client.send('Network.enable', session=page)
        client.send('Fetch.enable', {'patterns': [{'urlPattern': '*/api/*', 'requestStage': 'Request'}]}, session=page)
        text(client, page, """
            window.agent = new Worker('/thread.js', {name: 'order'});
            window.next = path => new Promise(resolve => {
                agent.onmessage = e => resolve(JSON.stringify(e.data));
                agent.onerror = () => resolve('error');
                if (path) agent.postMessage(path);
            });
            window.answer = next(); 'pending'""")
        info = client.wait_event('Target.attachedToTarget', session=page, timeout=6)
        child = info['sessionId']
        client.send('Network.enable', session=child)
        client.send('Runtime.runIfWaitingForDebugger', session=child)

        def receive(expected: object) -> None:
            value = client.evaluate(page, 'window.answer', timeout=6)
            if not isinstance(value, str) or json.loads(value) != expected:
                raise ValueError(f'wrong worker fetch response: {value}')

        receive('ready')
        for path, allowed in [('/api/tea?id=1', True), ('/api/blocked', False)]:
            text(client, page, f"window.answer = next({json.dumps(path)}); 'sent'")
            sent = client.wait_event('Network.requestWillBeSent', session=child, timeout=6)
            paused = client.wait_event('Fetch.requestPaused', session=page, timeout=6)
            url = menu.removesuffix('/menu') + path
            if (not paused.get('requestId') or not sent.get('requestId') or paused.get('networkId') != sent['requestId']
                    or sent['request']['url'] != url or paused['request']['url'] != url
                    or paused.get('frameId') != frame or paused.get('resourceType') != 'XHR'):
                raise ValueError(f'worker request routed incorrectly: {sent} {paused}')
            if allowed:
                client.send('Fetch.continueRequest', {'requestId': paused['requestId']}, session=page)
                receive([200, 'jasmine'])
            else:
                client.send('Fetch.failRequest', {
                    'requestId': paused['requestId'], 'errorReason': 'BlockedByClient',
                }, session=page)
                receive(['failed', 'TypeError'])
            method = 'Network.loadingFinished' if allowed else 'Network.loadingFailed'
            deadline = time.monotonic() + 6
            while client.wait_event(method, session=child, timeout=deadline - time.monotonic())['requestId'] != sent['requestId']:
                pass
        client.send('Fetch.disable', session=page)
        expect_paths(requests, '/owner', '/thread.js', '/api/tea?id=1')

        text(client, page, "window.answer = next('/next'); 'sent'")
        expect_paths(requests, '/next')
        text(client, page, "agent.postMessage('cancel'); 'aborting'")
        receive(['failed', 'AbortError'])
        text(client, page, "window.answer = next('/after-abort'); 'sent'")
        receive([200, 'replaced'])
        expect_paths(requests, '/after-abort')
        if client.send('Network.getCookies', {'urls': [menu]}, session=page).get('cookies') != []:
            raise ValueError('canceled worker fetch set a cookie')
        text(client, page, "agent.terminate(); 'stopped'")
        detached = client.wait_event('Target.detachedFromTarget', session=page, timeout=6)
        if detached.get('sessionId') != child or not requests.empty():
            raise ValueError('worker fetch outlived the worker or dispatched a refused request')
    print('dedicated worker GET, owner interception, worker network events and abort', flush=True)


def worker_burst(client: capture.Cdp) -> None:
    script = ('application/javascript', b"""
        const n = Number(location.search.slice(1));
        for (let i = 0; i < n; ++i) postMessage(i);
        close();
    """)
    assets = {
        '/owner': ('text/html', b'<!doctype html><link rel=icon href=data:,><title>Queue</title>'),
        '/burst.js?16': script, '/burst.js?17': script,
    }
    with application('', assets=assets) as (menu, requests, _, _), capture.visit(client, menu.removesuffix('menu') + 'owner') as page:
        for count in (16, 17, 16):
            expression = f"""new Promise(resolve => {{
                const agent = new Worker('/burst.js?{count}');
                const log = [];
                const done = () => {{ agent.terminate(); resolve(JSON.stringify(log)); }};
                agent.onmessage = e => {{
                    log.push(e.data);
                    if (log.length === {count}) done();
                }};
                agent.onerror = e => {{ e.preventDefault(); log.push('failed'); done(); }};
            }})"""
            answer = client.evaluate(page, expression, timeout=6)
            expected = list(range(16)) if count == 16 else ['failed']
            if not isinstance(answer, str) or json.loads(answer) != expected:
                raise ValueError(f'wrong worker burst of {count}: {answer!r}')
        expect_paths(requests, '/owner', '/burst.js?16', '/burst.js?17', '/burst.js?16')
    print('worker message burst and recovery', flush=True)


def service_request(client: capture.Cdp) -> None:
    assets = {
        '/owner': ('text/html', b'<!doctype html><link rel=icon href="data:,"><title>Owner</title>'),
        '/service.js': ('application/javascript', b"""
            let phase = 0;
            oninstall = event => {
                phase++;
                event.waitUntil(self.skipWaiting());
            };
            onactivate = event => {
                phase *= 3;
                event.waitUntil(clients.claim());
            };
            onmessage = event => {
                const report = value => event.ports[0].postMessage([
                    phase, typeof document, location.pathname, event.data, event.origin,
                    event.source.url, event.ports.length, value,
                ]);
                event.waitUntil(fetch('/api/tea').then(r => r.text()).then(tea =>
                    fetch('/runtime/tea').then(r => r.text()).then(
                        extra => report([tea, extra]), error => report([tea, error.name]))));
            };
        """),
        '/api/tea': ('text/plain', b'jasmine'),
        '/runtime/tea': ('text/plain', b'unexpected'),
    }
    with application('', assets=assets) as (menu, requests, _, _), capture.visit(client, menu.removesuffix('menu') + 'owner') as page:
        origin = menu.removesuffix('/menu')
        client.send('Target.setAutoAttach', {
            'autoAttach': True, 'flatten': True, 'waitForDebuggerOnStart': True,
            'filter': [{'type': 'service_worker'}, {'exclude': True}],
        }, session=page)
        text(client, page, """
            window.answer = (async () => {
                await navigator.serviceWorker.register('/service.js');
                const registration = await navigator.serviceWorker.ready;
                const channel = new MessageChannel();
                const result = new Promise(resolve => channel.port1.onmessage = e => {
                    channel.port1.close();
                    resolve(e.data);
                });
                registration.active.postMessage('order', [channel.port2]);
                const data = await result;
                return JSON.stringify([registration.scope, registration.active.state,
                    registration.active === navigator.serviceWorker.controller, data]);
            })().catch(e => String(e)); 'pending'""")
        info = client.wait_event('Target.attachedToTarget', session=page, timeout=6)
        target = info['targetInfo']
        if (target.get('type') != 'service_worker' or target.get('url') != origin + '/service.js'
                or target.get('title') != 'Service Worker ' + origin + '/service.js'
                or 'parentId' in target or 'parentFrameId' in target
                or not info['waitingForDebugger'] or not target.get('attached')):
            raise ValueError(f'wrong service worker session on startup: {info!r}')
        child = info['sessionId']
        client.send('Fetch.enable', {'patterns': [{'urlPattern': '*/runtime/*', 'requestStage': 'Request'}]}, session=child)
        client.send('Runtime.runIfWaitingForDebugger', session=child)
        client.send('Runtime.enable', session=child)
        client.send('Network.enable', session=child)
        paused = client.wait_event('Fetch.requestPaused', session=child, timeout=6)
        if (paused.get('request', {}).get('url') != origin + '/runtime/tea'
                or paused.get('frameId') != target.get('targetId') or paused.get('resourceType') != 'XHR'):
            raise ValueError(f'wrong intercepted service worker request: {paused!r}')
        client.send('Fetch.failRequest', {
            'requestId': paused['requestId'], 'errorReason': 'BlockedByClient',
        }, session=child)
        value = client.evaluate(page, 'window.answer', timeout=6)
        expected = [origin + '/', 'activated', True, [
            3, 'undefined', '/service.js', 'order', origin, origin + '/owner', 1, ['jasmine', 'TypeError'],
        ]]
        if not isinstance(value, str) or json.loads(value) != expected:
            raise ValueError(f'wrong service worker result: {value!r}')
        expect_paths(requests, '/owner', '/service.js', '/api/tea')
        if not requests.empty():
            raise ValueError('blocked service worker request reached the server')
        client.send('Target.setAutoAttach', {
            'autoAttach': False, 'flatten': True, 'waitForDebuggerOnStart': False,
        }, session=page)
        detached = client.wait_event('Target.detachedFromTarget', session=page, timeout=6)
        if detached.get('sessionId') != child or detached.get('targetId') != target['targetId']:
            raise ValueError(f'wrong service worker session detached: {detached!r}')
    print('service worker install, claim, transferred port and request policy', flush=True)


def service_retry(client: capture.Cdp) -> None:
    assets = {
        '/owner': ('text/html', b'<!doctype html><link rel=icon href="data:,"><title>Retry</title>'),
        '/plain.js': ('text/plain', b'void 0'),
        '/invalid.js': ('application/javascript', b'if ('),
        '/reject.js': ('application/javascript', b"""
            self.oninstall = event => event.waitUntil(Promise.reject('declined'));
        """),
        '/worker.js': ('application/javascript', b"""
            let installed = false;
            self.oninstall = event => event.waitUntil(new Promise(resolve => {
                setTimeout(() => { installed = true; resolve(); }, 10);
            }));
            self.onmessage = e => e.ports[0].postMessage([installed, e.data]);
        """),
    }
    with application('', assets=assets) as (menu, requests, _, _), capture.visit(client, menu.removesuffix('menu') + 'owner') as page:
        result = client.evaluate(page, """(async () => {
            const trace = [];
            const sw = navigator.serviceWorker;
            const ready = sw.ready;
            const refused = async (url, options) => {
                try { await sw.register(url, options); return 'unexpected'; } catch (e) { return e.name; }
            };
            trace.push(await refused(location.origin.replace('127.0.0.1', 'localhost') + '/foreign.js'));
            trace.push(await refused('/own.js', { scope: location.origin.replace('127.0.0.1', 'localhost') + '/' }));
            trace.push(await refused('/missing.js'));
            trace.push(await refused('/plain.js'));
            trace.push(await refused('/invalid.js'));
            const rejected = await sw.register('/reject.js');
            const installing = rejected.installing;
            if (installing && installing.state !== 'redundant') {
                await new Promise(resolve => {
                    installing.onstatechange = () => { if (installing.state === 'redundant') resolve(); };
                });
            }
            trace.push([installing?.state, rejected.active === null]);
            const registered = await sw.register('/worker.js');
            const registration = await ready;
            const channel = new MessageChannel();
            const reply = new Promise(resolve => channel.port1.onmessage = e => {
                channel.port1.close();
                resolve(e.data);
            });
            registration.active.postMessage('again', [channel.port2]);
            trace.push([registered === registration, await reply, sw.controller === null]);
            return JSON.stringify(trace);
        })().catch(e => String(e))""", timeout=10)
        expected = ['SecurityError', 'SecurityError', 'TypeError', 'SecurityError', 'TypeError',
                    ['redundant', True], [True, [True, 'again'], True]]
        if not isinstance(result, str) or json.loads(result) != expected:
            raise ValueError(f'wrong registration outcome: {result!r}')
        expect_paths(requests, '/owner', '/missing.js', '/plain.js', '/invalid.js', '/reject.js', '/worker.js')
        if not requests.empty():
            raise ValueError('unexpected registration request')
    print('service worker registration rejection, state changes and retry', flush=True)


def service_module(client: capture.Cdp) -> None:
    assets = {
        '/desk/start': ('text/html', b'<!doctype html><link rel=icon href=data:,><title>Desk</title>'),
        '/desk/wrong.js': ('application/javascript', b"import './plain.js'"),
        '/desk/plain.js': ('text/plain', b'export const value=3'),
        '/desk/broken.js': ('application/javascript', b"import './invalid.js'"),
        '/desk/invalid.js': ('application/javascript', b'export const'),
        '/desk/async.js': ('application/javascript', b"import './deferred.js'"),
        '/desk/deferred.js': ('application/javascript', b"await Promise.resolve()"),
        '/desk/throws.js': ('application/javascript', b"throw new Error('no install')"),
        '/desk/totals.js': ('application/javascript', b"""
            globalThis.loaded = (globalThis.loaded ?? 0) + 1;
            export const total = entries => entries.reduce((sum, value) => sum + value, 0);
            export const dependency = new URL(import.meta.url).pathname;
        """),
        '/desk/worker.js': ('application/javascript', b"""
            import { total, dependency } from './totals.js';
            import './totals.js';
            let installed = false;
            self.oninstall = event => event.waitUntil(Promise.resolve().then(() => { installed = true; }));
            self.onactivate = event => event.waitUntil(clients.claim());
            self.onmessage = event => event.ports[0].postMessage([
                total(event.data), installed, self.loaded, this === undefined, typeof document,
                new URL(import.meta.url).pathname, dependency, new URL(registration.scope).pathname
            ]);
        """),
    }
    with application('', assets=assets) as (menu, requests, _, _), capture.visit(client, menu.removesuffix('menu') + 'desk/start') as page:
        result = client.evaluate(page, """(async () => {
            const sw = navigator.serviceWorker;
            const ready = sw.ready;
            const trace = [];
            for (const name of ['wrong', 'broken', 'async', 'throws']) {
                try { await sw.register(name+'.js', {type:'module'}); return 'accepted ' + name; }
                catch (e) { trace.push(e.name); }
            }
            const installed = await sw.register('worker.js', {type:'module'});
            const live = await ready;
            if (!sw.controller) await new Promise(resolve => sw.oncontrollerchange = resolve);
            const channel = new MessageChannel();
            const reply = new Promise(resolve => channel.port1.onmessage = e => {
                channel.port1.close(); resolve(e.data);
            });
            live.active.postMessage([11, 15, 21], [channel.port2]);
            trace.push(installed === live, sw.controller === live.active, await reply);
            return JSON.stringify(trace);
        })().catch(e => String(e))""", timeout=12)
        expected = ['TypeError', 'TypeError', 'TypeError', 'TypeError', True, True,
                    [47, True, 1, True, 'undefined', '/desk/worker.js', '/desk/totals.js', '/desk/']]
        if not isinstance(result, str) or result != json.dumps(expected, separators=(',', ':')):
            raise ValueError(f'wrong module registration or response: {result!r}')
        expect_paths(requests, '/desk/start', '/desk/wrong.js', '/desk/plain.js', '/desk/broken.js',
                     '/desk/invalid.js', '/desk/async.js', '/desk/deferred.js',
                     '/desk/throws.js', '/desk/worker.js', '/desk/totals.js')
        if not requests.empty():
            raise ValueError('duplicate service module request')
    print('service module graph, MIME, syntax, async and evaluation errors, registration retry, claim and port reply', flush=True)


def worker_channel(client: capture.Cdp) -> None:
    assets = {
        '/channel': ('text/html', b'<!doctype html><link rel=icon href="data:,"><title>Port</title>'),
        '/return.js': ('application/javascript', b"""
            const channel = new MessageChannel();
            channel.port1.onmessage = e => {
                channel.port1.postMessage({reply: e.data, context: name});
                channel.port1.close();
            };
            channel.port1.postMessage([1, 'chai']);
            postMessage('take this', [channel.port2]);"""),
        '/channel.js': ('application/javascript', b"""
            self.onmessage = event => {
                const [port] = event.ports;
                const reply = ['connected', event.data, event.ports.length, port instanceof MessagePort];
                port.onmessage = message => {
                    port.postMessage([message.data, self.name]);
                    if (message.data === 'done') { port.close(); self.postMessage('complete'); }
                };
                port.postMessage(reply);
            };"""),
    }
    with application('', assets=assets) as (menu, requests, _, _), capture.visit(client, menu.removesuffix('menu') + 'channel') as page:
        text(client, page, """
            window.agent = new Worker('/channel.js', {name:'bridge'});
            window.log = [];
            window.state = 'pending';
            const channel = new MessageChannel();
            window.received = new Promise(resolve => {
                let complete = false;
                function settle() {
                    if (complete && log.length === 3) {
                        channel.port1.close();
                        state = JSON.stringify(log);
                        resolve(state);
                    }
                }
                agent.onmessage = e => {complete = e.data === 'complete'; settle();};
                agent.onerror = () => {state = 'failed'; resolve(state);};
                channel.port1.onmessage = e => {
                    log.push(e.data);
                    if (log.length === 2) channel.port1.postMessage('done');
                    settle();
                };
                channel.port1.postMessage([4, 2]);
                agent.postMessage({key:'tea'}, [channel.port2]);
            }); 'pending'""")
        expected = [['connected', {'key': 'tea'}, 1, True], [[4, 2], 'bridge'], ['done', 'bridge']]
        result = client.evaluate(page, 'window.received', timeout=6)
        if not isinstance(result, str) or json.loads(result) != expected:
            raise ValueError(f'wrong transferred port records: {result}')
        text(client, page, "agent.terminate(); 'stopped'")
        expect_paths(requests, '/channel', '/channel.js')
        if not requests.empty():
            raise ValueError('unexpected request during worker channel exchange')
        text(client, page, """
            window.agent = new Worker('/return.js', {name:'counter'});
            window.received = new Promise(resolve => {
                agent.onerror = () => resolve('failed');
                agent.onmessage = e => {
                    const [port] = e.ports;
                    const messages = [e.data, e.ports.length, port instanceof MessagePort];
                    port.onmessage = item => {
                        messages.push(item.data);
                        if (messages.length === 4) port.postMessage(91);
                        if (messages.length === 5) { port.close(); resolve(JSON.stringify(messages)); }
                    };
                };
            }); 'pending'""")
        expected_return = ['take this', 1, True, [1, 'chai'], {'reply': 91, 'context': 'counter'}]
        result = client.evaluate(page, 'window.received', timeout=6)
        if not isinstance(result, str) or json.loads(result) != expected_return:
            raise ValueError(f'wrong returned worker port response: {result}')
        text(client, page, "agent.terminate(); 'stopped'")
        expect_paths(requests, '/return.js')
        if not requests.empty():
            raise ValueError('unexpected request during return port exchange')
    print('worker channel preserved queued records, replies and port close in both directions', flush=True)


def worker_target(client: capture.Cdp) -> None:
    script = b"""self.counter = 10;
        postMessage([self.name, navigator.userAgent, typeof document]);
        onmessage = e => postMessage(counter + e.data);"""
    assets = {
        '/menu': ('text/html', b'<!doctype html><link rel=icon href="data:,"><title>Worker</title>'),
        '/worker.js': ('application/javascript', script),
    }
    with application('', assets=assets) as (menu, requests, _, _), capture.visit(client, menu) as page:
        frame = client.send('Page.getFrameTree', session=page)['frameTree']['frame']['id']
        user_agent = text(client, page, 'navigator.userAgent')
        url = menu.removesuffix('menu') + 'worker.js'
        client.send('Target.setDiscoverTargets', {'discover': True, 'filter': [{'type': 'worker'}, {'exclude': True}]})
        client.send('Target.setAutoAttach', {
            'autoAttach': True, 'flatten': True, 'waitForDebuggerOnStart': True,
            'filter': [{'type': 'worker'}, {'exclude': True}],
        }, session=page)
        text(client, page, """window.tape = [];
            window.agent = new Worker('/worker.js', {name: 'leaf'});
            window.ready = new Promise(resolve => {
                agent.onmessage = e => {
                    tape.push(e.data);
                    if (tape.length === 2) resolve(JSON.stringify(tape));
                };
                agent.onerror = () => resolve('failed');
            });
            agent.postMessage(3); 'pending'""")
        event = client.wait_event('Target.attachedToTarget', session=page, timeout=6)
        child, info = event['sessionId'], event['targetInfo']
        created = client.wait_event('Target.targetCreated', timeout=6)['targetInfo']
        if created['type'] != 'worker' or created['targetId'] != info['targetId']:
            raise ValueError(f'wrong worker discovery event: {created}')
        expected = {'type': 'worker', 'title': 'leaf', 'url': url, 'attached': True,
                    'parentId': frame, 'parentFrameId': frame, 'canAccessOpener': False}
        if (not child or child == page or not info['targetId'] or info['targetId'] == frame
                or not expected.items() <= info.items() or event['waitingForDebugger'] is not True
                or info not in client.send('Target.getTargets')['targetInfos']):
            raise ValueError(f'wrong worker attachment or discovery: {event}')
        if text(client, page, 'JSON.stringify(tape)') != '[]':
            raise ValueError('worker ran before debugger release')
        client.send('Runtime.enable', session=child)
        client.send('Network.enable', session=child)
        client.send('Network.setUserAgentOverride', {
            'userAgent': 'pinned-worker-client', 'platform': 'Linux', 'acceptLanguage': 'en-US',
        }, session=child)
        client.send('Target.setAutoAttach', {
            'autoAttach': True, 'flatten': True, 'waitForDebuggerOnStart': False,
        }, session=child)
        client.send('Runtime.runIfWaitingForDebugger', session=child)
        context = client.wait_event('Runtime.executionContextCreated', session=child, timeout=6)['context']
        if not context['uniqueId'] or not context['id'] or context['origin'] != url or context['name'] != 'leaf':
            raise ValueError(f'wrong worker context: {context}')
        messages = client.evaluate(page, 'window.ready', timeout=6)
        if not isinstance(messages, str) or json.loads(messages) != [['leaf', user_agent, 'undefined'], 13]:
            raise ValueError(f'wrong messages from resumed worker: {messages}')
        observed = text(client, child, 'JSON.stringify([self.name, location.pathname, ++counter, typeof document])')
        if json.loads(observed) != ['leaf', '/worker.js', 11, 'undefined'] or text(client, page, 'typeof counter') != 'undefined':
            raise ValueError(f'wrong worker evaluation context: {observed}')
        text(client, page, "agent.terminate(); 'done'")
        detached = client.wait_event('Target.detachedFromTarget', session=page, timeout=6)
        destroyed = client.wait_event('Target.targetDestroyed', timeout=6)
        if (destroyed.get('targetId') != info['targetId'] or detached.get('sessionId') != child or detached.get('targetId') != info['targetId']
                or any(t['targetId'] == info['targetId'] for t in client.send('Target.getTargets')['targetInfos'])):
            raise ValueError(f'worker still attached: {detached}')
        try:
            client.send('Runtime.enable', session=child)
        except CdpError as error:
            if error.error.get('code') != -32001:
                raise
        else:
            raise ValueError('terminated worker session accepted a command')
        client.send('Target.setDiscoverTargets', {'discover': False})
        expect_paths(requests, '/menu', '/worker.js')
    print('worker target paused, resumed, evaluated in isolation and detached', flush=True)


def dedicated_worker(client: capture.Cdp) -> None:
    def wait_for(page: str, expected: list[object]) -> None:
        expression = f"""new Promise(resolve => {{
            const source = window.agent;
            const done = () => {{
                if (tape.length < {len(expected)} && !tape.includes('failed')) return;
                source.removeEventListener('message', done);
                source.removeEventListener('error', done);
                resolve(JSON.stringify(tape));
            }};
            source.addEventListener('message', done);
            source.addEventListener('error', done);
            done();
        }})"""
        result = client.send('Runtime.evaluate', {'expression': expression, 'returnByValue': True, 'awaitPromise': True},
                             session=page, timeout=6)
        value = result.get('result', {}).get('value')
        if 'exceptionDetails' in result or not isinstance(value, str) or json.loads(value) != expected:
            raise ValueError(f'wrong dedicated worker messages: {result!r}')

    assets = {
        '/dedicated': ('text/html', b"""<!doctype html><title>Agent</title>
            <script>window.tape = [];
            function openWorker(url) {
                const agent = new Worker(url, {name: 'tea'});
                agent.onmessage = e => tape.push(e.data);
                agent.onerror = e => { e.preventDefault(); tape.push('failed'); };
                return agent;
            }
            window.agent = openWorker('/echo.js?name=tea');
            agent.postMessage({values: ['Jasmine', 3]});
            agent.postMessage(7);</script>"""),
        '/html.js': ('text/html', b"postMessage('wrong MIME type')"),
        '/invalid.js': ('application/javascript', b"if ("),
        '/echo.js?name=tea': ('application/javascript', b"""
            self.postMessage([name, location.pathname, location.search, typeof document,
                self instanceof DedicatedWorkerGlobalScope]);
            self.onmessage = e => {
                const value = e.data;
                if (value === 'timer') {
                    setTimeout(() => postMessage('ticked'), 30);
                } else if (value === 'close') {
                    postMessage('closing');
                    close();
                } else {
                    Promise.resolve().then(() => postMessage(value));
                }
            };"""),
    }
    header = ['tea', '/echo.js', '?name=tea', 'undefined', True]
    received = [header, {'values': ['Jasmine', 3]}, 7]
    with application('', assets=assets) as (menu, requests, _, _), application('') as (other, refused, _, _):
        with capture.visit(client, menu.removesuffix('/menu') + '/dedicated') as page:
            wait_for(page, received)
            text(client, page, "agent.postMessage('timer');'waiting'")
            wait_for(page, [*received, 'ticked'])
            text(client, page, "agent.postMessage('close');'closing'")
            wait_for(page, [*received, 'ticked', 'closing'])

            expect_paths(requests, '/dedicated', '/echo.js?name=tea')
            text(client, page, "agent.terminate(); window.tape=[]; window.agent=openWorker('/echo.js?name=tea'); 'again'")
            wait_for(page, [header])
            text(client, page, "agent.terminate();agent.postMessage('gone');'done'")
            text(client, page, "window.agent=openWorker('/missing-worker.js');'next'")
            wait_for(page, [header, 'failed'])
            expect_paths(requests, '/echo.js?name=tea', '/missing-worker.js')
            for rejected in ('/html.js', '/invalid.js'):
                text(client, page, f"window.tape=[]; window.agent=openWorker({json.dumps(rejected)});'pending'")
                wait_for(page, ['failed'])
                expect_paths(requests, rejected)
            for expression in ("agent.postMessage('x'.repeat(4097))",
                               "agent.postMessage(2, [new MessageChannel().port1, new MessageChannel().port1])",
                               "for(let i=0;i<17;i++) agent.postMessage(i)"):
                text(client, page, "window.tape=[]; window.agent=openWorker('/echo.js?name=tea');"
                     + expression + ";'overflow'")
                wait_for(page, ['failed'])
            text(client, page, """
                window.tape = [];
                window.agent = openWorker('/echo.js?name=tea');
                agent.terminate();
                agent = openWorker('/echo.js?name=tea');
                agent.postMessage('after restart'); 'done'""")
            wait_for(page, [header, 'after restart'])
            expect_paths(requests, '/echo.js?name=tea')
            target = other.removesuffix('/menu') + '/echo.js?name=tea'
            text(client, page, f"agent.terminate(); window.tape=[]; window.agent=openWorker({json.dumps(target)});'next'")
            wait_for(page, ['failed'])
        if not requests.empty() or not refused.empty():
            raise ValueError('unexpected worker fetch')


def socket_finished(client: capture.Cdp, page: str, expected: list[object]) -> None:
    script = """new Promise(resolve => {
        const done = () => resolve(JSON.stringify(window.tape));
        if (channel.readyState === WebSocket.CLOSED) done();
        else channel.addEventListener('close', done, {once: true});
    })"""
    result = client.send('Runtime.evaluate', {'expression': script, 'returnByValue': True, 'awaitPromise': True},
                         session=page, timeout=6)
    value = result.get('result', {}).get('value')
    if 'exceptionDetails' in result or not isinstance(value, str) or json.loads(value) != expected:
        raise ValueError(f'wrong socket events: {result!r}')


def socket_echo(client: capture.Cdp, page: str, peer: socket_fixture.Peer) -> None:
    started = text(client, page, """
        window.tape = [];
        window.channel = new WebSocket('ws://' + location.host + '/room?table=1');
        channel.binaryType = 'arraybuffer';
        channel.onopen = () => {
            tape.push('open', channel.readyState);
            channel.send('prêts');
            channel.send(new Uint8Array([0, 254, 255]));
            tape.push(channel.bufferedAmount);
        };
        channel.onmessage = e => {
            if (typeof e.data === 'string') tape.push(e.data);
            else {
                tape.push(Array.from(new Uint8Array(e.data)));
                channel.close(3000, 'bye');
            }
        };
        channel.onclose = e => tape.push('closed', e.code, e.reason, e.wasClean,
            channel.readyState, channel.bufferedAmount);
        channel.onerror = () => tape.push('error');
        JSON.stringify([channel.readyState, document.cookie])
    """)
    if json.loads(started) != [0, '']:
        raise ValueError(f'wrong initial state or exposed HttpOnly cookie: {started}')
    socket_finished(client, page, ['open', 1, 9, 'prêts', [0, 254, 255], 'closed', 3000, 'bye', True, 3, 0])
    peer.check([(0x81, 'prêts'.encode()), (0x82, b'\x00\xfe\xff'), (0x8a, b'q'), (0x88, b'\x0b\xb8bye')])


def socket_exchange(client: capture.Cdp) -> None:
    peer = socket_fixture.Peer()

    with application(ANSWER, sockets=peer) as (menu, requests, _, _), application(ANSWER) as (other, second, _, _):
        url = menu.removesuffix('/menu') + '/basket'
        with capture.visit(client, url) as page:
            expect_paths(requests, '/basket')
            socket_echo(client, page, peer)
            expect_paths(requests, '/room?table=1')

            for path, count, size in (('/limit', 16, 4096), ('/overflow', 17, 1), ('/overflow', 1, 4097)):
                text(client, page, f"""
                    window.tape = [];
                    window.channel = new WebSocket('ws://' + location.host + '{path}');
                    channel.onopen = () => {{
                        tape.push('open');
                        channel.send('x'.repeat({size}));
                        for (let i = 1; i < {count}; ++i) channel.send(String(i));
                    }};
                    channel.onerror = () => tape.push('error');
                    channel.onclose = e => tape.push('closed', e.code, e.wasClean);
                    'scheduled'
                """)
                if path == '/limit':
                    socket_finished(client, page, ['open', 'closed', 1014, True])
                    peer.check([(0x81, b'x' * size), *((0x81, str(i).encode()) for i in range(1, count)),
                                (0x88, b'\x03\xf6')])
                else:
                    socket_finished(client, page, ['open', 'error', 'closed', 1006, False])
                    peer.check([])
                expect_paths(requests, path)

            def attempt(target: str) -> None:
                result = text(client, page, f"""
                    window.tape = [];
                    window.channel = new WebSocket({json.dumps(target.replace('http:', 'ws:', 1))});
                    channel.onerror = () => tape.push('error');
                    channel.onclose = e => tape.push('closed', e.code, e.wasClean);
                    String(channel.readyState)
                """)
                if result != '0':
                    raise ValueError(f'unexpected initial state: {result}')

            root = menu.removesuffix('/menu')
            attempt(root + '/denied')
            socket_finished(client, page, ['error', 'closed', 1006, False])
            expect_paths(requests, '/denied')
            peer.check([])
            attempt(other.removesuffix('/menu') + '/denied')
            socket_finished(client, page, ['error', 'closed', 1006, False])
            if not second.empty() or not requests.empty():
                raise ValueError('off-origin socket escaped confinement')
            attempt(root + '/pending')
            if not peer.accepted.wait(timeout=5):
                raise ValueError('no pending handshake')
            if text(client, page, 'channel.close(); String(channel.readyState)') != '2':
                raise ValueError('close during the handshake did not enter CLOSING')
            socket_finished(client, page, ['error', 'closed', 1006, False])
            expect_paths(requests, '/pending')
            peer.check([])
            peer.accepted.clear()
            attempt(root + '/pending')
            if not peer.accepted.wait(timeout=5):
                raise ValueError('no pending handshake before tab close')
        expect_paths(requests, '/pending')
        peer.check([])
        if not second.empty() or not requests.empty():
            raise ValueError('unexpected socket request')
        print('WebSocket upgrade, fragmented echo, binary, close, refusal, cancellation and tab teardown', flush=True)


def socket_failure(client: capture.Cdp) -> None:
    with application(ANSWER) as (menu, requests, _, _), capture.visit(client, menu) as page:
        if requests.get(timeout=5)[0] != '/menu':
            raise ValueError('missing socket test document')
        observed = text(client, page, """
            let socketEvents = [];
            let socket = new WebSocket('ws://' + location.host + '/test', 'order');
            try { socket.send('connecting') } catch (error) { socketEvents.push(error.name); }
            socket.onopen = () => socketEvents.push('open');
            socket.onerror = () => socketEvents.push('error');
            socket.onclose = e => {
                socketEvents.push('close', e.code, e.wasClean, socket.readyState);
                socket.send('closed');
                socket.close();
                let other = new WebSocket('ws://' + location.host + '/other');
                other.onerror = () => socketEvents.push('error');
                other.onclose = event => {
                    socketEvents.push('close', event.code, event.wasClean, other.readyState);
                    fetch('/callback');
                };
                other.close();
                socketEvents.push(other.readyState);
                other.send('closing');
            };
            String(socket.readyState)
        """)
        if observed != '0':
            raise ValueError(f'unexpected initial socket state {observed}')
        if requests.get(timeout=5)[0] != '/callback':
            raise ValueError('expected only the callback request after the socket closed')
        events = text(client, page, "socketEvents.join(',')")
        if events != 'InvalidStateError,error,close,1006,false,3,2,error,close,1006,false,3' or not requests.empty():
            raise ValueError(f'unexpected socket events or network request: {events}')
        print('socket failed asynchronously without a direct request', flush=True)


def media_surface(client: capture.Cdp) -> None:
    with application(ANSWER) as (menu, _, _, _), capture.visit(client, menu) as page:
        source = """(() => {
            if (!isSecureContext) return 'insecure test origin';
            const exposed = Object.getOwnPropertyNames(globalThis).filter(name =>
                /^(RTC|webkitRTC|SFrame)/.test(name) ||
                ['MediaDevices', 'CanvasCaptureMediaStreamTrack', 'KeyFrameRequestEvent', 'MediaRecorder'].includes(name));
            for (const name of ['mediaDevices', 'getUserMedia', 'webkitGetUserMedia'])
                if (name in navigator) exposed.push('navigator.' + name);
            if ('captureStream' in HTMLCanvasElement.prototype) exposed.push('canvas.captureStream');
            if (exposed.length) return exposed.sort().join(',');
            const video = document.createElement('video');
            return video instanceof HTMLVideoElement && typeof video.play === 'function'
                && typeof Audio === 'function' && typeof MediaStream === 'function'
                && typeof AudioContext === 'function' && typeof MediaSource === 'function'
                && typeof navigator.mediaCapabilities.decodingInfo === 'function'
                ? 'retained' : 'missing media binding';
        })()"""
        observed = text(client, page, source)
        if observed != 'retained':
            raise ValueError(f'wrong media surface on loopback: {observed}')
        print('secure context has playback bindings without capture or WebRTC entry points', flush=True)


def margins(client: capture.Cdp) -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        (root / 'margin.html').write_text('<!doctype html><body></body>')
        with capture.serve(root) as origin, capture.visit(client, origin + '/margin.html') as page:
            result = json.loads(text(client, page, MARGIN_CASES.read_text(encoding='utf-8')))
            expected = {
                'samples': [
                    ['none', 'none', 10, 7, 11],
                    ['block-start', 'block-start', 0, 7, 11],
                    ['block-end', 'block-end', 10, 7, 0],
                    *[['block', 'block', 0, 7, 0]] * 3,
                    ['none', 'none', 10, 7, 11],
                ],
                'invalid': [],
                'collapsed': [[9, 12], [33, 42], [9, 12]],
            }
            if result != expected:
                raise ValueError(f'unexpected margin-trim parsing or layout {result!r}')
            print('block trimming preserved sibling gaps and restored collapsed margins', flush=True)


def geometry(client: capture.Cdp) -> None:
    with application(ANSWER) as (url, _, _, _), capture.visit(client, url.removesuffix('menu') + 'geometry') as page:
        def resize(width: int, height: int) -> None:
            client.send('Emulation.setDeviceMetricsOverride',
                        {'width': width, 'height': height, 'deviceScaleFactor': 1, 'mobile': False}, session=page)

        original = screenshot(client, page)
        resize(1, 1)
        try:
            screenshot(client, page)
            raise ValueError('tiny overflowing viewport unexpectedly fit')
        except CdpError as error:
            if not error.unsupported_capture:
                raise
        resize(800, 600)
        if screenshot(client, page) != original:
            raise ValueError('viewport did not recover after refused resize')
        root = client.send('DOM.getDocument', {'depth': 0}, session=page)['root']['nodeId']
        node = client.send('DOM.querySelector', {'nodeId': root, 'selector': '#words'}, session=page)['nodeId']

        described = client.send('DOM.describeNode', {'nodeId': node, 'depth': 1}, session=page)['node']
        child, = described['children']
        if child['nodeType'] != 3 or child['nodeValue'] != 'one two three four':
            raise ValueError(f'wrong inline text {child!r}')

        def quads() -> list[list[float]]:
            element = {'backendNodeId': described['backendNodeId']}
            actual = client.send('DOM.getContentQuads', element, session=page)['quads']
            selector = {'backendNodeId': child['backendNodeId']}
            content = client.send('DOM.getContentQuads', selector, session=page)['quads']
            script = """(() => {
                const span = document.querySelector('#words'), range = document.createRange();
                range.selectNodeContents(span.firstChild);
                return [span, range].map(source => Array.from(source.getClientRects(),
                    r => [r.left,r.top,r.right,r.top,r.right,r.bottom,r.left,r.bottom]));
            })()"""
            expected = json.loads(text(client, page, f'JSON.stringify({script})'))
            if expected != [actual, content] or bool(actual) != bool(content):
                raise ValueError(f'wrong fragments {actual!r} {content!r} {expected!r}')
            return actual

        anchor = client.send('DOM.querySelector', {'nodeId': root, 'selector': '#anchor'}, session=page)['nodeId']

        def check_anchor(top: int) -> None:
            actual = client.send('DOM.getContentQuads', {'nodeId': anchor}, session=page)['quads']
            if actual != [[11, top, 46, top, 46, top + 27, 11, top + 27]]:
                raise ValueError(f'wrong absolute coordinates {actual!r}')

        check_anchor(300)
        first = quads()
        if len(first) != 4 or any(a[1] + 30 != b[1] for a, b in zip(first, first[1:])):
            raise ValueError(f'wrong line spacing {first!r}')
        if any(line[0] != 0 or not 0 < line[2] <= 60 or line[5] - line[1] != 20 for line in first):
            raise ValueError(f'expected multiple lines {first!r}')
        text(client, page, "scrollTo(0, 40); 'scrolled'")
        check_anchor(260)
        moved = quads()
        if moved != [[v - 40 if i % 2 else v for i, v in enumerate(line)] for line in first]:
            raise ValueError('fragment offsets changed after scroll')
        text(client, page, "document.getElementById('words').style.display='none'; 'hidden'")
        if quads():
            raise ValueError('hidden node has content quads')
        print('recovered viewport and matched', len(first), 'inline fragments before and after scroll', flush=True)
        colors = json.loads(text(client, page, """JSON.stringify((() => {
            const sample = document.body.appendChild(document.createElement('div'));
            function color(value) {
                sample.style.color = value;
                return getComputedStyle(sample).color;
            }
            return ['light', 'dark'].map(scheme => {
                sample.style.colorScheme = scheme;
                const canvas = color('Canvas');
                return color('ActiveCaption') === canvas && color('CanvasText') !== canvas;
            });
        })())"""))
        if colors != [True, True]:
            raise ValueError(f'wrong ActiveCaption color in light or dark mode {colors!r}')
        print('ActiveCaption matched Canvas in light and dark styles', flush=True)


def properties(client: capture.Cdp) -> None:
    with application(ANSWER) as (menu, _, _, _), capture.visit(client, menu.removesuffix('menu') + 'basket') as page:
        source = r"""document.cookie='hidden=\ud800; Path=/';
            localStorage.setItem('tea','π');localStorage.setItem('\ud800','\udfff');
            const names = Object.keys(localStorage);
            [localStorage.missing === undefined, localStorage.tea === 'π',
             localStorage['\ud800'] === '\udfff', names.length === 2 && names[0] === localStorage.key(0)
                && names[1] === localStorage.key(1) && names.sort().join() === 'tea,\ud800'].join()"""
        observed = text(client, page, source)
        if observed != 'true,true,true,true':
            raise ValueError(f'expected missing, named, surrogate and enumeration, got {observed!r}')
        cookies = client.send('Network.getCookies', {'urls': [menu]}, session=page)['cookies']
        if [(item['name'], item['value'], item['httpOnly']) for item in cookies] != [('hidden', 'yes', True)]:
            raise ValueError('malformed script cookie overwrote the HttpOnly cookie')
        print('named reads, enumeration and cookie conversion passed', flush=True)


def profile(client: capture.Cdp) -> None:
    def expect(page: str, source: str, expected: str) -> None:
        actual = text(client, page, source)
        if actual != expected:
            raise ValueError(f'{source}: got {actual!r}, expected {expected!r}')

    with application(ANSWER) as (menu, requests, _, _):
        url = menu.removesuffix('menu') + 'basket'
        with capture.visit(client, url) as first, capture.visit(client, url) as sibling:
            expect(first, "saved+'|'+localStorage.length", 'null||0')
            expect(sibling, "saved+'|'+localStorage.length", 'null||0')
            expect(first, """document.cookie='hidden=no; Path=/';document.cookie='basket=one; Path=/basket';
                localStorage.setItem('tea','π');localStorage.setItem('','');
                localStorage.key(0)+'|'+localStorage.key(1)+'|'+localStorage.key(2)""", 'tea||null')
            expect(sibling, """localStorage.getItem('tea')+'|'+localStorage.getItem('')+'|'+document.cookie""",
                   'π||basket=one')
            cookies = client.send('Network.getCookies', {'urls': [url]}, session=sibling)['cookies']
            fields = sorted((item['name'], item['value'], item['httpOnly']) for item in cookies)
            if fields != [('basket', 'one', False), ('hidden', 'yes', True)]:
                raise ValueError(f'cookie policy mismatch {fields!r}')
            expect(sibling, r"""localStorage.removeItem('');localStorage.setItem('tea','two');
                localStorage.setItem('\ud800','\udfff');''+localStorage.length""", '2')
            expect(first, r"""''+(localStorage.getItem('\ud800')==='\udfff')""", 'true')
            client.send('Page.reload', session=first)
            expect(first, 'saved', 'two|basket=one')
            if [requests.get(timeout=5)[0] for _ in range(3)] != ['/basket'] * 3 or not requests.empty():
                raise ValueError('unexpected profile navigation')
            with application(ANSWER) as (other, _, _, _), capture.visit(client, other.removesuffix('menu') + 'basket') as page:
                expect(page, "saved+'|'+localStorage.length", 'null|basket=one|0')
            with capture.visit(client, 'data:text/html,<title>Opaque</title>') as page:
                expect(page, "document.title+'|'+document.URL", 'Opaque|data:text/html,<title>Opaque</title>')
                expect(page, "try{localStorage.length+''}catch(e){e.name}", 'SecurityError')
            expect(first, """document.cookie='basket=; Path=/basket; Max-Age=0';localStorage.clear();
                ''+localStorage.length""", '0')
            expect(sibling, """document.cookie+'|'+localStorage.getItem('tea')+'|'+localStorage.length""", '|null|0')
            print('cross-tab storage, reload, port isolation and HttpOnly protection passed', flush=True)


@contextmanager
def native_process(
    browser: Native, *options: str, environment: dict[str, str] | None = None,
) -> Iterator[tuple[subprocess.Popen[bytes], int]]:
    if isinstance(browser, Window):
        with window_process(browser.binary, browser.tools, *options, environment=environment) as (process, fd, _, _):
            yield process, fd
    else:
        with browser_process([browser, '--headless', *options, 'about:blank'], environment) as child:
            yield child


def native_endpoint(browser: Native, process: subprocess.Popen[bytes], fd: int) -> str:
    return desktop_endpoint(process, fd) if isinstance(browser, Window) else local.endpoint(process, fd)


@contextmanager
def running(
    browser: Native, profile: Path | None = None, *, extensions: tuple[Path, ...] = (),
) -> Iterator[tuple[subprocess.Popen[bytes], capture.Cdp]]:
    options = [] if profile is None else [f'--user-data-dir={profile}']
    if extensions:
        options.append('--load-extension=' + ','.join(map(str, extensions)))
    with native_process(browser, '--remote-debugging-address=127.0.0.1', '--remote-debugging-port=0', *options) as (process, fd):
        client = capture.Cdp(native_endpoint(browser, process, fd))
        try:
            yield process, client
        finally:
            client.close()


@contextmanager
def browser_process(
    command: list[str | Path], environment: dict[str, str] | None = None,
) -> Iterator[tuple[subprocess.Popen[bytes], int]]:
    with tempfile.TemporaryFile() as log, subprocess.Popen(
        command, env=environment, stdin=subprocess.DEVNULL, stderr=log, start_new_session=True,
    ) as process:
        try:
            yield process, log.fileno()
        finally:
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    pass
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            process.wait()
            if process.returncode:
                log.seek(0)
                sys.stderr.buffer.write(log.read(4096))


@contextmanager
def connected(browser: Native, profile: Path | None = None, *, extensions: tuple[Path, ...] = ()) -> Iterator[capture.Cdp]:
    with running(browser, profile, extensions=extensions) as (process, client):
        yield client
        client.send('Browser.close')
        if process.wait(timeout=10):
            raise RuntimeError('browser failed during shutdown')
        print('closed')


def accessible_controls(client: capture.Cdp) -> None:
    html = b"""<!doctype html><title>Controls</title><link rel=icon href=data:,>
    <label for=field>Name</label><input id=field>
    <button id=submit onclick="if(event.isTrusted)this.innerText='Sent'">Submit</button>
    <button hidden>Hidden</button>
    <div id=measure style="position:absolute;left:10px;top:100px;width:50px;height:20px;
        margin:7px;border:2px solid;padding:3px"></div>"""
    with application('', assets={'/menu': ('text/html', html)}) as (url, _, _, _), capture.visit(client, url) as page:
        def tree(**options: object) -> list[dict]:
            return client.send('Accessibility.getFullAXTree', options, session=page)['nodes']

        def named(nodes: list[dict], role: str, name: str) -> dict:
            match, = [node for node in nodes if node.get('role', {}).get('value') == role
                      and node.get('name', {}).get('value') == name and not node['ignored']]
            return match

        client.send('Accessibility.enable', session=page)
        nodes = tree()
        if nodes[0]['role']['value'] != 'RootWebArea' or any(n.get('name', {}).get('value') == 'Hidden' for n in nodes):
            raise ValueError('incorrect document role or hidden button exposed')
        field = named(nodes, 'textbox', 'Name')
        submit = named(nodes, 'button', 'Submit')
        for node, tag in ((field, 'INPUT'), (submit, 'BUTTON')):
            result = client.send('DOM.describeNode', {'backendNodeId': node['backendDOMNodeId']}, session=page)
            if result['node']['nodeName'] != tag:
                raise ValueError('accessibility node bound to the wrong control')
        text(client, page, "document.body.prepend(document.createElement('span')); 'inserted'")
        obj = client.send('DOM.resolveNode', {'backendNodeId': field['backendDOMNodeId'],
                                             'objectGroup': 'controls'}, session=page)['object']
        call = {'objectId': obj['objectId'], 'returnByValue': True,
                'functionDeclaration': 'function(){return this===document.getElementById("field")}'}
        if obj.get('subtype') != 'node' or client.send('Runtime.callFunctionOn', call, session=page)['result'].get('value') is not True:
            raise ValueError('resolved node is not the live input')
        client.send('Runtime.releaseObjectGroup', {'objectGroup': 'controls'}, session=page)
        try:
            client.send('Runtime.callFunctionOn', call, session=page)
        except CdpError as error:
            if error.error.get('code') != -32000:
                raise
        else:
            raise ValueError('resolved node survived group release')
        root = client.send('DOM.getDocument', session=page)['root']['nodeId']
        target = client.send('DOM.querySelector', {'nodeId': root, 'selector': '#measure'}, session=page)['nodeId']
        model = client.send('DOM.getBoxModel', {'nodeId': target}, session=page)['model']
        for edge, inset in (('margin', 0), ('border', 7), ('padding', 9), ('content', 12)):
            left, top, right, bottom = 10 + inset, 100 + inset, 84 - inset, 144 - inset
            if model[edge] != [left, top, right, top, right, bottom, left, bottom]:
                raise ValueError(f'incorrect {edge} box {model}')
        hidden = client.send('DOM.querySelector', {'nodeId': root, 'selector': '[hidden]'}, session=page)['nodeId']
        try:
            client.send('DOM.getBoxModel', {'nodeId': hidden}, session=page)
        except CdpError as error:
            if error.error.get('code') != -32000:
                raise
        else:
            raise ValueError('hidden control returned a layout box')
        box, = client.send('DOM.getContentQuads', {'backendNodeId': submit['backendDOMNodeId']}, session=page)['quads']
        button = client.send('DOM.getBoxModel', {'backendNodeId': submit['backendDOMNodeId']}, session=page)['model']
        if button['border'] != box:
            raise ValueError(f'button border differs from click quad {button} {box}')
        click(client, page, (box[0] + box[4]) / 2, (box[1] + box[5]) / 2)
        sent = named(tree(), 'button', 'Sent')
        if sent['backendDOMNodeId'] != submit['backendDOMNodeId'] or sent['nodeId'] != submit['nodeId']:
            raise ValueError('renaming the button changed its backend identity')
        text(client, page, "window.original=document.getElementById('field'); original.remove(); 'removed'")
        try:
            detached = client.send('DOM.resolveNode', {'backendNodeId': field['backendDOMNodeId']}, session=page)['object']
        except CdpError as error:
            if error.error.get('code') != -32000:
                raise
        else:
            identity = {'objectId': detached['objectId'], 'returnByValue': True,
                        'functionDeclaration': 'function(){return this===window.original && !this.isConnected}'}
            if client.send('Runtime.callFunctionOn', identity, session=page)['result'].get('value') is not True:
                raise ValueError('removed backend node resolved to another control')
            client.send('Runtime.releaseObject', {'objectId': detached['objectId']}, session=page)
        print('computed label, hidden exclusion, backend identity and trusted activation checked', flush=True)


CONTROL_CASES = {
    Case.ACCESSIBLE_CONTROLS: accessible_controls,
    Case.DETACHED_IMPORT: detached_import,
    Case.OFFLINE_AUDIO: offline_audio,
    Case.REALTIME_AUDIO: realtime_audio,
    Case.DECODE_AUDIO: decode_audio,
    Case.JPEG_IMAGE: lambda client: painted_resource(client, Case.JPEG_IMAGE),
    Case.WEBP: webp,
    Case.INSTRUCTION_FILTERS: instruction_filters,
    Case.PROMISES: promises,
    Case.TAB_TARGETS: tab_targets,
    Case.ISOLATED_WORLD: isolated_world,
    Case.EXTENSION_OPTIONS: lambda client: extension_options(client),
    Case.EXTENSION_POPUP: lambda client: extension_popup(client),
    Case.WORKER_SETTINGS: lambda client: worker_settings(client),
    Case.EXTENSION_SCRIPTING: lambda client: extension_scripting(client),
    Case.EXTENSION_SENDER: lambda client: extension_sender(client),
    Case.EXTENSION_BROADCAST: lambda client: extension_broadcast(client),
    Case.EXTENSION_EXTERNAL: lambda client: extension_external(client),
    Case.EXTENSION_RULES: lambda client: extension_rules(client),
    Case.EXTENSION_OFFSCREEN: lambda client: extension_offscreen(client),
    Case.EXTENSION_ASSETS: lambda client: extension_assets(client),
    Case.EXTENSION_HEADERS: lambda client: extension_headers(client),
    Case.EXTENSION_CALLBACK: lambda client: extension_callback(client),
    Case.EXTENSION_MANAGER: lambda client: extension_manager(client),
    Case.EXTENSION_LOOKUP: lambda client: extension_lookup(client),
    Case.EXTENSION_BADGE: lambda client: extension_badge(client),
    Case.EXTENSION_PORTS: lambda client: extension_ports(client),
    Case.EXTENSION_TABS: lambda client: extension_tabs(client),
    Case.EXTENSION_WORKER: lambda client: extension_worker(client),
    Case.EXTENSION_ACTION: lambda client: extension_action(client),
    Case.EXTENSION_STORAGE: lambda client: extension_storage(client),
    Case.EXTENSION_KEY: lambda client: extension_key(client),
    Case.EXTENSION_INSTALL: lambda client: extension_install(client),
    Case.EXTENSION_LABELS: lambda client: extension_labels(client),
    Case.EXTENSION_RUNTIME: lambda client: extension_runtime(client),
    Case.OBJECT_HANDLES: object_handles,
    Case.CHILD_TREE: child_tree,
    Case.CHILD_NETWORK: child_network,
    Case.CHILD_MISSING: child_missing,
    Case.SCRIPT_LINK: script_link,
    Case.POST: post,
    Case.HTTPS: secure_document,
    Case.SESSION_STORAGE: session_storage,
    Case.WEB_LOCKS: web_locks,
    Case.REMOTE_FRAME: remote_frame,
    Case.REMOTE_PAINT: remote_paint,
    Case.REMOTE_INPUT: remote_input,
    Case.ORIGIN_NAVIGATION: origin_navigation,
    Case.ACTIVATION: activated_navigation,
    Case.WORKER_FETCH: worker_fetch,
    Case.WORKER_MODULE: module_worker,
    Case.SERVICE_REQUEST: service_request,
    Case.SERVICE_RETRY: service_retry,
    Case.SERVICE_MODULE: service_module,
    Case.WASM_PAGE: wasm_navigation,
}


def main() -> None:
    parser = capture.Parser(description=__doc__, allow_abbrev=False, formatter_class=argparse.RawDescriptionHelpFormatter,
                            epilog=f"""Run on Threadripper under agent-admit and cpu-slot, which supplies CPU_SLOT_COUNT.
Set TMPDIR to checkout scratch.
  unshare -Urn python3 -B oracle/harness/engine-page/journey.py --browser ./manganese

Ctrl-C stops the run, closes the browser group and exits by SIGINT (130 in a shell).
A second Ctrl-C forces exit. Restart from the beginning.

{capture.FOOTER}""")
    modules = (Path(__file__), Path(todos.__file__), Path(loupe.__file__), Path(socket_fixture.__file__), Path(__file__).with_name('order.html'), VIEW_EXTENTS, LARGE_ARRAYS, HYPOT, MARGIN_CASES,
               Path(renderer_pool.__file__), Path(local.__file__), local.HERE / 'local.json', Path(capture.__file__),
               local.HERE / 'resources_linux.py', capture.ROOT / 'oracle/launch/cdp.py',
               Path(wasm_page.__file__),
               local.HERE.parent / 'session-storage/restore.py')
    revision = hashlib.sha256(b''.join(module.read_bytes() for module in modules)).hexdigest()[:12]
    version = f'%(prog)s 1 (source sha256 {revision})'
    parser.add_argument('-v', '--version', action='version',
                        version=version + ('\n' + capture.FOOTER if sys.stdout.isatty() else ''))
    renderer_pool.add_limits(parser)
    target = parser.add_mutually_exclusive_group(required=True)
    target.add_argument('--browser', type=Path, action='append', metavar='FILE',
                        help='Manganese executable or direct host launcher')
    target.add_argument('--hydrogen', type=Path, action='append', metavar='FILE',
                        help='verified Hydrogen r2 launcher for ' + ', '.join(CONTROL_CASES))
    parser.add_argument('--window', type=Path, metavar='TOOLS',
                        help='run named cases, TodoMVC or Loupe in a Tinyland window')
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--loupe', type=Path, metavar='DIR', help='exercise the generated Loupe reader and Wasm module')
    mode.add_argument('--todos', type=Path, metavar='DIR', help='exercise the pinned TinySpeedo applications in the live DOM')
    mode.add_argument('--all-cases', action='store_true',
                      help='run every named browser case with a fresh delegated renderer pool per case')
    mode.add_argument('--tinyland', type=Path, nargs=2, metavar=('TOOLS', 'TINYSPEEDO'),
                      help='drive the Wayland window and TodoMVC apps with Tinyland and remote-host')
    mode.add_argument('--background-scripting', action='store_true',
                      help='direct Ladybird scripting control with a background page and host permission')
    mode.add_argument('--background-broadcast', action='store_true',
                      help='direct Ladybird control for delivery to a live package page with a background page')
    mode.add_argument('--background-external', action='store_true',
                      help='direct Ladybird control for external messages with a background page')
    mode.add_argument('--background-headers', action='store_true',
                      help='direct Ladybird control for sent headers with a background page')
    mode.add_argument('--background-callback', action='store_true',
                      help='direct Ladybird control for mixed promise and callback messaging with a background page')
    mode.add_argument('--background-manager', action='store_true',
                      help='direct Ladybird control for opening and focusing an extension tab with a background page')
    mode.add_argument('--background-lookup', action='store_true',
                      help='direct Ladybird control for worker tab lookup with a background page')
    mode.add_argument('--background-badge', action='store_true',
                      help='direct Ladybird control for per-tab action state with a background page')
    mode.add_argument('--background-ports', action='store_true',
                      help='direct Ladybird control for extension ports with a background page')
    mode.add_argument('--background-tabs', action='store_true',
                      help='direct Ladybird control for tab notifications with a background page')
    mode.add_argument('--background-page', action='store_true',
                      help='direct Ladybird control with background.scripts and a page global')
    mode.add_argument('--case', type=Case, choices=Case, default=Case.UNICODE,
                        help='XHR with Greek pi (default) or Latin p, cancellation, tea orders, geometry, margins, trusted keys, text insertion, document scripts, unpacked MV3, local pages, timer services, storage, properties, origins, page turns, awaited evaluations, desktop settings, script, Wasm, media, socket refusal or unsupported navigation and capture')
    if not sys.argv[1:]:
        parser.print_help()
        return
    args = parser.parse_args()
    selected = args.browser or args.hydrogen
    if len(selected) != 1:
        parser.error('supply one browser executable')
    if args.window and (args.hydrogen or args.tinyland or args.limits is not renderer_pool.Limits.DELEGATED
                        or any(value for key, value in vars(args).items() if key.startswith('background_'))):
        parser.error('--window requires a native --browser and --limits delegated with a case, --all-cases, --todos or --loupe')
    if args.all_cases and (args.hydrogen or args.limits is not renderer_pool.Limits.DELEGATED):
        parser.error('--all-cases requires --browser and --limits delegated')
    if args.tinyland and (args.hydrogen or args.limits is not renderer_pool.Limits.DELEGATED):
        parser.error('--tinyland requires --browser and --limits delegated')
    if args.background_scripting and args.hydrogen:
        parser.error('--background-scripting requires --browser')
    if args.background_broadcast and args.hydrogen:
        parser.error('--background-broadcast requires --browser')
    if args.background_external and args.hydrogen:
        parser.error('--background-external requires --browser')
    if args.background_headers and args.hydrogen:
        parser.error('--background-headers requires --browser')
    if args.background_callback and args.hydrogen:
        parser.error('--background-callback requires --browser')
    if args.background_manager and args.hydrogen:
        parser.error('--background-manager requires --browser')
    if args.background_lookup and args.hydrogen:
        parser.error('--background-lookup requires --browser')
    if args.background_badge and args.hydrogen:
        parser.error('--background-badge requires --browser')
    if args.background_ports and args.hydrogen:
        parser.error('--background-ports requires --browser')
    if args.background_tabs and args.hydrogen:
        parser.error('--background-tabs requires --browser')
    if args.background_page and args.hydrogen:
        parser.error('--background-page requires --browser')
    if args.hydrogen and (args.loupe or args.todos or args.case not in CONTROL_CASES
                          or args.limits is not renderer_pool.Limits.SHARED):
        parser.error('--hydrogen requires shared limits and --case from ' + ', '.join(CONTROL_CASES))
    if not os.getenv('TMPDIR') or not os.getenv('CPU_SLOT_COUNT'):
        parser.error('run under cpu-slot with TMPDIR set to checkout scratch')
    browser = selected[0].resolve(strict=True)
    prepare_loopback()
    if args.hydrogen:
        print('Hydrogen r2 chrome sha256', capture.verify_browser(browser), flush=True)
        with tempfile.TemporaryDirectory() as profile:
            journey = CONTROL_CASES[args.case]
            capture.replay(browser, Path(profile), '', [args.case.value], lambda client, _: journey(client))
        return
    native: Native = Window(browser, args.window.resolve(strict=True)) if args.window else browser
    if args.all_cases:
        for case in Case:
            print('running', case.value, flush=True)
            with renderer_pool.delegated():
                run(native, case)
        print('passed', len(Case), 'browser cases', flush=True)
        return
    with renderer_pool.budget(args.limits):
        if args.background_scripting:
            extension_scripting(browser, direct=True)
            return
        if args.background_broadcast:
            extension_broadcast(browser, service=False)
            return
        if args.background_external:
            extension_external(browser, service=False)
            return
        if args.background_headers:
            extension_headers(browser, service=False)
            return
        if args.background_callback:
            extension_callback(browser, service=False)
            return
        if args.background_manager:
            extension_manager(browser, service=False)
            return
        if args.background_lookup:
            extension_lookup(browser, service=False)
            return
        if args.background_badge:
            extension_badge(browser, service=False)
            return
        if args.background_ports:
            extension_ports(browser, service=False)
            return
        if args.background_tabs:
            extension_tabs(browser, service=False)
            return
        if args.background_page:
            extension_worker(browser, service=False)
            return
        if args.tinyland:
            desktop(browser, args.tinyland[0].resolve(strict=True), args.tinyland[1])
        elif args.loupe:
            with connected(native) as client:
                loupe_reader(client, args.loupe)
        elif args.todos:
            with connected(native) as client:
                todo_applications(client, args.todos)
        else:
            run(native, args.case)


def peer_command(runtime: Path, command: bytes) -> None:
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as peer:
        peer.settimeout(5)
        peer.connect(str(runtime / 'local-drag.sock'))
        peer.sendall(command)
        if peer.recv(1) != b'\x01':
            raise RuntimeError('Tinyland input was not acknowledged')


def peer_key(runtime: Path, code: int) -> None:
    for action in (5, 6):
        peer_command(runtime, struct.pack('<BH', action, code))


def peer_ctrl(runtime: Path, code: int, *, shift: bool = False, ctrl_up_first: bool = False) -> None:
    down = [29, 42, code] if shift else [29, code]
    for key in down:
        peer_command(runtime, struct.pack('<BH', 5, key))
    for key in down if ctrl_up_first else reversed(down):
        peer_command(runtime, struct.pack('<BH', 6, key))


def peer_click(runtime: Path, x: int, y: int) -> None:
    peer_command(runtime, struct.pack('<BII', 4, x, y))
    peer_command(runtime, b'\x03')
    peer_command(runtime, b'\x02')


def presented_png(output: Path, png: bytes, *, timeout: float = 4) -> None:
    # The native screenshot encoder uses 8-bit RGBA, noninterlaced, with the PNG Up filter.
    if png[24:29] != b'\x08\x06\0\0\0':
        raise ValueError('unexpected native screenshot format')
    compressed = bytearray()
    offset = 8
    while offset < len(png):
        length, kind = struct.unpack_from('>I4s', png, offset)
        if kind == b'IDAT':
            compressed.extend(png[offset + 8:offset + 8 + length])
        offset += 12 + length
    decoder = zlib.decompressobj()
    stride = 800 * 4
    size = (stride + 1) * 600
    rows = decoder.decompress(compressed, size + 1)
    if len(rows) != size or not decoder.eof or decoder.unused_data:
        raise ValueError('invalid screenshot image data')
    pixels = bytearray()
    previous = bytes(stride)
    for start in range(0, size, stride + 1):
        if rows[start] != 2:
            raise ValueError('expected an Up-filtered screenshot')
        encoded = rows[start + 1:start + stride + 1]
        previous = bytes((a + b) & 255 for a, b in zip(previous, encoded, strict=True))
        pixels.extend(previous)
    presented_frame(output, pixels, timeout=timeout)


def presented_frame(output: Path, pixels: bytes | bytearray, *, timeout: float = 4) -> None:
    end = time.monotonic() + timeout
    while True:
        observed = (output / 'frame.rgba').read_bytes()
        if observed == pixels:
            return
        if time.monotonic() >= end:
            changed = sum(a != b for a, b in zip(observed, pixels, strict=True))
            raise ValueError(f'Tinyland frame differs from the browser in {changed} bytes')
        time.sleep(.025)


def wait_color(output: Path, color: bytes) -> None:
    pixel = (384 * 800 + 256) * 4
    end = time.monotonic() + 6
    observed = b''
    while time.monotonic() < end:
        try:
            frame = (output / 'frame.rgba').read_bytes()
        except FileNotFoundError:
            pass
        else:
            if len(frame) != 800 * 600 * 4:
                raise ValueError('unexpected Tinyland frame dimensions')
            observed = frame[pixel:pixel + 4]
            if observed == color:
                return
        time.sleep(.025)
    raise RuntimeError(f'expected Tinyland RGBA {color.hex()}, saw {observed.hex()}')


def desktop_endpoint(process: subprocess.Popen[bytes], fd: int) -> str:
    end = time.monotonic() + 10
    prefix = b'DevTools listening on '
    while time.monotonic() < end and process.poll() is None:
        for line in os.pread(fd, 16384, 0).split(b'\n')[:-1]:
            if line.startswith(prefix + b'ws://127.0.0.1:'):
                return line.removeprefix(prefix).decode('ascii')
        time.sleep(.025)
    raise RuntimeError('no local DevTools endpoint from Tinyland child')


@contextmanager
def window_process(
    browser: Path, tools: Path, *options: str, environment: dict[str, str] | None = None,
) -> Iterator[tuple[subprocess.Popen[bytes], int, Path, Path]]:
    with tempfile.TemporaryDirectory(dir=Path.home() / '.s') as name, tempfile.TemporaryDirectory() as directory:
        runtime, output = Path(name), Path(directory)
        xkb = os.environ.get('TINYLAND_XKB_ROOT', '/usr/share/X11/xkb')
        environment = {**(os.environ if environment is None else environment), 'XDG_RUNTIME_DIR': name, 'XKB_CONFIG_ROOT': xkb,
                       'TINYLAND_XKB_ROOT': xkb, 'MANGANESE_PEER_DESKTOP': '1'}
        command = [tools / 'remote-host', output, tools / 'tinyland', '--remote', '--width', '800', '--height', '600',
                   '--socket', 'wayland-test', '--', browser, '--wayland', *options, 'about:blank']
        with browser_process(command, environment) as (process, fd):
            yield process, fd, runtime, output


@contextmanager
def desktop_session(
    browser: Path, tools: Path, *options: str,
) -> Iterator[tuple[capture.Cdp, Path, Path]]:
    with window_process(browser, tools, '--remote-debugging-port=0', *options) as (process, fd, runtime, output):
        client = capture.Cdp(desktop_endpoint(process, fd))
        try:
            yield client, runtime, output
            client.send('Browser.close')
            if process.wait(timeout=10):
                raise RuntimeError('Tinyland or browser failed during shutdown')
        finally:
            client.close()


def peer_address(runtime: Path, value: str) -> None:
    keys = {letter: start + index for start, row in [
        (2, '1234567890'), (16, 'qwertyuiop'), (30, 'asdfghjkl'), (44, 'zxcvbnm,./'),
    ] for index, letter in enumerate(row)}
    for letter in value:
        if letter == ':':
            peer_command(runtime, struct.pack('<BH', 5, 42))
            peer_key(runtime, 39)
            peer_command(runtime, struct.pack('<BH', 6, 42))
        else:
            peer_key(runtime, keys[letter])


def desktop_address(client: capture.Cdp, runtime: Path, output: Path) -> None:
    def bar(*, rejected: bool = False, empty: bool = False, match: bytes | None = None) -> bytes:
        border = bytes.fromhex('aa2a30ff' if rejected else '1f2f41ff')
        end = time.monotonic() + 5
        while time.monotonic() < end:
            frame = (output / 'frame.rgba').read_bytes()
            if frame.startswith(border):
                overlay = frame[:800 * 44 * 4]
                # Exclude the insertion caret at column 16 in an empty editor.
                ink = any(frame[i] < 100 for y in range(10, 34) for i in range((800 * y + 20) * 4, (800 * y + 256) * 4, 4))
                if ink != empty and (match is None or overlay == match):
                    return overlay
            time.sleep(.025)
        raise ValueError(f'missing address text or border {border.hex()}, saw {frame[:4].hex()}')

    def address(color: str) -> tuple[str, bytes]:
        return 'text/html', f"""<!doctype html><link rel=icon href=data:,>
            <style>html{{background:#{color}}}</style><title>Address</title>""".encode()

    assets = {
        '/menu': ('text/html', b"""<!doctype html><link rel=icon href=data:,>
            <style>html{background:#657e4d}</style><input autofocus>
            <script>globalThis.keys=[];onkeydown=onkeyup=e=>keys.push(e.key)</script>"""),
        '/address': address('5375b5'),
    }
    with application('', assets=assets) as (url, requests, _, _), capture.visit(client, url) as page:
        expect_paths(requests, '/menu')
        wait_color(output, bytes.fromhex('657e4dff'))
        original = screenshot_png(client, page)
        peer_ctrl(runtime, 38)
        selected = bar()
        peer_ctrl(runtime, 46)
        peer_address(runtime, 'file:///menu')
        peer_key(runtime, 28)
        bar(rejected=True)
        if screenshot_png(client, page) != original:
            raise ValueError('address editor changed the document capture')
        peer_ctrl(runtime, 30)
        peer_ctrl(runtime, 47)
        bar()
        peer_ctrl(runtime, 30)
        bar(match=selected)
        peer_ctrl(runtime, 45)
        bar(empty=True)
        peer_ctrl(runtime, 47)
        bar()
        peer_ctrl(runtime, 30)
        bar(match=selected)
        print('Tinyland copied, cut and pasted the selected address without navigating', flush=True)
        peer_key(runtime, 1)
        presented_png(output, original)
        if text(client, page, "keys.join(',')") or not requests.empty():
            raise ValueError('the editor exposed input to the page or submitted a refused address')

        target = url.removesuffix('menu') + 'address'
        peer_ctrl(runtime, 38)
        bar()
        peer_address(runtime, target + 'x')
        peer_key(runtime, 14)
        peer_key(runtime, 28)
        expect_paths(requests, '/address')
        wait_color(output, bytes.fromhex('5375b5ff'))
        presented_png(output, screenshot_png(client, page))
        if text(client, page, "location.href + '|' + document.referrer") != target + '|':
            raise ValueError('typed address did not replace the displayed page without a referrer')
        history = client.send('Page.getNavigationHistory', session=page)
        if [entry['url'] for entry in history['entries']][-2:] != [url, target]:
            raise ValueError(f'wrong history for typed address: {history!r}')
        print('Tinyland typed address, cancel, refused scheme, private editing and navigation history', flush=True)

        def alt(code: int) -> None:
            peer_command(runtime, struct.pack('<BH', 5, 56))
            peer_key(runtime, code)
            peer_command(runtime, struct.pack('<BH', 6, 56))

        def loader() -> str:
            return client.send('Page.getFrameTree', session=page)['frameTree']['frame']['loaderId']

        entries = [(item['id'], item['url']) for item in history['entries']]
        index = history['currentIndex']
        client.send('Page.enable', session=page)
        for name, press, path, cursor, color in [
            ('back', lambda: alt(105), '/menu', index - 1, '657e4dff'),
            ('forward', lambda: alt(106), '/address', index, '5375b5ff'),
            ('reload', lambda: peer_ctrl(runtime, 19), '/address', index, '804528ff'),
            ('F5', lambda: peer_key(runtime, 63), '/address', index, 'a7c998ff'),
            ('force reload', lambda: peer_ctrl(runtime, 19, shift=True), '/address', index, '4a7697ff'),
        ]:
            if path == '/address':
                assets[path] = address(color[:6])
            before = loader()
            client.events.clear()
            press()
            expect_paths(requests, path)
            client.wait_event('Page.loadEventFired', session=page, timeout=5)
            wait_color(output, bytes.fromhex(color))
            presented_png(output, screenshot_png(client, page))
            current = client.send('Page.getNavigationHistory', session=page)
            if (current['currentIndex'] != cursor or loader() == before
                    or [(item['id'], item['url']) for item in current['entries']] != entries
                    or text(client, page, 'location.pathname') != path or not requests.empty()):
                raise ValueError(f'wrong desktop {name} result: {current!r}')
        print('Tinyland back, forward and reload advanced loaders without adding history entries', flush=True)

        def paste(value: str) -> None:
            payload = value.encode()
            peer_command(runtime, struct.pack('<BH', 8, len(payload)) + payload)
            peer_ctrl(runtime, 47)

        peer_ctrl(runtime, 38)
        bar()
        peer_ctrl(runtime, 46)
        paste(url + '\n')
        bar(rejected=True)
        peer_key(runtime, 28)
        bar(rejected=True)
        if not requests.empty() or text(client, page, 'location.href') != target:
            raise ValueError('pasting a multiline address navigated the page')
        peer_ctrl(runtime, 30)
        peer_key(runtime, 14)
        bar(empty=True)
        paste(url)
        bar()
        peer_ctrl(runtime, 30)
        bar(match=selected)
        peer_key(runtime, 28)
        expect_paths(requests, '/menu')
        wait_color(output, bytes.fromhex('657e4dff'))
        if text(client, page, "location.href + '|' + document.referrer") != url + '|':
            raise ValueError('pasted address did not navigate without a referrer')
        print('Tinyland refused a multiline offer and opened a pasted address from the peer', flush=True)


def desktop_frame_input(client: capture.Cdp, runtime: Path, output: Path) -> None:
    nested = b"""<!doctype html><link rel=icon href=data:,>
        <style>body{margin:0;height:1500px}iframe{display:block;width:100%;height:500px;border:0}</style>
        <iframe srcdoc="<!doctype html><style>body{margin:0;height:2000px;background:#457861}
            input{width:80%;height:200px}</style><input id=edit>
            <script>
            window.seen=[];
            onclick=e=>seen.push('click:'+e.isTrusted);
            oninput=e=>seen.push('input:'+e.isTrusted+':'+edit.value);
            addEventListener('wheel',e=>seen.push('wheel:'+e.isTrusted+':'+e.deltaY));
            addEventListener('wheel',e=>e.preventDefault(),{passive:false,once:true});
            </script>"></iframe>
        <script>window.outside=[];for (const t of ['click','input','wheel'])
            addEventListener(t,e=>outside.push(t))</script>"""
    assets = {'/menu': ('text/html', nested)}
    with application('', assets=assets) as (url, requests, _, _), capture.visit(client, url) as page:
        def check(events: str, scroll: int) -> None:
            expected = f'iframe|input|0||{scroll}|{events}'
            deadline = time.monotonic() + 4
            while True:
                observed = text(client, page, """[document.activeElement.localName,
                    frames[0].document.activeElement.localName,scrollY,outside.join(','),
                    frames[0].scrollY,frames[0].seen.join(',')].join('|')""")
                if observed == expected:
                    return
                if time.monotonic() >= deadline:
                    raise ValueError(f'expected nested input {expected!r}, got {observed!r}')
                time.sleep(.025)

        expect_paths(requests, '/menu')
        wait_color(output, bytes.fromhex('457861ff'))
        peer_click(runtime, 100, 100)
        peer_key(runtime, 30)
        events = 'click:true,input:true:a'
        check(events, 0)
        peer_command(runtime, b'\x07')
        events += ',wheel:true:10'
        check(events, 0)
        peer_command(runtime, b'\x07')
        events += ',wheel:true:10'
        check(events, 10)
        peer_ctrl(runtime, 38)
        peer_key(runtime, 48)
        peer_key(runtime, 1)
        peer_key(runtime, 46)
        check(events + ',input:true:ac', 10)
        presented_png(output, screenshot_png(client, page))
        print('Tinyland nested focus, cancelled wheel, child scroll and address editing passed', flush=True)


def desktop_tabs(client: capture.Cdp, runtime: Path, output: Path) -> None:
    def form(color: str) -> tuple[str, bytes]:
        return 'text/html', f"""<!doctype html><link rel=icon href=data:,>
            <style>html{{background:#{color}}}input{{width:200px;height:70px}}</style>
            <input id=note><script>
            const events = [], shortcuts = [];
            onkeyup = onkeydown = e => {{
              if (['Tab','PageUp','PageDown','Escape','t','w','9'].includes(e.key))
                shortcuts.push(e.type + ':' + e.key);
            }};
            note.onclick = e => events.push(e.isTrusted);
            note.oninput = e => events.push(e.isTrusted);
            </script>""".encode()

    def check(page: str, value: str) -> None:
        expected = value + ':' + ','.join(['true'] * (len(value) * 2))
        end = time.monotonic() + 4
        while (actual := text(client, page, "note.value + ':' + events.join(',')")) != expected:
            if not value or time.monotonic() >= end:
                raise ValueError(f'unexpected tab input {actual!r}, expected {expected!r}')
            time.sleep(.025)

    def visible(page: str, color: str) -> None:
        wait_color(output, bytes.fromhex(color + 'ff'))
        presented_png(output, screenshot_png(client, page))

    def tabs() -> dict[str, str]:
        return {t['targetId']: t['url'] for t in client.send('Target.getTargets')['targetInfos']
                if t['type'] == 'page'}

    colors = {'/menu': 'e6831a', '/second': '216da6', '/third': '99bb44'}
    assets = {path: form(color) for path, color in colors.items()}
    with application('', assets=assets) as (url, requests, _, _), capture.visit(client, url) as one:
        visible(one, colors['/menu'])
        first = client.send('Target.getTargetInfo', session=one)['targetInfo']
        with capture.visit(client, url.removesuffix('menu') + 'second') as two:
            visible(two, colors['/second'])
            client.send('Target.activateTarget', {'targetId': first['targetId']})
            visible(one, colors['/menu'])
            client.events.clear()
            client.send('Page.navigate', {'url': url.removesuffix('menu') + 'third'}, session=two)
            client.wait_event('Page.loadEventFired', session=two, timeout=6)
            expect_paths(requests, '/menu', '/second', '/third')
            visible(one, colors['/menu'])
            peer_click(runtime, 50, 40)
            peer_key(runtime, 30)
            check(one, 'a')
            check(two, '')
            client.send('Page.bringToFront', session=two)
            visible(two, colors['/third'])
            peer_click(runtime, 50, 40)
            peer_key(runtime, 48)
            check(two, 'b')
            check(one, 'a')
            before = tabs()
            peer_ctrl(runtime, 15, shift=True)
            visible(one, colors['/menu'])
            peer_ctrl(runtime, 15)
            visible(two, colors['/third'])
            peer_ctrl(runtime, 104)
            visible(one, colors['/menu'])
            peer_ctrl(runtime, 109)
            visible(two, colors['/third'])
            peer_ctrl(runtime, len(before))
            visible(one, colors['/menu'])
            peer_ctrl(runtime, 10)
            visible(two, colors['/third'])
            peer_ctrl(runtime, 20, ctrl_up_first=True)
            wait_color(output, bytes.fromhex('ffffffff'))
            after = tabs()
            created = after.keys() - before.keys()
            target = created.pop() if len(created) == 1 else None
            if target is None or after[target] != 'about:blank' or not before.items() <= after.items():
                raise ValueError(f'Ctrl+T changed the wrong targets: {before!r} -> {after!r}')
            # The compositor also shows white while the new renderer starts.
            blank = client.send('Target.attachToTarget', {'targetId': target, 'flatten': True})['sessionId']
            text(client, blank, "document.documentElement.style.background = '#763e8a'")
            visible(blank, '763e8a')
            peer_ctrl(runtime, 17, ctrl_up_first=True)
            if client.wait_event('Target.detachedFromTarget', timeout=10).get('sessionId') != blank:
                raise ValueError('Ctrl+W detached the wrong session')
            visible(two, colors['/third'])
            peer_key(runtime, 1)
            peer_click(runtime, 50, 40)
            peer_key(runtime, 46)
            check(two, 'bc')
            check(one, 'a')
            if tabs() != before or any(text(client, tab, "shortcuts.join(',')") for tab in (one, two)):
                raise ValueError('tab shortcut leaked into content or changed existing tabs')
            print('Tinyland tab shortcuts switched in strip order and closed only the new tab', flush=True)
        visible(one, colors['/menu'])
        check(one, 'a')
    print('Tinyland tab selection, background navigation, trusted input and close restored the previous page', flush=True)


def banner(output: Path, previous: bytes | None = None) -> bytes:
    deadline = time.monotonic() + 4
    while time.monotonic() < deadline:
        frame = (output / 'frame.rgba').read_bytes()
        area = frame[516 * 800 * 4:]
        if area != previous and area.startswith(bytes((27, 90, 152, 255)) * 800 * 4):
            if len(area) != 84 * 800 * 4:
                raise ValueError('incomplete banner frame')
            for offset in (0, 42):
                lines = area[(offset + 10) * 3200:(offset + 34) * 3200]
                if len(set(lines[::4])) < 3:
                    raise ValueError('banner text is missing')
            return area
        time.sleep(.025)
    raise ValueError('banner absent from the Tinyland window')


def save_order(runtime: Path, output: Path, downloads: Path, *, restart: bool) -> None:
    prior = b'Reserved tea-17'
    expected = {'receipt.txt': prior} if restart else {}
    def check() -> None:
        files = {path.name: path.read_bytes() for path in downloads.iterdir()} if downloads.exists() else {}
        if files != expected:
            raise ValueError(f'unexpected downloads: {files!r}')
        if expected and (downloads.stat().st_mode & 0o777 != 0o700
                         or any(path.stat().st_mode & 0o777 != 0o600 for path in downloads.iterdir())):
            raise ValueError('unexpected permissions on the receipt or Downloads directory')

    before = (output / 'frame.rgba').read_bytes()
    peer_click(runtime, 60, 150)
    prompt = banner(output)
    check()
    peer_key(runtime, 1)
    end = time.monotonic() + 4
    while (output / 'frame.rgba').read_bytes()[-len(prompt):] != before[-len(prompt):]:
        if time.monotonic() >= end:
            raise ValueError('dismissed download prompt remains visible')
        time.sleep(.025)
    check()
    peer_click(runtime, 60, 150)
    if banner(output) != prompt:
        raise ValueError('changed download prompt')
    peer_ctrl(runtime, 31, shift=True)
    banner(output, previous=prompt)
    if restart:
        expected['receipt (1).txt'] = b'Restored tea-17'
    else:
        expected['receipt.txt'] = prior
    check()


def quit_window(process: subprocess.Popen[bytes], fd: int, runtime: Path) -> None:
    for code in (29, 16):
        peer_command(runtime, struct.pack('<BH', 5, code))
    if process.wait(timeout=10):
        raise ValueError('failed to quit the window')
    if b'DevTools listening on ' in os.pread(fd, 65536, 0):
        raise ValueError('standalone launch announced a debugging listener')


def window_history(browser: Path, tools: Path) -> None:
    colors = {'/first': '385490', '/next': '756432', '/other': '229848', '/last': 'ac4532', '/private': '624c80'}
    assets = {path: ('text/html', f"""<!doctype html><link rel=icon href=data:,>
        <script>if (location.pathname === '{path}') document.documentElement.style.background = '#{color}'</script>
        <title>{path}</title>""".encode()) for path, color in colors.items()}

    def visible(path: str) -> None:
        wait_color(output, bytes.fromhex(colors[path] + 'ff'))

    def navigate(path: str, arrow: int | None = None) -> None:
        if arrow is None:
            deadline = time.monotonic() + 3
            # A new tab paints white before its first document can accept input.
            while not (output / 'frame.rgba').read_bytes().startswith(bytes.fromhex('1f2f41ff')):
                if time.monotonic() > deadline:
                    raise ValueError(f'missing address field before {path}')
                peer_ctrl(runtime, 38)
                time.sleep(.05)
            peer_address(runtime, url.removesuffix('/menu') + path)
            peer_key(runtime, 28)
        else:
            peer_command(runtime, struct.pack('<BH', 5, 56))
            peer_key(runtime, arrow)
            peer_command(runtime, struct.pack('<BH', 6, 56))
        expect_paths(requests, path)
        visible(path)

    with tempfile.TemporaryDirectory() as directory, application('', assets=assets) as (url, requests, _, _):
        profile = f'--user-data-dir={directory}/one'
        other = f'--user-data-dir={directory}/two'
        restore = '--restore-last-session'
        with window_process(browser, tools, profile, restore) as (process, fd, runtime, output):
            wait_color(output, bytes.fromhex('ffffffff'))
            navigate('/first')
            navigate('/next')
            navigate('/first', 105)
            peer_ctrl(runtime, 20)
            wait_color(output, bytes.fromhex('ffffffff'))
            navigate('/other')
            navigate('/last')
            navigate('/other', 105)
            navigate('/last', 106)
            peer_ctrl(runtime, 15)
            visible('/first')
            quit_window(process, fd, runtime)
        with window_process(browser, tools, other, restore) as (process, fd, runtime, output):
            wait_color(output, bytes.fromhex('ffffffff'))
            navigate('/private')
            quit_window(process, fd, runtime)
        with window_process(browser, tools, profile) as (process, fd, runtime, output):
            wait_color(output, bytes.fromhex('ffffffff'))
            quit_window(process, fd, runtime)
        with window_process(browser, tools, profile, restore) as (process, fd, runtime, output):
            expect_paths(requests, '/first', '/last')
            visible('/first')
            navigate('/next', 106)
            peer_ctrl(runtime, 15)
            visible('/last')
            navigate('/other', 105)
            peer_ctrl(runtime, 15)
            visible('/next')
            quit_window(process, fd, runtime)
        with window_process(browser, tools, other, restore) as (process, fd, runtime, output):
            expect_paths(requests, '/private')
            visible('/private')
            quit_window(process, fd, runtime)
        sessions = Path(directory) / 'two' / 'Manganese' / 'Default' / 'Sessions'
        saved = max(sessions.glob('Session_*'))
        original = saved.read_bytes()
        invalid = sessions / 'Session_999999999999999999'
        for linked, reason in [(False, b'invalid Chromium session log'), (True, b'unexpected file in session storage')]:
            if linked:
                invalid.symlink_to(saved)
            else:
                invalid.write_bytes(b'corrupt')
            with window_process(browser, tools, other, restore) as (process, fd, _, _):
                if not process.wait(timeout=10) or reason not in os.pread(fd, 65536, 0):
                    raise ValueError('bad session did not fail closed')
            invalid.unlink()
            if saved.read_bytes() != original:
                raise ValueError('failed startup rewrote the saved session')
        if not requests.empty():
            raise ValueError('unexpected request while restoring tabs')
    print('Tinyland restored the selected tab, Back and Forward entries in two tabs and isolated profiles without CDP', flush=True)


def window_order(browser: Path, tools: Path) -> None:
    posts: SimpleQueue[tuple[str, dict[str, str], bytes]] = SimpleQueue()
    assets = {
        '/menu': ('text/html', b"""<!doctype html><link rel=icon href=data:,>
            <style>html{background:#36547b}body{margin:0}input,button{display:block;width:210px;height:60px}</style>
            <input id=initial><button id=reserve>Reserve tea</button>
            <button id=save>Save receipt</button>
            <script>
            const order = localStorage.getItem('order');
            save.onclick = event => {
                const id = localStorage.getItem('order');
                if (!event.isTrusted || !id) return;
                const link = document.createElement('a');
                link.href = URL.createObjectURL(new Blob([(order ? 'Restored ' : 'Reserved ') + id]));
                link.download = 'receipt.txt';
                link.click();
            };
            if (order) {
                fetch('/receipt?order=' + order).then(r => r.text()).then(message => {
                    if (message === 'confirmed') document.documentElement.style.background='#07745f';
                });
            }
            reserve.onclick = async e => {
                if (!e.isTrusted || !initial.value) return;
                const response = await fetch('/reserve?item=tea&initial=' + initial.value);
                const id = await response.text();
                const confirmation = await fetch('/submit', {
                    method: 'POST', body: new URLSearchParams({order:id, initial:initial.value}),
                });
                if (confirmation.status !== 201 || await confirmation.text() !== '22') return;
                localStorage.setItem('order', id);
                document.documentElement.style.background='#864476';
            };
            </script>"""),
        '/reserve?item=tea&initial=j': ('text/plain', b'tea-17'),
        '/receipt?order=tea-17': ('text/plain', b'confirmed'),
    }
    with tempfile.TemporaryDirectory() as directory, application('', assets=assets, posts=posts) as (url, requests, _, _):
        profile = Path(directory) / 'profile'
        home = {**os.environ, 'HOME': directory}
        for restart in (False, True):
            with window_process(browser, tools, f'--user-data-dir={profile}', environment=home) as (process, fd, runtime, output):
                wait_color(output, bytes.fromhex('ffffffff'))
                peer_ctrl(runtime, 38)
                peer_address(runtime, url)
                peer_key(runtime, 28)
                expect_paths(requests, '/menu')
                if restart:
                    expect_paths(requests, '/receipt?order=tea-17')
                    wait_color(output, bytes.fromhex('07745fff'))
                else:
                    wait_color(output, bytes.fromhex('36547bff'))
                    peer_click(runtime, 60, 31)
                    peer_key(runtime, 36)
                    peer_click(runtime, 60, 92)
                    expect_paths(requests, '/reserve?item=tea&initial=j', '/submit', '/confirm')
                    for target in ('/submit', '/confirm'):
                        path, headers, body = posts.get(timeout=5)
                        if (path != target or body != b'order=tea-17&initial=j'
                                or headers.get('origin') != url.removesuffix('/menu')):
                            raise ValueError((target, path, body))
                    wait_color(output, bytes.fromhex('864476ff'))
                save_order(runtime, output, Path(directory) / 'Downloads', restart=restart)
                quit_window(process, fd, runtime)
                if not requests.empty() or not posts.empty():
                    raise ValueError('unexpected order request')
        print('Tinyland ordered tea without CDP, saved the receipt, quit with Ctrl+Q and saved a second copy after restart', flush=True)


def window_checkout(browser: Path, tools: Path) -> None:
    assets = checkout_pages()
    with application('', assets=assets) as (url, requests, _, _), window_process(browser, tools) as (process, fd, runtime, output):
        wait_color(output, bytes.fromhex('ffffffff'))
        peer_ctrl(runtime, 38)
        peer_address(runtime, url)
        peer_key(runtime, 28)
        for path, color in zip(assets, ['36547bff', '864476ff', '95661bff', '07745fff'], strict=True):
            if path != '/menu':
                peer_click(runtime, 40, 20)
            expect_paths(requests, path)
            wait_color(output, bytes.fromhex(color))
        quit_window(process, fd, runtime)
        if not requests.empty():
            raise ValueError('extra standalone checkout requests')
        print('Tinyland followed a link, submitted a GET form and opened the receipt without CDP', flush=True)


def extension_commands(browser: Path, tools: Path) -> None:
    manifest = {
        'manifest_version': 3, 'name': 'Notebook', 'version': '1',
        'commands': {'save-to-tansu': {'suggested_key': {'default': 'Ctrl+Shift+S', 'mac': 'Command+Shift+S'},
                                       'description': 'Save this page to Tansu'}},
        'background': {'type': 'module', 'service_worker': 'worker.js'},
        'content_scripts': [{'matches': ['http://127.0.0.1/*'], 'js': ['read.js'], 'run_at': 'document_start'}],
    }
    worker = """
const seen = [];
const record = (name, tab) => seen.push([name, tab.id, tab.windowId, tab.active]);
chrome.commands.onCommand.addListener(record);
chrome.commands.onCommand.addListener(record);
chrome.runtime.onMessage.addListener((_, sender, respond) => respond([sender.tab.id, seen]));
"""
    content = """document.addEventListener('read', async () => {
        document.documentElement.dataset.commands = JSON.stringify(await chrome.runtime.sendMessage('read'));
    });
    document.addEventListener('inspect', async () => {
        const [, history] = await chrome.runtime.sendMessage('read');
        document.documentElement.style.background = ['#216da6', '#99bb44'][history.length] || '#ff0000';
    });"""
    html = b"""<!doctype html><link rel=icon href=data:,><style>html{background:#36547b}body{margin:0}</style>
        <button style="width:200px;height:70px" id=save>Save</button><script>
        window.received = false;
        onkeydown = e => {
            if (e.isTrusted && e.key === 'x') window.received = true;
            if (e.isTrusted && e.key === 'i') document.dispatchEvent(new Event('inspect'));
        };
        save.onclick = () => {
            const link = document.createElement('a');
            link.href = URL.createObjectURL(new Blob(['tea']));
            link.download = 'tea.txt';
            link.click();
        };
        </script>"""

    def barrier(page: str) -> None:
        text(client, page, "window.received = false; ''")
        peer_key(runtime, 45)
        end = time.monotonic() + 5
        while text(client, page, 'String(window.received)') != 'true':
            if time.monotonic() >= end:
                raise TimeoutError('keyboard input did not reach the displayed page')
            time.sleep(.025)

    def observe(page: str, count: int) -> None:
        barrier(page)
        text(client, page, "delete document.documentElement.dataset.commands; document.dispatchEvent(new Event('read')); ''")
        end = time.monotonic() + 5
        while not (reply := text(client, page, "document.documentElement.dataset.commands || ''")):
            if time.monotonic() >= end:
                raise TimeoutError('missing command history')
            time.sleep(.025)
        tab, history = json.loads(reply)
        window = client.send('Browser.getWindowForTarget', session=page)['windowId']
        if type(tab) is not int or tab <= 0 or history != [['save-to-tansu', tab, window, True]] * count:
            raise ValueError(f'unexpected command history for tab {tab} in window {window}: {history!r}')

    with tempfile.TemporaryDirectory() as directory, application('', assets={'/menu': ('text/html', html)}) as (url, _, _, _):
        home = Path(directory).resolve()
        profile = home / 'profile'
        profile.mkdir(mode=0o700)
        root = profile / 'extension'
        root.mkdir()
        (root / 'manifest.json').write_text(json.dumps(manifest), encoding='utf-8')
        (root / 'worker.js').write_text(worker, encoding='utf-8')
        (root / 'read.js').write_text(content, encoding='utf-8')
        with window_process(browser, tools, '--remote-debugging-port=0', f'--user-data-dir={profile}',
                            environment={**os.environ, 'HOME': str(home)}) as (process, fd, runtime, output):
            client = capture.Cdp(desktop_endpoint(process, fd))
            try:
                check_extensions(client, {})
                with capture.visit(client, url) as disabled:
                    wait_color(output, bytes.fromhex('36547bff'))
                    peer_ctrl(runtime, 31, shift=True)
                    barrier(disabled)
                    targets = client.send('Target.getTargets')['targetInfos']
                    if any(target['type'] == 'service_worker' for target in targets):
                        raise ValueError('disabled shortcut started a worker')
                client.send('Extensions.loadUnpacked', {'path': str(root)})
                check_extensions(client, {root: 'Notebook'})
                with capture.visit(client, url) as page:
                    wait_color(output, bytes.fromhex('36547bff'))
                    text(client, page, """document.dispatchEvent(new KeyboardEvent('keydown',
                        {key:'S', code:'KeyS', ctrlKey:true, shiftKey:true, bubbles:true})); ''""")
                    peer_ctrl(runtime, 31)
                    peer_ctrl(runtime, 32, shift=True)
                    observe(page, 0)
                    peer_ctrl(runtime, 31, shift=True)
                    observe(page, 1)
                client.send('Browser.close')
                if process.wait(timeout=10):
                    raise RuntimeError('failed command session shutdown')
            finally:
                client.close()
        with window_process(browser, tools, f'--load-extension={root}',
                            environment={**os.environ, 'HOME': str(home)}) as (process, fd, runtime, output):
            wait_color(output, bytes.fromhex('ffffffff'))
            peer_ctrl(runtime, 38)
            peer_address(runtime, url)
            peer_key(runtime, 28)
            wait_color(output, bytes.fromhex('36547bff'))
            peer_click(runtime, 60, 30)
            prompt = banner(output)
            peer_ctrl(runtime, 31, shift=True)
            banner(output, previous=prompt)
            if (home / 'Downloads/tea.txt').read_bytes() != b'tea':
                raise ValueError('shortcut did not confirm the offered download')
            peer_key(runtime, 23)
            wait_color(output, bytes.fromhex('216da6ff'))
            peer_ctrl(runtime, 31, shift=True)
            peer_key(runtime, 23)
            wait_color(output, bytes.fromhex('99bb44ff'))
            quit_window(process, fd, runtime)
    print('Tinyland delivered one declared command to the active tab and honored download confirmation', flush=True)


def desktop(browser: Path, tools: Path, source: Path) -> None:
    extension_commands(browser, tools)
    window_history(browser, tools)
    window_order(browser, tools)
    window_checkout(browser, tools)
    assets = {
        '/pickup': ('text/html', b"""<!doctype html><meta charset=utf-8><title>Pickup</title>
        <link rel=icon href=data:,><style>
          html{background:#568}body{margin:0}input{display:block;width:300px;height:70px;margin:20px}
        </style>
        <input id=initial aria-label=Initial><output id=result></output>
        <script>
        const seen = [];
        initial.onclick = e => seen.push('click:' + e.isTrusted);
        initial.onkeydown = e => seen.push('down:' + e.key + ':' + e.isTrusted);
        initial.oninput = e => seen.push('edit:' + e.target.value + ':' + e.isTrusted);
        initial.onkeyup = e => seen.push('up:' + e.key + ':' + e.isTrusted);
        window.addEventListener('wheel', async e => {
            seen.push('wheel:' + (e.deltaY > 0) + ':' + e.isTrusted);
            const reply = await fetch('/reserve?initial=' + encodeURIComponent(initial.value));
            result.textContent = await reply.text();
            document.documentElement.style.background = '#2a7cd4';
        }, {once:true});
        </script>"""),
        '/reserve?initial=a': ('text/plain', b'pickup at 16:30'),
    }
    with application('', assets=assets) as (url, requests, _, _), desktop_session(browser, tools) as (client, runtime, output):
        with capture.visit(client, url.removesuffix('menu') + 'pickup') as page:
            expect_paths(requests, '/pickup')
            wait_color(output, bytes.fromhex('556688ff'))
            peer_click(runtime, 57, 43)
            peer_key(runtime, 30)
            peer_command(runtime, b'\x07')
            expect_paths(requests, '/reserve?initial=a')
            wait_color(output, bytes.fromhex('2a7cd4ff'))
            expected = 'click:true,down:a:true,edit:a:true,up:a:true,wheel:true:true|pickup at 16:30'
            observed = text(client, page, "seen.join(',') + '|' + result.textContent")
            if observed != expected or not requests.empty():
                raise ValueError(f'unexpected desktop events or extra requests: {observed!r}')
            presented_png(output, screenshot_png(client, page))
            print('Tinyland trusted click, key, edit, wheel, request, repaint and capture', flush=True)
        for n in range(10):
            with capture.visit(client, url.removesuffix('menu') + 'pickup') as page:
                expect_paths(requests, '/pickup')
                color = f'#{64 + n:02x}5577'
                text(client, page, f"document.documentElement.style.background = '{color}'")
                wait_color(output, bytes.fromhex(color[1:] + 'ff'))
                text(client, page, "document.documentElement.style.background = '#ade'")
        print('Tinyland closed ten active pages during repaint', flush=True)
        desktop_tabs(client, runtime, output)
        desktop_frame_input(client, runtime, output)
        desktop_address(client, runtime, output)
        pending_frame(client, (runtime, output))
        child_budget(client, (runtime, output))
        displayed = todo_applications(client, source, (runtime, output))
    with connected(browser) as client:
        headless = todo_applications(client, source)
    if displayed != headless:
        raise ValueError(f'TodoMVC frame mismatch: Tinyland {displayed!r}, headless {headless!r}')
    print('Tinyland and headless TodoMVC frames matched', len(displayed) * 3, flush=True)


# Public extension ID input from extensions 7e3cbdc, extension-suite/src/manifest.ts.
SUITE_KEY = (
    "MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEArFL/QTrfC+AcyT+0t24vxifVsJmjTlq3INmy0yjig9NRyqaL"
    "Y97MfZGUBKWvfiYGLsTZOCrFO1WTVbodZwcBXu4pcL8p+KMQtzMEsXlmCz8P04mjh7PWrLZjxDqqMnqGqgrtfLRSFeMd"
    "KS2TuFugbl5uFQKGH3pdYJLVG6PIXURzMGeigLOfWa/3IYadWhKmb2r36VDkngfykYO//cTxHztk+o5sxty3eqWTLKeb"
    "hleVNfDGOM5G28OxNAaZ1m/vtnQnnMwkfZQCZopXu/gCtZ+YQMyByjePafOXB09qmXS11T4GtXDp0e9vf6vgYZKHFJHZ"
    "a4bfUVQvJjlNiDgAFwIDAQAB"
)


def extension_id(source: bytes) -> str:
    digest = hashlib.sha256(source).hexdigest()[:32]
    return digest.translate(str.maketrans('0123456789abcdef', 'abcdefghijklmnop'))


def extension_path_id(path: Path) -> str:
    return extension_id(os.fsencode(path.resolve()))


def check_extensions(client: capture.Cdp, expected: dict[Path, str]) -> None:
    entries = []
    for path, name in expected.items():
        identifier = extension_path_id(path)
        entries.append({'id': identifier, 'name': name, 'version': '1', 'path': str(path.resolve()), 'enabled': True})
    observed = client.send('Extensions.getExtensions').get('extensions')
    if not isinstance(observed, list) or len(observed) != len(entries) or any(item not in observed for item in entries):
        raise ValueError(f'wrong unpacked extension inventory: {observed!r}')


def extension_options(browser: Native | capture.Cdp) -> None:
    manifest = {
        'manifest_version': 3, 'name': 'Tea orders', 'version': '1', 'options_page': 'options.html',
        'content_scripts': [{'matches': ['http://127.0.0.1/*'], 'js': ['link.js'], 'run_at': 'document_start'}],
    }
    menu = b"""<!doctype html><link rel=icon href=data:,><title>Order</title><script>
        document.dispatchEvent(new Event('settings'))
    </script>"""
    link = """document.addEventListener('settings', () => { document.title = chrome.runtime.getURL('options.html') });"""
    options = """<!doctype html><title>Preferences</title><link rel=icon href=data:,>
        <link rel=stylesheet href="options.css">
        <button>Apply</button><script>document.title='inline'</script>
        <script src="options.js"></script>"""
    source = """const apply = document.querySelector('button');
        apply.textContent = chrome.runtime.getManifest().name;
        apply.addEventListener('click', e => {
            document.title = e.isTrusted + '|' + chrome.runtime.id;
        });"""
    with tempfile.TemporaryDirectory() as directory, application('', assets={'/menu': ('text/html', menu)}) as (url, requests, _, _):
        root = Path(directory)
        for name, data in [('manifest.json', json.dumps(manifest)), ('link.js', link), ('options.html', options),
                           ('options.css', 'body{margin:0}button{width:120px;height:60px;color:rgb(7,89,35)}'),
                           ('options.js', source)]:
            (root / name).write_text(data, encoding='utf-8')
        with unpacked(browser, root) as client:
            with capture.visit(client, url) as page:
                address = text(client, page, 'document.title')
                if not address.endswith('/options.html'):
                    raise ValueError(f'no extension options URL: {address!r}')
            origin = address.removesuffix('/options.html')
            identifier = origin.split('://', 1)[1]
            if not origin.startswith('chrome-extension://') or identifier != extension_path_id(root):
                raise ValueError(f'unexpected unpacked extension origin: {origin!r}')
            with capture.visit(client, address) as page:
                state = text(client, page, """[location.href, location.origin, self.origin, document.title,
                    document.querySelector('button').textContent, getComputedStyle(document.querySelector('button')).color,
                    chrome.runtime.getURL('options.html')].join('|')""")
                expected = '|'.join((address, origin, origin, 'Preferences', 'Tea orders', 'rgb(7, 89, 35)', address))
                if state != expected:
                    raise ValueError(f'wrong extension document: {state!r}')
                click(client, page, 44, 24)
                if text(client, page, 'document.title') != f'true|{identifier}':
                    raise ValueError('options script did not handle trusted input')
            expect_paths(requests, '/menu')
            print('extension options URL and origin, script policy, local stylesheet, runtime and trusted input', flush=True)


def extension_popup(browser: Native | capture.Cdp) -> None:
    manifest = {
        'manifest_version': 3, 'name': 'Tea picker', 'version': '1',
        'action': {'default_title': 'Choose', 'default_popup': 'popup.html'},
    }
    menu = b'<!doctype html><title>Checkout</title><link rel=icon href=data:,>'
    popup = '<!doctype html><title>Popup</title><button>Pick</button><script src="popup.js"></script>'
    source = """document.title = 'One ' + chrome.runtime.id;
        document.querySelector('button').onclick = e => document.title = 'chosen:' + e.isTrusted;"""
    with tempfile.TemporaryDirectory() as directory, application('', assets={'/menu': ('text/html', menu)}) as (url, requests, _, _):
        root = Path(directory)
        for name, data in [('manifest.json', json.dumps(manifest)), ('popup.html', popup), ('popup.js', source)]:
            (root / name).write_text(data, encoding='utf-8')
        with unpacked(browser, root) as client, capture.visit(client, url) as page:
            def targets() -> list[dict[str, object]]:
                return client.send('Target.getTargets', {'filter': [{}]})['targetInfos']

            identity = extension_path_id(root)
            address = f'chrome-extension://{identity}/popup.html'
            client.send('Target.setDiscoverTargets', {'discover': True, 'filter': [{'type': 'tab'}]})
            tab, = [t for t in client.send('Target.getTargets')['targetInfos'] if t['url'] == url]
            target = client.send('Target.getTargetInfo', session=page)['targetInfo']
            for wrong, message in [(target['targetId'], 'Action can only be triggered on a tab target.'),
                                   ('0' * 32, 'cannot retrieve host for the provided id')]:
                try:
                    client.send('Extensions.triggerAction', {'id': identity, 'targetId': wrong})
                except CdpError as error:
                    if error.error != {'code': -32000, 'message': message} or error.cleanup_failed:
                        raise
                else:
                    raise ValueError(f'accepted invalid extension action target {wrong}')
            def trigger(owner: str) -> tuple[dict[str, object], dict[str, object]]:
                if client.send('Extensions.triggerAction', {'id': identity, 'targetId': owner}) != {}:
                    raise ValueError('unexpected extension action result')
                deadline = time.monotonic() + 10
                while True:
                    current = targets()
                    views = [t for t in current if t['url'] == address]
                    if len(views) == 2 and all(t['title'] == 'One ' + identity for t in views):
                        break
                    if time.monotonic() >= deadline:
                        raise ValueError(f'extension popup did not become ready: {views!r}')
                    time.sleep(0.02)
                view, = [t for t in views if t['type'] == 'page']
                peer, = [t for t in views if t['type'] == 'tab']
                return view, peer

            view, peer = trigger(tab['targetId'])
            if ('embedderData' in peer or tab not in targets() or view['targetId'] == peer['targetId']
                    or not tab['embedderData']['tabActive'] or text(client, page, 'document.title') != 'Checkout'):
                raise ValueError('popup affected the active browser tab')
            session = client.send('Target.attachToTarget', {'targetId': view['targetId'], 'flatten': True})['sessionId']
            if text(client, session, 'location.href') != address:
                raise ValueError('wrong popup document')
            click(client, session, 32, 17)
            if text(client, session, 'document.title') != 'chosen:true':
                raise ValueError('extension popup missed trusted input')
            if client.send('Target.closeTarget', {'targetId': view['targetId']}) != {'success': True}:
                raise ValueError('popup close failed')
            if client.wait_event('Target.detachedFromTarget', timeout=10).get('sessionId') != session:
                raise ValueError('closing popup detached the wrong session')
            deadline = time.monotonic() + 5
            while any(t['url'] == address for t in targets()):
                if time.monotonic() >= deadline:
                    raise ValueError('popup targets survived close')
                time.sleep(0.02)
            if tab not in targets() or text(client, page, 'document.title') != 'Checkout':
                raise ValueError('original tab did not survive the popup')
            another = client.send('Target.createTarget', {'url': 'about:blank'})['targetId']
            attached = client.send('Target.attachToTarget', {'targetId': another, 'flatten': True})['sessionId']
            owner, = [t for t in targets() if t['type'] == 'tab' and t.get('embedderData', {}).get('tabActive')]
            if owner['targetId'] == tab['targetId']:
                raise ValueError('new tab was not selected')
            second, shell = trigger(owner['targetId'])
            child = client.send('Target.attachToTarget', {'targetId': second['targetId'], 'flatten': True})['sessionId']
            if isinstance(browser, Native):
                try:
                    client.send('Extensions.triggerAction', {'id': identity, 'targetId': owner['targetId']})
                except CdpError as error:
                    if error.error.get('code') != -32000 or error.cleanup_failed:
                        raise
                else:
                    raise ValueError('accepted a second popup for one owner')
            if client.send('Target.closeTarget', {'targetId': another}) != {'success': True}:
                raise ValueError('owner close failed')
            detached = {client.wait_event('Target.detachedFromTarget', timeout=10)['sessionId'] for _ in range(2)}
            retired = {another, owner['targetId'], second['targetId'], shell['targetId']}
            if detached != {attached, child} or retired.intersection(t['targetId'] for t in targets()):
                raise ValueError('closing the owner did not retire both pairs of targets and sessions')
            if tab not in targets() or text(client, page, 'document.title') != 'Checkout':
                raise ValueError('original tab did not become active again')
            expect_paths(requests, '/menu')
            print('action on active tab opened separate extension targets, trusted popup input and clean close', flush=True)


def extension_target(client: capture.Cdp, url: str, title: str | None = None) -> str:
    deadline = time.monotonic() + 10
    while True:
        targets = client.send('Target.getTargets', {'filter': [{'type': 'page'}]})['targetInfos']
        matches = [t for t in targets if t['url'] == url]
        if len(matches) == 1 and (title is None or matches[0]['title'] == title):
            return matches[0]['targetId']
        if time.monotonic() >= deadline:
            raise ValueError(f'expected one loaded page {url!r}, observed {targets!r}')
        time.sleep(.025)


def open_popup(client: capture.Cdp, identity: str, url: str, title: str | None = None) -> tuple[str, str]:
    tabs = client.send('Target.getTargets', {'filter': [{'type': 'tab'}]})['targetInfos']
    tab, = [t for t in tabs if t['url'] == url and t.get('embedderData', {}).get('tabActive')]
    client.send('Extensions.triggerAction', {'id': identity, 'targetId': tab['targetId']})
    target = extension_target(client, f'chrome-extension://{identity}/popup.html', title)
    session = client.send('Target.attachToTarget', {'targetId': target, 'flatten': True})['sessionId']
    return target, session


def worker_alarms(browser: Native) -> None:
    manifest = {
        'manifest_version': 3, 'name': 'Scheduled imports', 'version': '1', 'options_page': 'imports.html',
        'background': {'type': 'module', 'service_worker': 'schedule.js'},
    }
    script = """
const area = chrome.storage.local;
const generation = area.get({starts: 0}).then(async ({starts}) => {
    await area.set({starts: starts + 1});
    return starts + 1;
});
const key = 'tansu/imports';
chrome.alarms?.onAlarm.addListener(async alarm => {
    const start = await generation;
    const {events} = await area.get({events: []});
    await area.set({events: [...events, {alarm, start}]});
});
chrome.runtime.onMessage.addListener((_, sender, respond) => {
    if (!chrome.alarms) { respond('denied'); return; }
    (async () => {
        if ((await generation) !== 1 || await chrome.alarms.get(key)) throw new Error('dirty schedule');
        await chrome.alarms.create(key, {delayInMinutes: 0.5, periodInMinutes: 1});
        const first = await chrome.alarms.get(key);
        // The replacement must fire after the browser's 30 second worker idle deadline.
        await chrome.alarms.create(key, {delayInMinutes: 0.55, periodInMinutes: 1});
        const next = await chrome.alarms.get(key);
        respond([first, next]);
    })().catch(error => respond(String(error)));
    return true;
});
"""
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        (root / 'imports.html').write_text('<title>Imports</title>', encoding='utf-8')
        (root / 'schedule.js').write_text(script, encoding='utf-8')
        for permissions in (['storage'], ['storage', 'alarms']):
            (root / 'manifest.json').write_text(json.dumps(dict(manifest, permissions=permissions)), encoding='utf-8')
            with unpacked(browser, root) as client, capture.visit(client, f'chrome-extension://{extension_path_id(root)}/imports.html') as page:
                def evaluate(expression: str) -> object:
                    result = client.send('Runtime.evaluate', {
                        'expression': expression + '.then(JSON.stringify)', 'returnByValue': True, 'awaitPromise': True,
                    }, session=page, timeout=10)
                    value = result['result'].get('value')
                    if not isinstance(value, str):
                        raise ValueError(f'worker did not answer: {result!r}')
                    return json.loads(value)

                started = time.monotonic()
                schedule = evaluate('chrome.runtime.sendMessage({})')
                if 'alarms' not in permissions:
                    if schedule != 'denied':
                        raise ValueError(f'unexpected alarm access: {schedule!r}')
                    continue
                if not isinstance(schedule, list) or len(schedule) != 2:
                    raise ValueError(f'expected two schedules: {schedule!r}')
                first, replacement = schedule
                if (replacement['scheduledTime'] - first['scheduledTime'] < 3000 or
                        any(item['name'] != 'tansu/imports' or item['periodInMinutes'] != 1 for item in schedule)):
                    raise ValueError(f'bad replacement: {schedule!r}')
                while True:
                    receipt = evaluate('chrome.storage.local.get(["starts", "events"])')
                    if isinstance(receipt, dict) and receipt.get('events'):
                        break
                    if time.monotonic() - started > 45:
                        raise TimeoutError(f'alarm failed to restart the worker: {receipt!r}')
                    time.sleep(.25)
                expected = {'starts': 2, 'events': [{'alarm': replacement, 'start': 2}]}
                if receipt != expected or time.monotonic() - started < 33:
                    raise ValueError(f'early or incorrect alarm: {receipt!r}')
                time.sleep(.5)
                if evaluate('chrome.storage.local.get(["starts", "events"])') != expected:
                    raise ValueError('duplicate alarm delivery')
    print('named alarm woke a fresh worker exactly once after replacement', flush=True)


def worker_settings(browser: Native | capture.Cdp) -> None:
    manifest = {
        'manifest_version': 3, 'name': 'Reading list', 'version': '1', 'options_page': 'library.html',
        'background': {'type': 'module', 'service_worker': 'bookmarks.js'},
    }
    script = """
const area = chrome.storage?.local;
const initial = (async () => {
    if (!area) return;
    await area.setAccessLevel({accessLevel: 'TRUSTED_CONTEXTS'});
    return area.get({book: 'empty'});
})();
chrome.runtime.onMessage.addListener((request, sender, sendResponse) => {
    if (!area) { sendResponse('no permission'); return; }
    (async () => {
        const saved = await initial;
        const before = (await area.get({book: 'empty'})).book;
        await area.set({book: request.title, page: request.number});
        sendResponse([saved.book, before, self instanceof ServiceWorkerGlobalScope]);
    })().catch(error => sendResponse(String(error)));
    return true;
});
"""
    expression = """(async () => {
        const change = (title, number) => chrome.runtime.sendMessage({title, number});
        const first = await change('茶', 3);
        const area = chrome.storage?.local;
        if (!area) return [first, typeof area];
        if (typeof first === 'string') return first;
        await area.setAccessLevel({accessLevel: 'TRUSTED_CONTEXTS'});
        for (const options of [null, {}, {accessLevel: 'UNKNOWN'}]) {
            try { await area.setAccessLevel(options); } catch { continue; }
            throw new Error('accepted an invalid storage access level');
        }
        const received = await area.get(['book', 'page']);
        await area.set({book: 'options'});
        const second = await change('π', 8);
        return [first, received, second, await area.get(['book', 'page'])];
    })()"""
    with tempfile.TemporaryDirectory() as directory:
        roots = [Path(directory) / name for name in ('one', 'two', 'plain')]
        for root in roots:
            root.mkdir()
            options = manifest if root == roots[-1] else dict(manifest, permissions=['storage'])
            (root / 'manifest.json').write_text(json.dumps(options), encoding='utf-8')
            (root / 'library.html').write_text('<title>Reading list</title>', encoding='utf-8')
            (root / 'bookmarks.js').write_text(script, encoding='utf-8')
        instances = connected(browser, extensions=tuple(roots)) if isinstance(browser, Native) else nullcontext(browser)
        with instances as client:
            for root in roots:
                identity = extension_path_id(root)
                if not isinstance(browser, Native):
                    installed = client.send('Extensions.loadUnpacked', {'path': str(root.resolve())})
                    if installed['id'] != identity:
                        raise ValueError('unexpected reading list installation')
                expected = ['no permission', 'undefined'] if root == roots[-1] else [
                    ['empty', 'empty', True], {'book': '茶', 'page': 3},
                    ['empty', 'options', True], {'book': 'π', 'page': 8},
                ]
                with capture.visit(client, f'chrome-extension://{identity}/library.html') as page:
                    result = client.send('Runtime.evaluate', {
                        'expression': expression + '.then(JSON.stringify)', 'returnByValue': True, 'awaitPromise': True,
                    }, session=page, timeout=10)
                    value = result['result'].get('value')
                    if not isinstance(value, str) or json.loads(value) != expected:
                        raise ValueError(f'expected shared worker settings {expected!r}, got {result!r}')
    print('module worker and settings page shared changes only within the authorized package', flush=True)


def background_scripting(browser: Path, worker: str, order: str, menu: bytes) -> None:
    origin = 'http://127.0.0.1/*'
    manifest = {
        'manifest_version': 3, 'name': 'Orders', 'version': '1', 'permissions': ['scripting'],
        'background': {'scripts': ['worker.js'], 'type': 'module'}, 'host_permissions': [origin],
        'content_scripts': [{'matches': [origin], 'js': ['start.js'], 'run_at': 'document_start'}],
    }
    trigger = """document.addEventListener('DOMContentLoaded', async () => {
        const a = await chrome.runtime.sendMessage({});
        const b = await chrome.runtime.sendMessage({});
        document.documentElement.dataset.reply = JSON.stringify([chrome.runtime.id, a, b]);
    });"""
    with tempfile.TemporaryDirectory() as directory, application('', assets={'/menu': ('text/html', menu)}) as (url, _, _, _):
        root = Path(directory).resolve()
        for name, source in [('start.js', trigger), ('worker.js', worker), ('order.js', order),
                             ('manifest.json', json.dumps(manifest))]:
            (root / name).write_text(source, encoding='utf-8')
        with unpacked(browser, root) as client, capture.visit(client, url) as page:
            deadline = time.monotonic() + 8
            while not (receipt := text(client, page, "document.documentElement.dataset.reply || ''")):
                if time.monotonic() >= deadline:
                    raise TimeoutError('no scripting receipt from the background page')
                time.sleep(.025)
            identity, *records = json.loads(receipt)
            if not identity or records != [[i - 1, 0, i, [i, f'Order {i}"tea', identity]] for i in (1, 2)]:
                raise ValueError(f'background script results differ: {receipt!r}')
            if text(client, page, 'orders + "/" + document.title') != '44/Order 2':
                raise ValueError('expected an isolated world with a shared title')
    print('background page injected into the sending tab with host permission', flush=True)


def extension_world_limit(client: capture.Cdp, page: str, *, injected: bool) -> None:
    frame = client.send('Page.getFrameTree', session=page)['frameTree']['frame']['id']

    def create(name: str, **options: bool) -> int:
        params = {'frameId': frame, 'worldName': name, **options}
        return client.send('Page.createIsolatedWorld', params, session=page)['executionContextId']

    def refused(message: str, **options: bool) -> None:
        try:
            create('blocked', **options)
        except CdpError as error:
            if error.error.get('code') == -32000 and error.error.get('message') == message:
                return
            raise
        raise ValueError(f'unexpected inspector grant with {options!r}')

    refused('Universal access is unavailable', grantUniveralAccess=True)
    refused('Universal access is unavailable', grantUniversalAccess=True)
    count = 31 if injected else 32
    worlds = [create(f'control-{i}') for i in range(count)]
    refused('Isolated world limit reached')
    if len(set(worlds)) != count or create('control-0') != worlds[0]:
        raise ValueError('an extension and inspector shared a world or lost a named slot')


def retire_injection(client: capture.Cdp, identity: str, page: str, popup: str) -> None:
    worker, session = worker_session(client, identity)
    text(client, popup, """globalThis.pendingOrder = chrome.tabs.query({active:true, currentWindow:true}).then(
        ([tab]) => chrome.runtime.sendMessage({tabId:tab.id, hold:true})).catch(() => 'closed'); ''""")
    client.evaluate(page, """new Promise(resolve => {
        if (document.title === 'Holding') return resolve(true);
        new MutationObserver((_, observer) => {
            if (document.title !== 'Holding') return;
            observer.disconnect();
            resolve(true);
        }).observe(document.head, {subtree:true, childList:true, characterData:true});
    })""", timeout=5)
    if not client.send('Target.closeTarget', {'targetId': worker})['success']:
        raise ValueError('worker with a pending script did not close')
    if client.wait_event('Target.detachedFromTarget', timeout=6).get('sessionId') != session:
        raise ValueError('wrong target detached while cancelling an injection')
    result = client.evaluate(popup, """(async () => {
        const cancelled = await pendingOrder;
        const [tab] = await chrome.tabs.query({active:true, currentWindow:true});
        const fresh = await chrome.runtime.sendMessage({tabId:tab.id, release:true});
        return [cancelled, fresh];
    })()""", timeout=10)
    if result != ['closed', 'fresh'] or text(client, page, 'document.title') != 'Order 2':
        raise ValueError(f'wrong result across worker replacement: {result!r}')
    print('worker closure cancelled the injection and the new worker ignored its late result', flush=True)


def native_map_refusals(client: capture.Cdp, page: str, popup: str) -> None:
    for shape, change in [
        ('accessor', """Object.defineProperty(items, 'tea', {
            enumerable:true, get(){ document.title = 'Getter ran'; return 2; }
        })"""),
        ('cycle', 'items.self = items'),
    ]:
        expression = f"""(() => {{
            const items = new Map();
            {change};
            document.title = 'Page {shape}';
            return items;
        }})()"""
        try:
            client.evaluate(page, expression, timeout=10)
        except capture.CdpError as error:
            if error.error.get('code') != -32000:
                raise
        else:
            raise ValueError(f'copied a page map with {shape}')
        if text(client, page, 'document.title') != f'Page {shape}':
            raise ValueError(f'page map with {shape} did not reach the copier intact')
        result = client.evaluate(popup, f"""chrome.tabs.query({{active:true, currentWindow:true}}).then(
            ([tab]) => chrome.runtime.sendMessage({{tabId:tab.id, map:{json.dumps(shape)}}}))""", timeout=10)
        if result != 'denied' or text(client, page, 'document.title') != f'Script {shape}':
            raise ValueError(f'isolated map with {shape} did not fail without side effects')
    text(client, page, "document.title = 'Order 2'")
    print('page and injected maps refused accessors and cycles without running getters', flush=True)


def extension_scripting(browser: Native | capture.Cdp, *, direct: bool = False) -> None:
    worker = """let held;
    chrome.runtime.onMessage.addListener((request, sender, respond) => {
        if (request.item) {
            if (sender.frameId !== 0 || sender.tab?.id !== request.owner) return false;
            if (request.item === 'first') {
                held = respond;
                return true;
            }
            respond('two');
            held('one');
            held = undefined;
            return false;
        }
        const tabId = request.tabId ?? sender.tab?.id;
        async function apply() {
            const target = {tabId};
            if (request.map) {
                const [frame] = await chrome.scripting.executeScript({target, args:[request.map], func: shape => {
                    const items = new Map([['internal', 17]]);
                    if (shape === 'accessor' || shape === 'cycle') {
                        if (shape === 'cycle') items.self = items;
                        else Object.defineProperty(items, 'tea', {
                            enumerable:true, get(){ document.title = 'Getter ran'; return 2; }
                        });
                        document.title = 'Script ' + shape;
                        return items;
                    }
                    items.order = {name:'tea', quantity:2};
                    return [new Map(), items];
                }});
                return frame.result;
            }
            if (request.hold) {
                const [frame] = await chrome.scripting.executeScript({
                    target, func: () => new Promise(resolve => {
                        globalThis.releaseOrder = resolve;
                        document.title = 'Holding';
                    })
                });
                return frame.result;
            }
            if (request.release) {
                const [frame] = await chrome.scripting.executeScript({target, func: () => {
                    releaseOrder('stale');
                    delete globalThis.releaseOrder;
                    document.title = 'Order ' + orders;
                    return 'fresh';
                }});
                return frame.result;
            }
            if (request.nested) {
                const inject = item => chrome.scripting.executeScript({
                    target, func: (item, owner) => chrome.runtime.sendMessage({item, owner}), args: [item, tabId]
                }).then(([frame]) => frame.result);
                const missing = () => chrome.scripting.executeScript({target, files: ['missing.js']})
                    .then(() => 'unexpected', () => 'missing');
                return Promise.all([inject('first'), missing(), inject('second')]);
            }
            if (request.storage) {
                const area = chrome.storage.local;
                await area.setAccessLevel({accessLevel: 'TRUSTED_CONTEXTS'});
                await area.set({order: 42});
                try {
                    await area.setAccessLevel({accessLevel: 'TRUSTED_AND_UNTRUSTED_CONTEXTS'});
                    return 'expanded access';
                } catch {}
                const [probe] = await chrome.scripting.executeScript({
                    target, world: 'ISOLATED', func: async () => {
                        if (!chrome.storage?.local) return 'unavailable';
                        try { await chrome.storage.local.get('order'); } catch { return 'blocked'; }
                        return 'readable';
                    }
                });
                return [(await area.get('order')).order, probe.result];
            }
            if (request.all) {
                const frames = await chrome.scripting.executeScript({target: {tabId, allFrames: true}, files: ['order.js']});
                return frames.length;
            }
            const [before] = await chrome.scripting.executeScript({
                target, func: () => globalThis.orders || 0
            });
            const [changed] = await chrome.scripting.executeScript({
                target: {tabId, frameIds: [0]}, files: ['order.js'], injectImmediately: true
            });
            const [after] = await chrome.scripting.executeScript({
                target, world: 'ISOLATED', func: suffix => [orders, document.title + suffix, chrome.runtime.id], args: ['"tea']
            });
            const [settled] = await chrome.scripting.executeScript({
                target, func: async () => {
                    await new Promise(done => setTimeout(done, 20));
                    return {count: orders, title: document.title, items: [{name: 'tea', quantity: orders}], extra: []};
                }
            });
            if (settled.frameId !== 0 || settled.result.count !== after.result[0] ||
                settled.result.title !== 'Order ' + after.result[0] || settled.result.items[0].name !== 'tea' ||
                settled.result.items[0].quantity !== after.result[0] || settled.result.extra.length !== 0)
                throw new Error('wrong asynchronous result');
            try {
                await chrome.scripting.executeScript({target, files: ['missing.js']});
                return 'missing file accepted';
            } catch {
                return [before.result, changed.frameId, changed.result, after.result];
            }
        }
        apply().then(respond, () => respond('denied'));
        return true;
    });"""
    popup = """globalThis.receipt = (async () => {
        const [tab] = await chrome.tabs.query({active: true, currentWindow: true});
        const first = await chrome.runtime.sendMessage({tabId: tab.id});
        const second = await chrome.runtime.sendMessage({tabId: tab.id});
        return JSON.stringify([first, second]);
    })();
    document.title = 'Started';"""
    order = """globalThis.orders = (globalThis.orders || 0) + 1;
    document.title = 'Order ' + orders;
    orders"""
    manifest = {
        'manifest_version': 3, 'name': 'Orders', 'version': '1', 'action': {'default_popup': 'popup.html'},
        'background': {'service_worker': 'worker.js', 'type': 'module'},
    }
    html = '<!doctype html><title>Starting</title><script type=module src="read.js"></script>'
    menu = b'<!doctype html><title>Cart</title><link rel=icon href=data:,><script>globalThis.orders = 44</script>'
    if direct:
        if not isinstance(browser, Path):
            raise ValueError('expected a direct host launcher')
        background_scripting(browser, worker, order, menu)
        return
    with tempfile.TemporaryDirectory() as directory, application('', assets={'/menu': ('text/html', menu)}) as (url, _, _, _):
        root = Path(directory)
        identity = extension_path_id(root)
        for name, source in [('worker.js', worker), ('read.js', popup), ('popup.html', html), ('order.js', order)]:
            (root / name).write_text(source, encoding='utf-8')
        for grant in (False, True):
            permissions = ['activeTab', 'scripting'] if grant else ['scripting']
            if grant and isinstance(browser, Native):
                permissions.append('storage')
            (root / 'manifest.json').write_text(json.dumps({**manifest, 'permissions': permissions}), encoding='utf-8')
            with unpacked(browser, root) as client, capture.visit(client, url) as page:
                if grant and isinstance(browser, Native):
                    (root / 'order.js').write_text("document.title = 'late source'", encoding='utf-8')
                target, session = open_popup(client, identity, url, 'Started')
                result = client.send('Runtime.evaluate', {
                    'expression': 'globalThis.receipt', 'returnByValue': True, 'awaitPromise': True,
                }, session=session, timeout=10)
                observed = result['result'].get('value')
                want = [[i - 1, 0, i, [i, f'Order {i}"tea', identity]] for i in (1, 2)] if grant else ['denied', 'denied']
                if not isinstance(observed, str) or json.loads(observed) != want:
                    raise ValueError(f'unexpected scripting result with {permissions}: {result!r}')
                if text(client, page, 'orders + "/" + document.title') != ('44/Order 2' if grant else '44/Cart'):
                    raise ValueError('script changed the wrong world or failed to update the shared document')
                if grant:
                    copied = client.evaluate(session, """chrome.tabs.query({active:true, currentWindow:true}).then(
                        ([tab]) => chrome.runtime.sendMessage({tabId: tab.id, map:true}))""", timeout=10)
                    if copied != [{}, {'order': {'name': 'tea', 'quantity': 2}}]:
                        raise ValueError(f'unexpected scripting map result: {copied!r}')
                    print('map result copied only its own data fields', flush=True)
                    if isinstance(browser, Native):
                        native_map_refusals(client, page, session)
                if isinstance(browser, Native):
                    extension_world_limit(client, page, injected=grant)
                if grant and isinstance(browser, Native):
                    result = client.send('Runtime.evaluate', {
                        'expression': """chrome.tabs.query({active:true, currentWindow:true}).then(
                            ([tab]) => chrome.runtime.sendMessage({tabId: tab.id, storage: true})).then(JSON.stringify)""",
                        'returnByValue': True, 'awaitPromise': True,
                    }, session=session, timeout=10)
                    if result['result'].get('value') != '[42,"unavailable"]':
                        raise ValueError(f'isolated world storage policy changed: {result!r}')
                    nested = client.evaluate(session, """chrome.tabs.query({active:true, currentWindow:true}).then(
                        ([tab]) => chrome.runtime.sendMessage({tabId: tab.id, nested: true}))""", timeout=10)
                    if nested != ['one', 'missing', 'two']:
                        raise ValueError(f'nested injection replies changed: {nested!r}')
                    print('injected scripts awaited their worker and kept out-of-order replies separate', flush=True)
                    retire_injection(client, identity, page, session)
                    if text(client, page, "document.body.append(document.createElement('iframe')); String(document.querySelectorAll('iframe').length)") != '1':
                        raise ValueError('missing frame for allFrames control')
                    result = client.send('Runtime.evaluate', {
                        'expression': """chrome.tabs.query({active:true, currentWindow:true}).then(
                            ([tab]) => chrome.runtime.sendMessage({tabId: tab.id, all: true}))""",
                        'returnByValue': True, 'awaitPromise': True,
                    }, session=session, timeout=10)
                    if result['result'].get('value') != 'denied' or text(client, page, 'document.title') != 'Order 2':
                        raise ValueError(f'allFrames request executed only in the top frame: {result!r}')
                if client.send('Target.closeTarget', {'targetId': target}) != {'success': True}:
                    raise ValueError('failed to close scripting popup')
                if client.wait_event('Target.detachedFromTarget', timeout=10).get('sessionId') != session:
                    raise ValueError('scripting popup detached the wrong session')
    print('worker scripting required activeTab, reused a private global and shared only the DOM', flush=True)


def extension_sender(browser: Native | capture.Cdp) -> None:
    manifest = {
        'manifest_version': 3, 'name': 'Orders', 'version': '1', 'options_page': 'options.html',
        'action': {'default_popup': 'popup.html'},
        'background': {'service_worker': 'from.js', 'type': 'module'},
        'content_scripts': [{'matches': ['http://127.0.0.1/*'], 'js': ['receipt.js'], 'run_at': 'document_start'}],
    }
    source = """chrome.runtime.onMessage.addListener((request, sender, respond) => {
        respond({id: sender.id, tab: sender.tab?.id, frame: sender.frameId, order: request.order});
    });"""
    content = """document.addEventListener('DOMContentLoaded', async () => {
        const result = await chrome.runtime.sendMessage({order: 7, tab: {id: -1}, frameId: 42, id: 'fake'});
        document.documentElement.dataset.reply = JSON.stringify(result);
    });"""
    page_module = """globalThis.receipt = (async () => {
        const [active] = await chrome.tabs.query({active: true, currentWindow: true});
        const result = await chrome.runtime.sendMessage({order: 8, tab: {id: -1}});
        return JSON.stringify([active.id, result]);
    })();
    document.title = 'Loaded';"""
    html = '<!doctype html><title>Orders</title><script type=module src="read.js"></script>'

    def details(session: str) -> tuple[int, dict[str, object]]:
        result = client.send('Runtime.evaluate', {
            'expression': 'globalThis.receipt', 'returnByValue': True, 'awaitPromise': True,
        }, session=session, timeout=10)
        value = result['result'].get('value')
        if not isinstance(value, str):
            raise ValueError(f'expected a sender record: {result!r}')
        number, sender = json.loads(value)
        if type(number) is not int or number <= 0 or not isinstance(sender, dict):
            raise ValueError(f'invalid extension sender response: {result!r}')
        return number, sender

    menu = b'<!doctype html><title>Cart</title><link rel=icon href=data:,>'
    with tempfile.TemporaryDirectory() as directory, application('', assets={'/menu': ('text/html', menu)}) as (url, requests, _, _):
        root = Path(directory)
        identity = extension_path_id(root)
        for name, data in [('manifest.json', json.dumps(manifest)), ('popup.html', html), ('options.html', html),
                           ('read.js', page_module), ('from.js', source), ('receipt.js', content)]:
            (root / name).write_text(data, encoding='utf-8')
        with unpacked(browser, root) as client:
            with capture.visit(client, url) as page:
                expect_paths(requests, '/menu')
                deadline = time.monotonic() + 5
                while not (value := text(client, page, "document.documentElement.dataset.reply || ''")):
                    if time.monotonic() >= deadline:
                        raise TimeoutError('missing content-script sender')
                    time.sleep(.025)
                target, popup = open_popup(client, identity, url, 'Loaded')
                owner, sender = details(popup)
                if json.loads(value) != {'id': identity, 'tab': owner, 'frame': 0, 'order': 7}:
                    raise ValueError(f'wrong content-script sender for {owner}: {value!r}')
                if sender != {'id': identity, 'order': 8}:
                    raise ValueError(f'popup sender differs: {sender!r}')
                if client.send('Target.closeTarget', {'targetId': target}) != {'success': True}:
                    raise ValueError('failed to close sender popup')
                if client.wait_event('Target.detachedFromTarget', timeout=10).get('sessionId') != popup:
                    raise ValueError('sender popup detached the wrong session')
            with capture.visit(client, f'chrome-extension://{identity}/options.html') as page:
                number, sender = details(page)
                if number == owner or sender != {'id': identity, 'tab': number, 'frame': 0, 'order': 8}:
                    raise ValueError(f'wrong settings sender for {number}: {sender!r}')
    print('worker received the browser tab number and frame for content and options, neither for popup', flush=True)


def tab_request(client: capture.Cdp, page: str, key: str | int = 'sender') -> object:
    text(client, page, f"""delete document.documentElement.dataset.reply;
        document.documentElement.dataset.request = {json.dumps(str(key))};
        document.dispatchEvent(new Event('order')); ''""")
    deadline = time.monotonic() + 5
    while not (reply := text(client, page, "document.documentElement.dataset.reply || ''")):
        if time.monotonic() >= deadline:
            raise TimeoutError(f'missing tab worker response for {key}')
        time.sleep(.025)
    return json.loads(reply)


def worker_session(client: capture.Cdp, identity: str) -> tuple[str, str]:
    targets = client.send('Target.getTargets')['targetInfos']
    worker, = [item['targetId'] for item in targets if item['type'] == 'service_worker' and
               item['url'].startswith(f'chrome-extension://{identity}/')]
    session = client.send('Target.attachToTarget', {'targetId': worker, 'flatten': True})['sessionId']
    return worker, session


def local_extension_read(client: capture.Cdp, identity: str) -> None:
    _, worker = worker_session(client, identity)
    url = 'https://localhost/item'
    client.send('Fetch.enable', {'patterns': [{'urlPattern': 'https://localhost/*'}]}, session=worker)
    with socket.create_server(('127.0.0.1', 443)) as listener:
        for local in (True, False):
            headers = {'Authorization': 'fixture'} if local else {}
            script = f"""globalThis.readResult = 'waiting';
                fetch('{url}', {{credentials:'omit', headers:{json.dumps(headers)}}})
                    .then(() => readResult='loaded', error => readResult=error.name); 'started'"""
            text(client, worker, script)
            event = client.wait_event('Fetch.requestPaused', session=worker, timeout=5)
            request = event['request']
            if request['url'] != url or request['method'] != 'GET' or {
                name.lower() for name in request['headers']
            } & {'cookie', 'authorization'}:
                raise ValueError('unexpected extension read or credentials in the browser')
            client.send('Fetch.continueRequest', {'requestId': event['requestId']}, session=worker)
            if not local:
                listener.settimeout(5)
                connection, _ = listener.accept()
                connection.close()
            deadline = time.monotonic() + 5
            while (state := text(client, worker, 'readResult')) == 'waiting' and time.monotonic() < deadline:
                time.sleep(.025)
            if state != 'TypeError':
                raise ValueError(f'expected a failed read, saw {state!r}')
            if select.select([listener], [], [], 0)[0]:
                raise ValueError('unexpected connection after continuing the worker read')
    client.send('Target.detachFromTarget', {'sessionId': worker})
    if client.wait_event('Target.detachedFromTarget', timeout=5)['sessionId'] != worker:
        raise ValueError('wrong worker detached')
    print('local worker read stayed offline, ordinary GET reached the listener', flush=True)


def extension_assets(browser: Native | capture.Cdp) -> None:
    manifest = {
        'manifest_version': 3, 'name': 'Save image', 'version': '1',
        'action': {'default_popup': 'popup.html'},
        'background': {'service_worker': 'worker.js', 'type': 'module'},
    }
    worker = """chrome.runtime.onMessage.addListener((url, sender, respond) => {
    async function read() {
        const bundle = await fetch(chrome.runtime.getURL('inject/receipt/loader.js'));
        const source = await bundle.text();
        try {
            const image = await fetch(url, {credentials:'omit', signal:AbortSignal.timeout(4000)});
            const bytes = new Uint8Array(await image.arrayBuffer());
            return [source, image.status, image.headers.get('Content-Type').split(';')[0], btoa(String.fromCharCode(...bytes))];
        } catch (error) {
            return [source, 'denied'];
        }
    }
    read().then(respond, error => respond(String(error)));
    return true;
});"""
    html = b'<!doctype html><title>Order</title><link rel=icon href=data:,>'
    png = striped_png(indexed=True)
    path = '/tile.png?order=1'
    assets = {'/menu': ('text/html', html), path: ('image/png', png), '/tile.jpg': ('image/jpeg', SAMPLE_JPEG.read_bytes())}
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        identity = extension_path_id(root)
        (root / 'worker.js').write_text(worker, encoding='utf-8')
        (root / 'popup.html').write_text('<!doctype html><title>Save</title>', encoding='utf-8')
        loader = root / 'inject/receipt/loader.js'
        loader.parent.mkdir(parents=True)
        cases = [(False, False), (True, False)]
        if isinstance(browser, Native):
            cases.append((True, True))
        for grant, local_read in cases:
            permissions = ['activeTab', 'scripting'] if grant else ['scripting']
            package = {**manifest, 'permissions': permissions}
            if local_read:
                permissions.append('webRequest')
                package['host_permissions'] = ['https://localhost/*']
            (root / 'manifest.json').write_text(json.dumps(package), encoding='utf-8')
            loader.write_text('const receipt = 21;', encoding='utf-8')
            observed: SimpleQueue[tuple[str, dict[str, str]]] = SimpleQueue()
            with application('', assets=assets, observed=observed) as (url, requests, _, _), unpacked(browser, root) as client:
                with capture.visit(client, url) as page:
                    if text(client, page, "document.cookie = 'private=value'; document.cookie") != 'private=value':
                        raise ValueError('missing cookie control')
                    if isinstance(browser, Native):
                        loader.write_text('throw Error("replaced")', encoding='utf-8')
                    target, popup = open_popup(client, identity, url, 'Save')
                    def read_asset(resource: str, expected: list[str | int]) -> None:
                        address = url.removesuffix('/menu') + resource + '#part'
                        result = client.send('Runtime.evaluate', {
                            'expression': f'chrome.runtime.sendMessage({json.dumps(address)})',
                            'returnByValue': True, 'awaitPromise': True,
                        }, session=popup, timeout=10)
                        if result['result'].get('value') != ['const receipt = 21;', *expected]:
                            raise ValueError(f'worker fetch of {resource} with grant={grant} returned {result!r}')

                    read_asset(path, [200, 'image/png', base64.b64encode(png).decode()] if grant else ['denied'])
                    expect_paths(requests, '/menu')
                    observed.get(timeout=5)
                    if grant:
                        name, headers = observed.get(timeout=5)
                        if name != path or 'cookie' in headers:
                            raise ValueError(f'wrong path or credentials for {name}')
                    elif isinstance(browser, Native) and not observed.empty():
                        raise ValueError('an ungranted request reached the server')
                    if local_read:
                        read_asset('/tile.jpg', ['denied'])
                        name, headers = observed.get(timeout=5)
                        if name != '/tile.jpg' or 'cookie' in headers:
                            raise ValueError(f'wrong JPEG path or credentials for {name}')
                        local_extension_read(client, identity)
                    client.send('Target.closeTarget', {'targetId': target})
                    if client.wait_event('Target.detachedFromTarget', timeout=10).get('sessionId') != popup:
                        raise ValueError('wrong asset popup detached')
    print('installed worker read a bundle and exact PNG, required activeTab and omitted page cookies', flush=True)


def extension_offscreen(browser: Native | capture.Cdp) -> None:
    manifest = {
        'manifest_version': 3, 'name': 'Orders', 'version': '1',
        'options_page': 'dashboard.html', 'permissions': ['offscreen'],
        'background': {'type': 'module', 'service_worker': 'orders.js'},
        'content_scripts': [{'matches': ['http://127.0.0.1/*'], 'js': ['load.js'], 'run_at': 'document_start'}],
    }
    worker = """
const path = 'features/orders/helper.html';
const helper = chrome.runtime.getURL(path);
const contexts = url => chrome.runtime.getContexts({contextTypes: ['OFFSCREEN_DOCUMENT'], documentUrls: [url]});
const create = url => chrome.offscreen.createDocument({url, reasons:['BLOBS'], justification:'Prepare a receipt.'});
async function denied(operation) {
    try { await operation(); return false; } catch { return true; }
}
async function run(key) {
    if (key === 'price') return 7;
    if (key === 'open') {
        const before = (await chrome.tabs.query({})).map(tab => tab.id).join();
        if ((await contexts(helper)).length) throw Error('already open');
        await create(path);
        const [entry] = await contexts(helper);
        const result = await chrome.runtime.sendMessage({qty:3});
        return [typeof entry.contextId, entry.contextType, entry.documentUrl === helper,
            entry.documentOrigin === new URL(helper).origin, entry.tabId, entry.incognito,
            (await contexts(chrome.runtime.getURL('wrong.html'))).length,
            before === (await chrome.tabs.query({})).map(tab => tab.id).join(), result,
            await denied(() => create(path)), (await contexts(helper))[0].contextId === entry.contextId];
    }
    if (key === 'close') {
        await chrome.offscreen.closeDocument();
        return [(await contexts(helper)).length, await denied(() => chrome.offscreen.closeDocument()),
            await denied(() => chrome.runtime.sendMessage({qty:1}))];
    }
    if (key === 'foreign') return await denied(() => create('https://example.invalid/'));
    throw Error('unknown command');
}
chrome.runtime.onMessage.addListener((key, sender, reply) => {
    run(key).then(reply, error => reply('failed: ' + String(error)));
    return true;
});
"""
    script = """
const node = document.documentElement;
const label = new Blob(['tea π'], {type:'text/plain'});
const address = URL.createObjectURL(label);
chrome.runtime.onMessage.addListener((item, sender, reply) => {
    if (sender.id !== chrome.runtime.id || !item.qty) return;
    chrome.runtime.sendMessage('price').then(price => {
        reply([price * item.qty, document.title, !!node, address.startsWith('blob:'), typeof chrome.tabs]);
        URL.revokeObjectURL(address);
    });
    return true;
});
"""
    content = """document.addEventListener('order', async () => {
    const node = document.documentElement;
    node.dataset.reply = JSON.stringify(await chrome.runtime.sendMessage(node.dataset.request));
});"""
    menu = b'<!doctype html><link rel="icon" href="data:,"><title>Orders</title>'
    with tempfile.TemporaryDirectory() as directory, application('', assets={'/menu': ('text/html', menu)}) as (url, requests, _, _):
        root = Path(directory).resolve()
        (root / 'manifest.json').write_text(json.dumps(manifest))
        (root / 'orders.js').write_text(worker)
        (root / 'dashboard.html').write_text('<!doctype html><title>Orders</title>')
        (root / 'load.js').write_text(content)
        helpers = root / 'features/orders'
        helpers.mkdir(parents=True)
        (helpers / 'helper.html').write_text('<!doctype html><title>Receipt</title><script type="module" src="./helper.js"></script>')
        (helpers / 'helper.js').write_text(script)
        with unpacked(browser, root) as client, capture.visit(client, url) as page:
            if tab_request(client, page, 'foreign') is not True:
                raise ValueError('accepted an external offscreen page')
            for _ in range(2):
                state = tab_request(client, page, 'open')
                if state != ['string', 'OFFSCREEN_DOCUMENT', True, True, -1, False, 0, True,
                             [21, 'Receipt', True, True, 'undefined'], True, True]:
                    raise ValueError(f'unexpected offscreen context: {state!r}')
                closed = tab_request(client, page, 'close')
                if closed != [0, True, True]:
                    raise ValueError(f'live recipient after closing offscreen document: {closed!r}')
            expect_paths(requests, '/menu')
    print('offscreen document created a blob, exchanged nested messages and reopened without a tab', flush=True)


def extension_broadcast(browser: Native | capture.Cdp, *, service: bool = True) -> None:
    entry = {'service_worker': 'orders.js'} if service else {'scripts': ['orders.js']}
    manifest = {
        'manifest_version': 3, 'name': 'Orders', 'version': '1',
        'options_page': 'dashboard.html',
        'background': {'type': 'module', **entry},
        'content_scripts': [{'matches': ['http://127.0.0.1/*'], 'js': ['load.js'], 'run_at': 'document_start'}],
    }
    worker = """
chrome.runtime.onMessage.addListener((key, sender, reply) => {
    if (key === 'price') { reply(7); return; }
    (async () => {
        if (key === 'open') {
            const url = chrome.runtime.getURL('dashboard.html');
            await chrome.tabs.create({url, active: true});
            return url;
        }
        return await chrome.runtime.sendMessage({qty: 3});
    })().then(reply, () => reply('unavailable'));
    return true;
});
"""
    dashboard = """
const {runtime} = chrome;
function order(item, sender, reply) {
    if (sender.id !== runtime.id || sender.tab || !item.qty) return;
    runtime.sendMessage('price').then(price => { reply(price * item.qty); reply(999); });
    return true;
}
runtime.onMessage.addListener(order);
if (runtime.onMessage.hasListener(order)) document.title = 'Ready';
"""
    content = """document.addEventListener('order', async () => {
    const node = document.documentElement;
    node.dataset.reply = JSON.stringify(await chrome.runtime.sendMessage(node.dataset.request));
});"""
    menu = b'<!doctype html><link rel="icon" href="data:,"><title>Orders</title>'
    with tempfile.TemporaryDirectory() as directory, application('', assets={'/menu': ('text/html', menu)}) as (url, requests, _, _):
        root = Path(directory).resolve()
        (root / 'manifest.json').write_text(json.dumps(manifest))
        (root / 'orders.js').write_text(worker)
        (root / 'dashboard.html').write_text('<!doctype html><title>Orders</title><script src="dashboard.js"></script>')
        (root / 'dashboard.js').write_text(dashboard)
        (root / 'load.js').write_text(content)
        with unpacked(browser, root) as client, capture.visit(client, url) as page:
            address = tab_request(client, page, 'open')
            if not isinstance(address, str) or not address.endswith('/dashboard.html'):
                raise ValueError(f'failed to open listener: {address!r}')
            target = extension_target(client, address, 'Ready' if service else None)
            session = client.send('Target.attachToTarget', {'targetId': target, 'flatten': True})['sessionId']
            if text(client, session, 'document.title') != 'Ready':
                raise ValueError('listener unavailable')
            result = tab_request(client, page, 'quote')
            if result != 21:
                raise ValueError(f'expected first dashboard response, got {result!r}')
            client.send('Target.closeTarget', {'targetId': target})
            if client.wait_event('Target.detachedFromTarget', timeout=10).get('sessionId') != session:
                raise ValueError('unexpected listener session detached')
            closed = tab_request(client, page, 'quote')
            if closed != 'unavailable':
                raise ValueError(f'expected rejection without a recipient, got {closed!r}')
            expect_paths(requests, '/menu')
    print('worker reached its packaged page, handled a nested message and rejected after close', flush=True)


def extension_external(browser: Native | capture.Cdp, *, service: bool = True) -> None:
    entry = {'service_worker': 'orders.js'} if service else {'scripts': ['orders.js']}
    manifest = {
        'manifest_version': 3, 'name': 'Orders', 'version': '1',
        'background': {'type': 'module', **entry},
        'externally_connectable': {'matches': ['http://127.0.0.1/*']},
    }
    worker = """
chrome.runtime.onMessage.addListener((_, sender, reply) => reply('internal'));
chrome.runtime.onMessageExternal.addListener((order, sender, reply) => {
    setTimeout(() => reply([order.drink, sender.url, sender.origin, sender.frameId,
        sender.id ?? null, sender.tab?.id, sender.tab?.url ?? null]), 10);
    return true;
});
"""
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory).resolve()
        (root / 'manifest.json').write_text(json.dumps(manifest))
        (root / 'orders.js').write_text(worker)
        package = extension_path_id(root)
        menu = f"""<!doctype html><link rel="icon" href="data:,"><title>Orders</title>
<script>
document.addEventListener('order', async () => {{
    const node = document.documentElement;
    const runtime = globalThis.chrome?.runtime;
    if (!runtime?.sendMessage) {{ node.dataset.reply = '"absent"'; return; }}
    try {{
        const order = {{drink: 'tea π', url: 'http://unrelated.invalid/', tabId: -1}};
        const [first, second, wrong] = await Promise.all([
            runtime.sendMessage('{package}', order),
            new Promise(resolve => runtime.sendMessage('{package}', {{drink: 'coffee'}}, resolve)),
            runtime.sendMessage('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', order).then(() => 'accepted', e => e.message)
        ]);
        node.dataset.reply = JSON.stringify([runtime.id ?? null, first, second, wrong]);
    }} catch (e) {{ node.dataset.reply = JSON.stringify(String(e)); }}
}});
</script>""".encode()
        with application('', assets={'/menu': ('text/html', menu)}) as (url, _, _, _), unpacked(browser, root) as client:
            tabs = set()
            with capture.visit(client, url) as first, capture.visit(client, url) as second:
                for page in (first, second):
                    value = tab_request(client, page)
                    if not isinstance(value, list) or len(value) != 4 or not isinstance(value[1], list):
                        raise ValueError(f'missing external reply: {value}')
                    tab = value[1][5]
                    sender = [url, url.removesuffix('/menu'), 0, None, tab, url]
                    if type(tab) is not int or tab <= 0 or value != [
                        None, ['tea π', *sender], ['coffee', *sender], 'Could not establish connection. Receiving end does not exist.',
                    ]:
                        raise ValueError(f'wrong external sender: {value}')
                    tabs.add(tab)
                if len(tabs) != 2:
                    raise ValueError(f'expected separate senders: {tabs}')
            with capture.visit(client, url.replace('127.0.0.1', 'localhost')) as other:
                if tab_request(client, other) != 'absent':
                    raise ValueError('runtime visible to unmatched origin')


def extension_rules(browser: Native | capture.Cdp) -> None:
    manifest = {
        'manifest_version': 3, 'name': 'Orders', 'version': '1', 'options_page': 'options.html',
        'permissions': ['declarativeNetRequestWithHostAccess'], 'host_permissions': ['http://127.0.0.1/*'],
        'declarative_net_request': {'rule_resources': [{'id': 'orders', 'enabled': True, 'path': 'rules/order.json'}]},
    }
    observed: SimpleQueue[tuple[str, dict[str, str]]] = SimpleQueue()
    menu = b'<!doctype html><title>Orders</title><link rel=icon href=data:,>'
    with application('', assets={'/menu': ('text/html', menu)}, observed=observed) as (url, _, release, _), tempfile.TemporaryDirectory() as directory:
        release.set()
        origin = url.removesuffix('/menu')
        rule = {
            'id': 1, 'priority': 1,
            'action': {'type': 'modifyHeaders', 'requestHeaders': [
                {'header': name, 'operation': 'set', 'value': value}
                for name, value in [('Origin', origin), ('Referer', origin + '/')]
            ]},
            'condition': {'urlFilter': '||' + origin.removeprefix('http://') + '/api/Items/', 'resourceTypes': ['xmlhttprequest']},
        }
        root = Path(directory).resolve()
        (root / 'rules').mkdir()
        (root / 'rules' / 'order.json').write_text(json.dumps([rule]))
        (root / 'manifest.json').write_text(json.dumps(manifest))
        (root / 'options.html').write_text('<!doctype html><title>Options</title>')

        def receipts(address: str) -> dict[str, tuple[str | None, str | None]]:
            with capture.visit(client, address) as page:
                text(client, page, """globalThis.done = '';
                Promise.all(['/api/items/tea', '/api/availability/tea'].map(async path => (await fetch(path)).ok))
                    .then(results => done = results.join()); ''""")
                deadline = time.monotonic() + 5
                while text(client, page, 'globalThis.done') != 'true,true':
                    if time.monotonic() >= deadline:
                        raise TimeoutError('missing rule fixture response')
                    time.sleep(.025)
            headers = {}
            while not observed.empty():
                path, fields = observed.get_nowait()
                if path.startswith('/api/'):
                    headers[path] = (fields.get('origin'), fields.get('referer'))
            return headers

        with unpacked(browser, root) as client:
            sent = receipts(url)
            if sent != {'/api/items/tea': (origin, origin + '/'), '/api/availability/tea': (None, url)}:
                raise ValueError(f'wrong rule scope: {sent}')
            other = url.replace('127.0.0.1', 'localhost')
            sent = receipts(other)
            if sent != {'/api/items/tea': (None, other), '/api/availability/tea': (None, other)}:
                raise ValueError(f'rule reached a different site: {sent}')


def extension_headers(browser: Native | capture.Cdp, *, service: bool = True) -> None:
    entry = {'service_worker': 'orders.js'} if service else {'scripts': ['orders.js']}
    manifest = {
        'manifest_version': 3, 'name': 'Orders', 'version': '1',
        'background': {'type': 'module', **entry},
        'permissions': ['webRequest'], 'host_permissions': ['http://127.0.0.1/*'],
        'content_scripts': [{'matches': ['http://127.0.0.1/*'], 'js': ['load.js'], 'run_at': 'document_start'}],
    }
    worker = """
const calls = [];
const sent = chrome.webRequest.onSendHeaders;
function observe(details) {
    const value = name => details.requestHeaders.find(h => h.name.toLowerCase() === name)?.value;
    calls.push([details.url, details.initiator, details.method, details.type, details.frameId, details.tabId,
        details.requestId, value('content-type'), value('origin')]);
}
const filter = {urls: ['http://127.0.0.1/order*', 'http://localhost/order*'], types: ['xmlhttprequest', 'other']};
sent.addListener(observe, filter, ['requestHeaders', 'extraHeaders']);
chrome.runtime.onMessage.addListener((command, sender, respond) => {
    if (command === 'stop') sent.removeListener(observe);
    respond([sender.tab.id, calls, sent.hasListener(observe)]);
});
"""
    content = """
document.addEventListener('order', async () => {
    const node = document.documentElement;
    try { node.dataset.reply = JSON.stringify(await chrome.runtime.sendMessage(node.dataset.request)); }
    catch (error) { node.dataset.reply = JSON.stringify(String(error)); }
});
"""

    def submit(page: str, path: str) -> None:
        text(client, page, f"""globalThis.result = '';
            fetch({json.dumps(path)}, {{method: 'POST', body: 'tea'}}).then(response => {{
                result = response.ok ? 'done' : 'failed';
            }}); ''""")
        deadline = time.monotonic() + 5
        while text(client, page, "globalThis.result") != 'done':
            if time.monotonic() >= deadline:
                raise TimeoutError(f'missing response for {path}')
            time.sleep(.025)

    posts: SimpleQueue[tuple[str, dict[str, str], bytes]] = SimpleQueue()
    menu = b'<!doctype html><link rel="icon" href="data:,"><title>Orders</title>'
    with tempfile.TemporaryDirectory() as directory, application('', assets={'/menu': ('text/html', menu)}, posts=posts) as (url, _, _, _):
        root = Path(directory).resolve()
        (root / 'manifest.json').write_text(json.dumps(manifest))
        (root / 'orders.js').write_text(worker)
        (root / 'load.js').write_text(content)
        with unpacked(browser, root) as client, capture.visit(client, url) as page:
            tab, calls, listening = tab_request(client, page)
            if calls or not listening:
                raise ValueError('expected one idle listener')
            with capture.visit(client, url.replace('127.0.0.1', 'localhost')) as other:
                submit(other, '/order')
            submit(page, '/empty')
            submit(page, '/order')
            submit(page, '/order')
            result = tab_request(client, page, 'stop')
            origin = url.removesuffix('/menu')
            if result[0] != tab or result[2] or len(result[1]) != 2:
                raise ValueError(f'wrong webRequest filter result: {result}')
            ids = set()
            for call in result[1]:
                if call != [origin + '/order', origin, 'POST', 'xmlhttprequest', 0, tab, call[6],
                            'text/plain;charset=UTF-8', origin] or not isinstance(call[6], str) or not call[6]:
                    raise ValueError(f'wrong sent headers: {call}')
                ids.add(call[6])
            submit(page, '/order')
            if len(ids) != 2 or tab_request(client, page) != result:
                raise ValueError('request ID reuse or delivery after removal')
            for path in ['/order', '/empty', '/order', '/order', '/order']:
                observed, fields, body = posts.get_nowait()
                if observed != path or body != b'tea' or fields['content-type'] != 'text/plain;charset=UTF-8':
                    raise ValueError(f'wrong server receipt for {path}')


def extension_callback(browser: Native | capture.Cdp, *, service: bool = True) -> None:
    entry = {'service_worker': 'orders.js'} if service else {'scripts': ['orders.js']}
    manifest = {
        'manifest_version': 3, 'name': 'Orders', 'version': '1',
        'background': {'type': 'module', **entry},
        'content_scripts': [{'matches': ['http://127.0.0.1/*'], 'js': ['load.js'], 'run_at': 'document_start'}],
    }
    worker = """
chrome.runtime.onMessage.addListener((request, sender, reply) => {
    if (request === 'ignored') return;
    setTimeout(() => reply(request * 7), request === 3 ? 50 : 5);
    return true;
});
"""
    content = """
document.addEventListener('order', async () => {
    const node = document.documentElement;
    const {runtime} = chrome;
    function call(key) {
        return new Promise(resolve => {
            let returned = false;
            const value = runtime.sendMessage(key, function (answer) {
                const error = runtime.lastError?.message;
                const args = arguments.length;
                queueMicrotask(() => {
                    const microtask = runtime.lastError?.message;
                    setTimeout(() => resolve({returned, answer, args, error, microtask, leaked: !!runtime.lastError}), 0);
                });
            });
            returned = value === undefined;
        });
    }
    try {
        const replies = await Promise.all([call(3), runtime.sendMessage(5), call('ignored'),
            runtime.sendMessage('ignored').then(value => typeof value, error => error.message)]);
        node.dataset.reply = JSON.stringify(replies);
    } catch (error) { node.dataset.reply = JSON.stringify(String(error)); }
});
"""
    menu = b'<!doctype html><link rel="icon" href="data:,"><title>Orders</title>'
    with tempfile.TemporaryDirectory() as directory, application('', assets={'/menu': ('text/html', menu)}) as (url, requests, _, _):
        root = Path(directory).resolve()
        (root / 'manifest.json').write_text(json.dumps(manifest))
        (root / 'orders.js').write_text(worker)
        (root / 'load.js').write_text(content)
        with unpacked(browser, root) as client, capture.visit(client, url) as page:
            replies = tab_request(client, page, 'quote')
            if replies != [{'returned': True, 'answer': 21, 'args': 1, 'leaked': False}, 35,
                           {'returned': True, 'args': 0, 'leaked': False,
                            'error': 'The message port closed before a response was received.',
                            'microtask': 'The message port closed before a response was received.'}, 'undefined']:
                raise ValueError(f'unexpected extension callbacks: {replies!r}')
            expect_paths(requests, '/menu')
    print('concurrent promise and callback replies, lastError cleared after the callback', flush=True)


def extension_manager(browser: Native | capture.Cdp, *, service: bool = True) -> None:
    entry = {'service_worker': 'orders.js'} if service else {'scripts': ['orders.js']}
    manifest = {
        'manifest_version': 3, 'name': 'Orders', 'version': '1',
        'options_page': 'dashboard.html',
        'background': {'type': 'module', **entry},
        'content_scripts': [{'matches': ['http://127.0.0.1/*'], 'js': ['load.js'], 'run_at': 'document_start'}],
    }
    if not service:
        manifest['permissions'] = ['tabs']
    background = """
const {tabs, windows, runtime} = chrome;
const url = runtime.getURL('dashboard.html');
runtime.onMessage.addListener((key, sender, respond) => {
    (async () => {
        if (key === 'invalid') {
            const results = await Promise.allSettled([
                tabs.update(2147483647, {active: true}), windows.update(2147483647, {focused: true})
            ]);
            return results.map(r => r.status);
        }
        const list = await tabs.query({});
        const mine = list.find(t => t.id === sender.tab.id);
        if (!mine) throw new Error('missing sender tab');
        if (runtime.getManifest().permissions?.includes('tabs')) {
            if (!mine.url || mine.title !== 'Orders') throw new Error('missing permitted tab details');
        } else if (mine.url || mine.title) throw new Error('expected a restricted sender tab');
        const existing = list.find(t => t.url === url);
        if (existing) {
            const target = await tabs.update(existing.id, {active: true});
            const active = await windows.update(existing.windowId, {focused: true});
            return [target.id, target.active, active.id === existing.windowId, active.focused];
        }
        const tab = await tabs.create({url, active: true});
        return [tab.id, tab.active, url];
    })().then(respond, e => respond(String(e)));
    return true;
});
"""
    content = """document.addEventListener('order', async () => {
    const node = document.documentElement;
    node.dataset.reply = JSON.stringify(await chrome.runtime.sendMessage(node.dataset.request));
});"""
    menu = b'<!doctype html><title>Orders</title><link rel=icon href=data:,>'

    assets = {path: ('text/html', menu) for path in ('/menu', '/menu?next')}
    with tempfile.TemporaryDirectory() as directory, application('', assets=assets) as (url, requests, _, _):
        root = Path(directory).resolve()
        (root / 'manifest.json').write_text(json.dumps(manifest))
        (root / 'dashboard.html').write_text('<!doctype html><title>Dashboard</title>')
        (root / 'orders.js').write_text(background)
        (root / 'load.js').write_text(content)
        with unpacked(browser, root) as client, capture.visit(client, url) as first:
            created = tab_request(client, first, 'open')
            if not isinstance(created, list) or len(created) != 3 or created[0] < 1 or created[1] is not True:
                raise ValueError(f'failed to open dashboard: {created!r}')
            address = created[2]
            if service and address != f'chrome-extension://{extension_path_id(root)}/dashboard.html':
                raise ValueError(f'wrong packaged address: {address!r}')
            if not service and not (address.startswith('moz-extension://') and address.endswith('/dashboard.html')):
                raise ValueError(f'wrong direct host address: {address!r}')
            target = extension_target(client, address, 'Dashboard' if service else None)
            session = client.send('Target.attachToTarget', {'targetId': target, 'flatten': True})['sessionId']
            if text(client, session, 'document.title') != 'Dashboard':
                raise ValueError('unexpected dashboard document')
            with capture.visit(client, url + '?next') as second:
                selected = tab_request(client, second, 'open')
                if selected != [created[0], True, True, True] or extension_target(client, address) != target:
                    raise ValueError(f'failed to reuse dashboard: {selected!r}')
                rejected = tab_request(client, second, 'invalid')
                if rejected != ['rejected', 'rejected']:
                    raise ValueError(f'selection of unknown tab or window: {rejected!r}')
            if client.send('Target.closeTarget', {'targetId': target}) != {'success': True}:
                raise ValueError('failed to close the dashboard')
            if client.wait_event('Target.detachedFromTarget', timeout=10).get('sessionId') != session:
                raise ValueError('unexpected dashboard session detached')
            expect_paths(requests, '/menu', '/menu?next')
    print('worker opened one dashboard, selected it again and rejected unknown tab and window IDs', flush=True)


def extension_lookup(browser: Native | capture.Cdp, *, service: bool = True) -> None:
    entry = {'service_worker': 'orders.js'} if service else {'scripts': ['orders.js']}
    manifest = {
        'manifest_version': 3, 'name': 'Orders', 'version': '1',
        'permissions': ['activeTab'],
        'action': {'default_title': 'Cart', 'default_popup': 'popup.html'},
        'background': {'type': 'module', **entry},
        'content_scripts': [{'matches': ['http://127.0.0.1/*'], 'js': ['load.js'], 'run_at': 'document_start'}],
    }
    background = """
chrome.runtime.onMessage.addListener((key, sender, respond) => {
    const id = key === 'sender' ? sender.tab.id : Number(key);
    chrome.tabs.get(id).then(t => respond({
        id: t.id, matches: t.id === sender.tab.id, window: t.windowId,
        active: t.active, index: t.index, pinned: t.pinned, url: t.url, title: t.title
    }), () => respond('rejected'));
    return true;
});
"""
    content = """document.addEventListener('order', async () => {
    const node = document.documentElement;
    node.dataset.reply = JSON.stringify(await chrome.runtime.sendMessage(node.dataset.request));
});"""
    menu = b'<!doctype html><title>Orders</title><link rel=icon href=data:,>'

    assets = {path: ('text/html', menu) for path in ('/menu', '/menu?next')}
    with tempfile.TemporaryDirectory() as directory, application('', assets=assets) as (url, requests, _, _):
        root = Path(directory).resolve()
        (root / 'manifest.json').write_text(json.dumps(manifest))
        (root / 'popup.html').write_text('<!doctype html><title>Orders</title>')
        (root / 'orders.js').write_text(background)
        (root / 'load.js').write_text(content)
        with unpacked(browser, root) as client, capture.visit(client, url) as first:
            tab = tab_request(client, first)
            if (not isinstance(tab, dict) or set(tab) != {'id', 'matches', 'window', 'active', 'index', 'pinned'}
                    or not tab['matches'] or not tab['active'] or tab['pinned']
                    or tab['window'] < 1 or tab['id'] < 1 or tab['index'] < 0):
                raise ValueError(f'unexpected result before grant: {tab!r}')
            with capture.visit(client, url + '?next') as second:
                other = tab_request(client, second)
                if (not isinstance(other, dict) or other['id'] == tab['id'] or
                        other != {**tab, 'id': other['id'], 'index': tab['index'] + 1}):
                    raise ValueError(f'unexpected second tab: {tab!r}, {other!r}')
                peer = tab_request(client, second, tab['id'])
                if peer != {**tab, 'active': False, 'matches': False}:
                    raise ValueError(f'incorrect background tab: {peer!r}')
            if tab_request(client, first, other['id']) != 'rejected' or tab_request(client, first, 2147483647) != 'rejected':
                raise ValueError('lookup of a closed or unknown tab succeeded')
            if service:
                target, popup = open_popup(client, extension_path_id(root), url)
                granted = tab_request(client, first)
                if granted != {**tab, 'url': url, 'title': 'Orders'}:
                    raise ValueError(f'unexpected result after grant: {granted!r}')
                if not client.send('Target.closeTarget', {'targetId': target})['success']:
                    raise ValueError('lookup popup stayed open')
                if client.wait_event('Target.detachedFromTarget', timeout=10).get('sessionId') != popup:
                    raise ValueError('wrong lookup popup detached')
                if tab_request(client, first) != granted:
                    raise ValueError('closing the popup revoked activeTab')
            expect_paths(requests, '/menu', '/menu?next')
    print('worker looked up active and background tabs, rejected stale IDs and filtered tab details', flush=True)


def extension_badge(browser: Native | capture.Cdp, *, service: bool = True) -> None:
    entry = {'service_worker': 'orders.js'} if service else {'scripts': ['orders.js']}
    manifest = {
        'manifest_version': 3, 'name': 'Orders', 'version': '1',
        'action': {'default_title': 'Cart', 'default_popup': 'popup.html'},
        'background': {'type': 'module', **entry},
        'content_scripts': [{'matches': ['http://127.0.0.1/*'], 'js': ['load.js'], 'run_at': 'document_start'}],
    }
    background = """
const {action, runtime} = chrome;
runtime.onMessage.addListener((request, sender, respond) => {
    (async () => {
        const tabId = sender.tab.id;
        if (request === 'buy') {
            await action.setTitle({tabId, title: 'Tea π'});
            await action.setBadgeText({tabId, text: 'ON'});
            await action.setBadgeBackgroundColor({tabId, color: '#188038'});
        }
        if (request === 'clear') {
            await action.setTitle({tabId, title: 'Cart'});
            await action.setBadgeText({tabId, text: ''});
        }
        if (request === 'invalid') {
            try { await action.setTitle({tabId: 2147483647, title: 'Wrong'}); }
            catch { return 'rejected'; }
            return 'accepted';
        }
        const title = await action.getTitle({tabId});
        const text = await action.getBadgeText({tabId});
        return {title, text, color: await action.getBadgeBackgroundColor({tabId})};
    })().then(respond, error => respond(String(error)));
    return true;
});
"""
    content = """document.addEventListener('order', async () => {
    const node = document.documentElement;
    node.dataset.reply = JSON.stringify(await chrome.runtime.sendMessage(node.dataset.request));
});"""
    menu = b'<!doctype html><title>Orders</title><link rel=icon href=data:,>'

    def check(page: str, request: str, expected: object) -> None:
        text(client, page, f"""delete document.documentElement.dataset.reply;
            document.documentElement.dataset.request = {json.dumps(request)};
            document.dispatchEvent(new Event('order')); ''""")
        deadline = time.monotonic() + 5
        while not (reply := text(client, page, "document.documentElement.dataset.reply || ''")):
            if time.monotonic() >= deadline:
                raise TimeoutError(f'missing action response after {request}')
            time.sleep(.025)
        if json.loads(reply) != expected:
            raise ValueError(f'action after {request}: expected {expected!r}, got {reply!r}')

    initial = {'title': 'Cart', 'text': '', 'color': [0, 0, 0, 0]}
    placed = {'title': 'Tea π', 'text': 'ON', 'color': [24, 128, 56, 255]}
    assets = {path: ('text/html', menu) for path in ('/menu', '/menu?next')}
    with tempfile.TemporaryDirectory() as directory, application('', assets=assets) as (url, requests, _, _):
        root = Path(directory).resolve()
        (root / 'manifest.json').write_text(json.dumps(manifest))
        (root / 'popup.html').write_text('<!doctype html><title>Orders</title>')
        (root / 'orders.js').write_text(background)
        (root / 'load.js').write_text(content)
        with unpacked(browser, root) as client, capture.visit(client, url) as first:
            check(first, 'read', initial)
            check(first, 'buy', placed)
            with capture.visit(client, url) as second:
                check(second, 'read', initial)
                check(first, 'read', placed)
                check(second, 'buy', placed)
                cleared = {**initial, 'color': placed['color']}
                check(first, 'clear', cleared)
                check(second, 'read', placed)
            check(first, 'invalid', 'rejected')
            check(first, 'read', cleared)
            check(first, 'buy', placed)
            client.send('Page.navigate', {'url': url + '?next'}, session=first)
            deadline = time.monotonic() + 5
            while text(client, first, "location.search + ':' + document.readyState") != '?next:complete':
                if time.monotonic() >= deadline:
                    raise TimeoutError('navigation with an active badge did not complete')
                time.sleep(.025)
            check(first, 'read', initial)
            expect_paths(requests, '/menu', '/menu', '/menu?next')
    print('worker title, badge text and color stayed scoped to their tab, missing target rejected', flush=True)


def extension_ports(browser: Native | capture.Cdp, *, service: bool = True) -> None:
    entry = {'service_worker': 'orders.js'} if service else {'scripts': ['orders.js']}
    manifest = {
        'manifest_version': 3, 'name': 'Orders', 'version': '1',
        'background': {'type': 'module', **entry},
        'content_scripts': [{'matches': ['http://127.0.0.1/*'], 'js': ['load.js'], 'run_at': 'document_start'}],
    }
    background = """
const active = new Set();
let closed = 0;
chrome.runtime.onConnect.addListener(port => {
    const {tab, id, frameId} = port.sender;
    if (port.name !== 'lease:π' || id !== chrome.runtime.id || frameId !== 0 || !tab?.id) return;
    active.add(port);
    port.onDisconnect.addListener(() => { if (active.delete(port)) ++closed; });
    port.onMessage.addListener((message, from) => {
        if (from !== port) return;
        if (message.end) {
            active.delete(port);
            port.disconnect();
            return;
        }
        port.postMessage({order: message.order, tab: tab.id, count: active.size});
    });
    port.postMessage({ready: true, tab: tab.id});
});
chrome.runtime.onMessage.addListener((message, sender, respond) => {
    respond({active: active.size, closed, tab: sender.tab.id});
});
"""
    content = """document.addEventListener('DOMContentLoaded', () => {
    const node = document.documentElement;
    const port = chrome.runtime.connect({name: 'lease:π'});
    port.onMessage.addListener((message, source) => {
        if (source === port && source.name === 'lease:π') node.dataset.reply = JSON.stringify(message);
    });
    port.onDisconnect.addListener(source => {
        if (source !== port) return;
        try { port.postMessage('late'); }
        catch { node.dataset.disconnected = 'yes'; }
    });
    document.addEventListener('buy', () => port.postMessage({order: node.dataset.order}));
    document.addEventListener('end', () => port.postMessage({end: true}));
    document.addEventListener('check', async () => {
        node.dataset.worker = JSON.stringify(await chrome.runtime.sendMessage('check'));
    });
});"""
    menu = b'<!doctype html><title>Orders</title><link rel=icon href=data:,>'

    def wait(page: str, key: str) -> str:
        deadline = time.monotonic() + 5
        while not (message := text(client, page, f"document.documentElement.dataset.{key} || ''")):
            if time.monotonic() >= deadline:
                raise TimeoutError(f'missing extension port {key}')
            time.sleep(.025)
        return message

    def open_tab(page: str) -> int:
        ready = json.loads(wait(page, 'reply'))
        tab = ready.get('tab')
        if type(tab) is not int or tab <= 0 or ready != {'ready': True, 'tab': tab}:
            raise ValueError(f'wrong port handshake: {ready!r}')
        return tab

    def order(page: str, tab: int, item: str, count: int) -> None:
        text(client, page, f"""delete document.documentElement.dataset.reply;
            document.documentElement.dataset.order = {json.dumps(item)};
            document.dispatchEvent(new Event('buy')); ''""")
        result = json.loads(wait(page, 'reply'))
        if result != {'order': item, 'tab': tab, 'count': count}:
            raise ValueError(f'crossed port replies: {result!r}')

    with tempfile.TemporaryDirectory() as directory, application('', assets={'/menu': ('text/html', menu)}) as (url, requests, _, _):
        root = Path(directory).resolve()
        (root / 'manifest.json').write_text(json.dumps(manifest))
        (root / 'orders.js').write_text(background)
        (root / 'load.js').write_text(content)
        with unpacked(browser, root) as client, capture.visit(client, url) as first:
            owner = open_tab(first)
            order(first, owner, 'green tea', 1)
            with capture.visit(client, url) as second:
                child = open_tab(second)
                if child == owner:
                    raise ValueError('worker reused the first tab for a second connection')
                order(second, child, 'π', 2)
                order(first, owner, 'black tea', 2)
            deadline = time.monotonic() + 5
            while True:
                text(client, first, "delete document.documentElement.dataset.worker; document.dispatchEvent(new Event('check')); ''")
                state = json.loads(wait(first, 'worker'))
                if state == {'active': 1, 'closed': 1, 'tab': owner}:
                    break
                if time.monotonic() >= deadline:
                    raise ValueError(f'worker did not retire just the closed tab: {state!r}')
                time.sleep(.025)
            order(first, owner, 'mint', 1)
            text(client, first, "document.dispatchEvent(new Event('end')); ''")
            if wait(first, 'disconnected') != 'yes':
                raise ValueError('worker closure did not disconnect the content port')
            expect_paths(requests, '/menu', '/menu')
    print('two named ports delivered distinct replies, document teardown and worker disconnect', flush=True)


def extension_tabs(browser: Native | capture.Cdp, *, service: bool = True) -> None:
    entry = {'service_worker': 'orders.js'} if service else {'scripts': ['orders.js']}
    manifest = {
        'manifest_version': 3, 'name': 'Orders', 'version': '1',
        'background': {'type': 'module', **entry},
        'content_scripts': [{'matches': ['http://127.0.0.1/*'], 'js': ['load.js'], 'run_at': 'document_start'}],
    }
    background = """
const history = [];
const record = (id, change, tab) => {
    if (!change.status) return;
    history.push([id, change.status, tab.windowId, tab.id === id,
        ['title','url','pendingUrl'].filter(key => key in tab || key in change)]);
};
chrome.tabs.onUpdated.addListener(record);
chrome.tabs.onUpdated.addListener(record);
const poison = () => history.push(['unexpected']);
chrome.tabs.onRemoved.addListener(poison);
chrome.tabs.onRemoved.removeListener(poison);
chrome.tabs.onRemoved.addListener((id, info) => history.push([id, 'removed', info.windowId, info.isWindowClosing]));
chrome.runtime.onMessage.addListener((request, sender, respond) => {
    respond({tab: sender.tab?.id, history, tracked: chrome.tabs.onUpdated.hasListener(record)
        && !chrome.tabs.onRemoved.hasListener(poison)});
});
"""
    content = """document.addEventListener('read', async () => {
    const node = document.documentElement;
    const state = await chrome.runtime.sendMessage({status: 'loading', tab: -1});
    node.dataset.events = JSON.stringify(state);
});"""
    menu = b'<!doctype html><title>Orders</title><link rel=icon href=data:,>'

    def read(page: str, status: str, target: int | None = None) -> tuple[int, int]:
        deadline = time.monotonic() + 5
        state = None
        while time.monotonic() < deadline:
            text(client, page, "delete document.documentElement.dataset.events; document.dispatchEvent(new Event('read')); ''")
            while not (value := text(client, page, "document.documentElement.dataset.events || ''")):
                if time.monotonic() >= deadline:
                    raise TimeoutError(f'missing worker state after {status}: {state!r}')
                time.sleep(.025)
            state = json.loads(value)
            tab = target if target is not None else state.get('tab')
            if type(tab) is not int or tab <= 0 or state.get('tracked') is not True:
                raise ValueError(f'invalid tab event record: {state!r}')
            events = [item for item in state['history'] if item[0] == tab]
            if any(item[0] in (-1, 'unexpected') for item in state['history']):
                raise ValueError(f'unexpected event: {state!r}')
            if events and events[-1][1] == status:
                window = events[-1][2]
                expected = [[tab, 'loading', window, True, []], [tab, 'complete', window, True, []]]
                if status == 'removed':
                    expected.append([tab, 'removed', window, False])
                if type(window) is not int or window <= 0 or events[-len(expected):] != expected:
                    raise ValueError(f'wrong event order or tab fields: {state!r}')
                return tab, window
            time.sleep(.025)
        raise TimeoutError(f'missing {status}: {state!r}')

    with tempfile.TemporaryDirectory() as directory, application('', assets={'/menu': ('text/html', menu)}) as (url, requests, _, _):
        root = Path(directory).resolve()
        (root / 'manifest.json').write_text(json.dumps(manifest))
        (root / 'orders.js').write_text(background)
        (root / 'load.js').write_text(content)
        with unpacked(browser, root) as client, capture.visit(client, url) as first:
            owner, window = read(first, 'complete')
            with capture.visit(client, url) as second:
                child, other = read(second, 'complete')
                if owner == child or window != other:
                    raise ValueError(f'inconsistent tab identity: {owner}, {child}, {window}, {other}')
            if read(first, 'removed', child) != (child, window):
                raise ValueError('closure changed tab or window identity')
            expect_paths(requests, '/menu', '/menu')
    print('worker saw loading, complete and removal for the sending tab without disclosing URLs', flush=True)


def extension_worker(browser: Native | capture.Cdp, *, service: bool = True) -> None:
    entry = {'service_worker': 'orders.js'} if service else {'scripts': ['orders.js']}
    manifest = {
        'manifest_version': 3, 'name': 'Orders', 'version': '1',
        'background': {'type': 'module', **entry},
        'content_scripts': [{'matches': ['http://127.0.0.1/*'], 'js': ['load.js'], 'run_at': 'document_start'}],
    }
    background = """
let count = 0;
chrome.runtime.onMessage.addListener((request, sender, respond) => {
    if (request?.kind !== 'quote') return;
    const sequence = ++count;
    setTimeout(() => respond({sequence, price: request.qty * 7,
        worker: typeof ServiceWorkerGlobalScope === 'function' && self instanceof ServiceWorkerGlobalScope,
        fromPackage: sender.id === chrome.runtime.id}), request.qty === 3 ? 80 : 16);
    return true;
});
"""
    script = """document.addEventListener('order', async () => {
    const node = document.documentElement;
    const quote = qty => chrome.runtime.sendMessage({kind: 'quote', qty});
    try { node.dataset.reply = JSON.stringify(await Promise.all([quote(3), quote(5)])); }
    catch (error) { node.dataset.reply = String(error); }
});"""
    html = b"""<!doctype html><link rel=icon href=data:,><title>Tea</title>
        <script>document.dispatchEvent(new Event('order'))</script>"""
    assets = {'/menu': ('text/html', html)}
    with tempfile.TemporaryDirectory() as directory, application('', assets=assets) as (url, requests, _, _):
        root = Path(directory).resolve()
        (root / 'manifest.json').write_text(json.dumps(manifest))
        (root / 'orders.js').write_text(background)
        (root / 'load.js').write_text(script)
        with unpacked(browser, root) as client:
            for first in (1, 3):
                with capture.visit(client, url) as page:
                    deadline = time.monotonic() + 5
                    while not (reply := text(client, page, "document.documentElement.dataset.reply || ''")):
                        if time.monotonic() >= deadline:
                            raise TimeoutError(f'missing order replies starting at {first}')
                        time.sleep(.04)
                    expected = [{'sequence': first + offset, 'price': price, 'worker': service, 'fromPackage': True}
                                for offset, price in enumerate((21, 35))]
                    if json.loads(reply) != expected or text(client, page, 'typeof globalThis.chrome?.runtime?.sendMessage') != 'undefined':
                        raise ValueError(f'background replies or isolated world mismatch: {reply!r}')
            expect_paths(requests, '/menu', '/menu')
            print('two isolated clients, four delayed replies from one', 'service worker' if service else 'background page', flush=True)


def extension_action(browser: Native | capture.Cdp) -> None:
    menu = b'<!doctype html><title>Checkout</title><link rel=icon href=data:,>'
    source = """const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
        document.querySelector('button').onclick = () => { void chrome.runtime.openOptionsPage() };
        document.body.dataset.tab = JSON.stringify(tab);
        document.title = 'Ready';"""
    for granted in (False, True):
        manifest = {
            'manifest_version': 3, 'name': 'Order picker', 'version': '1',
            'action': {'default_popup': 'popup.html'}, 'options_page': 'options.html',
            **({'permissions': ['activeTab']} if granted else {}),
        }
        popup = '<!doctype html><button>Options</button><script type=module src=popup.js></script>'
        options = '<!doctype html><title>Order settings</title><h1>Settings</h1>'
        with tempfile.TemporaryDirectory() as directory, application('', assets={'/menu': ('text/html', menu)}) as (url, requests, _, _):
            root = Path(directory)
            identity = extension_path_id(root)
            for name, data in [('manifest.json', json.dumps(manifest)), ('popup.html', popup),
                               ('popup.js', source), ('options.html', options)]:
                (root / name).write_text(data, encoding='utf-8')
            with unpacked(browser, root) as client, capture.visit(client, url):
                target, session = open_popup(client, identity, url, 'Ready')
                tab = json.loads(text(client, session, 'document.body.dataset.tab'))
                if (type(tab.get('id')) is not int or tab['id'] <= 0 or tab.get('active') is not True
                        or type(tab.get('windowId')) is not int or tab.get('index') != 1
                        or tab.get('pinned') is not False
                        or any((key in tab) != granted for key in ('url', 'title'))
                        or granted and (tab['url'] != url or tab['title'] != 'Checkout')):
                    raise ValueError(f'wrong active tab for permission {granted}: {tab!r}')
                click(client, session, 31, 19)
                address = f'chrome-extension://{identity}/options.html'
                settings = extension_target(client, address, 'Order settings')
                if client.wait_event('Target.detachedFromTarget', timeout=10).get('sessionId') != session:
                    raise ValueError('opening options detached another page')
                if any(t['targetId'] == target for t in client.send('Target.getTargets')['targetInfos']):
                    raise ValueError('popup survived activation of the options tab')
                client.send('Target.closeTarget', {'targetId': settings})
                expect_paths(requests, '/menu')
    print('action queried the owning tab, filtered URL and title by activeTab, and opened the declared options page', flush=True)


def extension_storage(browser: Native | capture.Cdp) -> None:
    manifest = {'manifest_version': 3, 'name': 'Language preferences', 'version': '1', 'options_page': 'settings.html'}
    html = '<!doctype html><title>Settings</title><script type=module src="main.js"></script>'
    module = """import {read} from './chunks/read.js';
        globalThis.saved = read();"""
    read = """export async function read() {
        const data = await chrome.storage.local.get({language: null, size: 7});
        return [data.language, data.size];
    }"""

    with tempfile.TemporaryDirectory() as directory:
        roots = [Path(directory) / name for name in ('catalog', 'orders', 'plain')]
        for root in roots:
            (root / 'chunks').mkdir(parents=True)
            if root != roots[-1]:
                (root / 'main.js').write_text(module, encoding='utf-8')
                (root / 'chunks/read.js').write_text(read, encoding='utf-8')
            options = manifest if root == roots[-1] else dict(manifest, permissions=['storage'])
            (root / 'manifest.json').write_text(json.dumps(options), encoding='utf-8')
            (root / 'settings.html').write_text(html if root != roots[-1] else '<title>No permission</title>', encoding='utf-8')
        instances = connected(browser, extensions=tuple(roots)) if isinstance(browser, Native) else nullcontext(browser)
        with instances as client:
            if not isinstance(browser, Native):
                for root in roots:
                    installed = client.send('Extensions.loadUnpacked', {'path': str(root.resolve())})
                    if installed['id'] != extension_path_id(root):
                        raise ValueError('wrong installation')
            first, second, plain = [f'chrome-extension://{extension_path_id(root)}/settings.html' for root in roots]

            def check(page: str, expression: str, expected: object) -> None:
                result = client.send('Runtime.evaluate', {
                    'expression': f'Promise.resolve({expression}).then(JSON.stringify)',
                    'returnByValue': True, 'awaitPromise': True,
                }, session=page, timeout=6)
                value = result['result'].get('value')
                if not isinstance(value, str) or json.loads(value) != expected:
                    raise ValueError(f'expected stored value {expected!r}, got {result!r}')

            with capture.visit(client, first) as page:
                check(page, 'globalThis.saved', [None, 7])
                check(page, """(async () => {
                    const local = chrome.storage.local;
                    const choice = {tag:'zh-CN', labels:['茶',false,null]};
                    await local.set({language: choice, failure: null});
                    choice.tag = 'changed';
                    await local.set({['__proto__']: 42});
                    const selected = await local.get(['language','missing','__proto__','failure']);
                    return [selected.language, Object.hasOwn(selected, 'missing'), selected.failure === null,
                            Object.hasOwn(selected, '__proto__'), selected.__proto__];
                })()""", [{'tag': 'zh-CN', 'labels': ['茶', False, None]}, False, True, True, 42])
                check(page, """(async () => {
                    const local = chrome.storage.local;
                    await local.set({retainedNull: null});
                    await local.remove('failure');
                    await local.remove('missing');
                    const data = await local.get(['language', 'failure', 'retainedNull', '__proto__']);
                    return [data.language.tag, Object.hasOwn(data, 'failure'),
                            Object.hasOwn(data, 'retainedNull'), data.retainedNull, data.__proto__];
                })()""", ['zh-CN', False, True, None, 42])
                client.send('HeapProfiler.collectGarbage', session=page)
                check(page, "chrome.storage.local.get('language').then(x => x.language.tag)", 'zh-CN')
            with capture.visit(client, second) as page:
                check(page, 'globalThis.saved', [None, 7])
            with capture.visit(client, plain) as page:
                if text(client, page, 'typeof chrome.storage') != 'undefined':
                    raise ValueError('storage exposed without permission')
            with capture.visit(client, first) as page:
                check(page, 'globalThis.saved', [{'tag': 'zh-CN', 'labels': ['茶', False, None]}, 7])
                check(page, "chrome.storage.local.get(['failure','retainedNull']).then(x => [Object.hasOwn(x,'failure'), Object.hasOwn(x,'retainedNull'), x.retainedNull])", [False, True, None])
                check(page, """(async () => {
                    const cycle = {};
                    cycle.self = cycle;
                    const local = chrome.storage.local;
                    await local.set({language:8, failure:cycle, fields:{date:new Date(0), inf:Infinity, cb(){}, toJSON(){return 2}},
                        list:[10n,undefined,,9]});
                    const data = await local.get(['language','failure','fields','list']);
                    return [data.language, data.failure, data.fields, data.list];
                })()""", [8, {'self': None}, {'date': {}}, [None, None, None, 9]])
                check(page, """(async () => {
                    const local = chrome.storage.local;
                    const fill = 'a'.repeat(512 * 1024);
                    for (let i = 0; i < 24; ++i) {
                        try { await local.set({language:i, failure:-i, ['pad'+i]:fill}); }
                        catch {
                            const saved = await local.get(['language','failure','pad'+i]);
                            return i > 0 && saved.language === i-1 && saved.failure === 1-i && !('pad'+i in saved);
                        }
                    }
                    return false;
                })()""", True)
            print('extension module imports, storage isolation, defaults, values and permission checked', flush=True)


def extension_key(browser: Native | capture.Cdp) -> None:
    script = {'matches': ['http://127.0.0.1/*'], 'run_at': 'document_start', 'js': ['start.js']}
    manifest = {'manifest_version': 3, 'name': 'Orders', 'version': '1', 'content_scripts': [script], 'key': SUITE_KEY}
    html = b"""<!doctype html><link rel=icon href=data:,><title>Order</title>
        <script>document.dispatchEvent(new Event('receipt'))</script>"""
    source = """document.addEventListener('receipt', () => {
        document.title = chrome.runtime.id + '|' + chrome.runtime.getURL('receipt');
    });"""
    identifier = extension_id(base64.b64decode(SUITE_KEY, validate=True))
    with tempfile.TemporaryDirectory() as temp, application('', assets={'/menu': ('text/html', html)}) as (url, requests, _, _):
        root = Path(temp).resolve()
        (root / 'manifest.json').write_text(json.dumps(manifest), encoding='utf-8')
        (root / 'start.js').write_text(source, encoding='utf-8')
        with unpacked(browser, root) as client, capture.visit(client, url) as page:
            entries = client.send('Extensions.getExtensions')['extensions']
            if len(entries) != 1 or entries[0]['id'] != identifier or identifier == extension_path_id(root):
                raise ValueError(f'incorrect keyed inventory: {entries!r}')
            if text(client, page, 'document.title') != f'{identifier}|chrome-extension://{identifier}/receipt':
                raise ValueError('runtime and browser failed to agree on extension identity')
            expect_paths(requests, '/menu')
            print('unpacked extension with the suite public key', identifier, flush=True)


def extension_install(browser: Native | capture.Cdp) -> None:
    script = {'matches': ['http://127.0.0.1/*'], 'run_at': 'document_start', 'js': ['labels.js']}
    manifest = {'manifest_version': 3, 'name': 'Order labels', 'version': '1', 'content_scripts': [script]}
    source = """document.addEventListener('labels', () => {
        document.title += '|' + chrome.runtime.id;
    });"""
    html = b"""<!doctype html><link rel=icon href=data:,><title>Order</title>
        <script>document.dispatchEvent(new Event('labels'))</script>"""
    with tempfile.TemporaryDirectory() as directory, application('', assets={'/menu': ('text/html', html)}) as (url, requests, _, _):
        profile = Path(directory).resolve()
        root = profile / 'extension'
        root.mkdir()
        (root / 'manifest.json').write_text(json.dumps(manifest), encoding='utf-8')
        path = root / 'labels.js'
        path.write_text(source, encoding='utf-8')
        identifier = extension_path_id(root)
        if isinstance(browser, Native):
            with connected(browser, Path(os.path.relpath(profile))) as client:
                check_extensions(client, {})
                reply = client.send('Extensions.loadUnpacked', {'path': str(root)})
                if reply.get('id') != identifier:
                    raise ValueError('relative profile changed the canonical package ID')
                check_extensions(client, {root: 'Order labels'})
            opaque = profile / os.fsdecode(b'private-\xff')
            opaque.mkdir(mode=0o700)
            shutil.copytree(root, opaque / 'extension')
            binary = browser.binary if isinstance(browser, Window) else browser
            rejected = subprocess.run([binary, '--headless', '--remote-debugging-port=0', f'--user-data-dir={opaque}'],
                                      capture_output=True, timeout=5, stdin=subprocess.DEVNULL)
            if (rejected.returncode != 1 or b'non-UTF-8' not in rejected.stderr
                    or b'DevTools listening' in rejected.stderr or set(opaque.iterdir()) != {opaque / 'extension'}):
                raise ValueError(f'expected rejection before profile startup: {rejected.returncode}, {rejected.stderr[:200]!r}')
            with connected(browser, profile) as client:
                check_extensions(client, {})
                try:
                    client.send('Extensions.loadUnpacked', {'path': str(profile / 'private-\ufffd' / 'extension')})
                except CdpError:
                    pass
                else:
                    raise ValueError('a lossy profile path activated a staged package')
                check_extensions(client, {})
        session = connected(browser, profile) if isinstance(browser, Native) else nullcontext(browser)
        with session as client, capture.visit(client, url) as page:
            check_extensions(client, {})
            if text(client, page, 'document.title') != 'Order':
                raise ValueError('profile content script ran before activation')
            if isinstance(browser, Native):
                for invalid in (profile, profile / 'other', profile / 'other' / '..' / 'extension'):
                    try:
                        client.send('Extensions.loadUnpacked', {'path': str(invalid)})
                    except CdpError:
                        continue
                    raise ValueError('accepted a directory outside the launch inventory')
                check_extensions(client, {})
                path.write_text("document.title = 'replaced'", encoding='utf-8')
            for _ in range(2):
                reply = client.send('Extensions.loadUnpacked', {'path': str(root)})
                if reply.get('id') != identifier:
                    raise ValueError(f'wrong activated extension ID: {reply!r}')
                check_extensions(client, {root: 'Order labels'})
            if text(client, page, "document.dispatchEvent(new Event('labels')); document.title") != 'Order':
                raise ValueError('activation injected into the current document')
            with capture.visit(client, url) as fresh:
                if text(client, fresh, 'document.title') != f'Order|{identifier}':
                    raise ValueError('new document missed its content script or received it twice')
            expect_paths(requests, '/menu', '/menu')
            print('CDP extension activation, stable inventory and one injection on the next document', flush=True)


def extension_budget(browser: Native) -> None:
    match = {'matches': ['http://127.0.0.1/*'], 'run_at': 'document_start'}
    script = {**match, 'js': ['start.js']}
    manifest = {'manifest_version': 3, 'name': 'Orders', 'version': '1', 'content_scripts': [script]}
    with tempfile.TemporaryDirectory() as folder:
        base = Path(folder)
        first, second = base / 'orders', base / 'checkout'
        first.mkdir()
        second.mkdir()
        config, source = first / 'manifest.json', first / 'start.js'

        def reject(name: str, raw: str, paths: str = str(first)) -> None:
            config.write_text(raw, encoding='utf-8')
            binary = browser.binary if isinstance(browser, Window) else browser
            result = subprocess.run([binary, '--headless', '--remote-debugging-port=0', f'--load-extension={paths}'],
                                    capture_output=True, timeout=5, stdin=subprocess.DEVNULL)
            if result.returncode != 1 or b'manganese: ' not in result.stderr or b'DevTools listening' in result.stderr:
                raise ValueError(f'expected a startup rejection for {name}, got {result.returncode}: {result.stderr[:200]!r}')

        valid = json.dumps(manifest)
        source.write_text('void 0', encoding='utf-8')
        reject('noncanonical root', valid, f'{first}/.')
        reject('duplicate root', valid, f'{first},{first}')
        reject('duplicate manifest key', '{"name":"Other",' + valid[1:])
        reject('permission', json.dumps({**manifest, 'permissions': ['tabs']}))
        reject('future minimum', json.dumps({**manifest, 'minimum_chrome_version': '157'}))
        reject('duplicate permission', json.dumps({**manifest, 'permissions': ['notifications', 'notifications']}))
        reject('weaker policy', json.dumps({**manifest, 'content_security_policy': {'extension_pages': "script-src 'self' 'unsafe-eval'"}}))
        reject('icon path', json.dumps({**manifest, 'icons': {'16': '../16.png'}}))
        reject('non-image icon', json.dumps({**manifest, 'icons': {'16': 'start.js'}}))
        reject('manifest size', valid.ljust(65537))
        for key in ('', '***', 'AB==', 42, None):
            reject('invalid public key', json.dumps({**manifest, 'key': key}))
        keyed = json.dumps({**manifest, 'key': SUITE_KEY})
        (second / 'manifest.json').write_text(keyed, encoding='utf-8')
        (second / 'start.js').write_text('void 0', encoding='utf-8')
        reject('duplicate key-derived ID', keyed, f'{first},{second}')
        for name, fields in [('missing file', {'js': ['missing.js']}), ('script count', {'js': ['start.js'] * 129}),
                             ('script timing', {'run_at': 'document_idle'}), ('world', {'world': 'PAGE'}),
                             ('host wildcard', {'matches': ['http://*/*']})]:
            reject(name, json.dumps({**manifest, 'content_scripts': [{**script, **fields}]}))
        (first / 'link.js').symlink_to('start.js')
        reject('symbolic link', json.dumps({**manifest, 'content_scripts': [{**script, 'js': ['link.js']}]}))
        options = json.dumps({**manifest, 'options_page': 'prefs.html'})
        reject('missing options document', options)
        (first / 'prefs.html').write_text('<!doctype html><title>Tea</title>', encoding='utf-8')
        reject('linked package script', options)
        (first / 'link.js').unlink()
        for name in ('/prefs.html', 'prefs.html?query', 'start.js'):
            reject('invalid options page', json.dumps({**manifest, 'options_page': name}))
        reject('offscreen without a worker', json.dumps({**manifest, 'permissions': ['offscreen']}))
        reject('downloads without offscreen', json.dumps({**manifest, 'permissions': ['downloads']}))
        withheld = ['clipboardWrite', 'notifications', 'cookies']
        config.write_text(json.dumps({**json.loads(options), 'permissions': withheld}))
        with native_process(browser, '--remote-debugging-port=0', f'--load-extension={first}') as (process, fd):
            client = capture.Cdp(native_endpoint(browser, process, fd))
            try:
                identifier = extension_path_id(first)
                with capture.visit(client, f'chrome-extension://{identifier}/prefs.html') as page:
                    declared = text(client, page, 'chrome.runtime.getManifest().permissions.join(",")')
                    if declared != ','.join(withheld):
                        raise ValueError(f'changed requested permissions: {declared!r}')
                    missing = text(client, page, '[chrome.downloads, chrome.offscreen, chrome.notifications, chrome.cookies].every(x=>x===undefined).toString()')
                    if missing != 'true':
                        raise ValueError('unexpected extension capability')
                notice = f'manganese: {identifier} withheld permissions: {", ".join(withheld)}'
                if notice.encode() not in os.pread(fd, 16384, 0).splitlines():
                    raise ValueError('missing withheld permissions notice')
                client.send('Browser.close')
                if process.wait(timeout=10):
                    raise ValueError('withheld permissions shutdown failed')
            finally:
                client.close()
        (first / 'prefs.html').write_bytes(b' ' * 1048577)
        reject('options size', options)
        source.write_bytes(b' ' * 524289)
        reject('source size', valid)
        config.write_text(json.dumps({**manifest, 'content_scripts': [
            {**script, 'world': 'ISOLATED', 'js': ['start.js', 'observe.js']},
            {**match, 'world': 'MAIN', 'js': ['main.js']},
        ]}), encoding='utf-8')
        source.write_text("globalThis.label='tea'; document.order='one';", encoding='utf-8')
        (first / 'observe.js').write_text("""document.addEventListener('invoice', () => {
            document.documentElement.dataset.first = label + ':' + document.order
        })""", encoding='utf-8')
        (first / 'main.js').write_text("globalThis.receipt = 'printed';", encoding='utf-8')
        (second / 'manifest.json').write_text(json.dumps({**manifest, 'name': 'Checkout'}), encoding='utf-8')
        (second / 'start.js').write_text("""const before = typeof globalThis.label + ':' + typeof document.order
            globalThis.label='coffee'; document.order='two';
            document.addEventListener('invoice', () => {
                document.documentElement.dataset.second = before + ':' + label + ':' + document.order
            })""", encoding='utf-8')
        page = b"""<!doctype html><title>Checkout</title><link rel=icon href=data:,><script>
            document.dispatchEvent(new Event('invoice'))
            const tags = document.documentElement.dataset
            document.title = [tags.first,tags.second,receipt,typeof window.label,typeof document.order].join('/')
        </script>"""
        assets = {'/checkout': ('text/html', page)}
        with connected(browser) as client:
            check_extensions(client, {})
        with application('', assets=assets) as (url, requests, _, _), connected(browser, extensions=(first, second)) as client:
            check_extensions(client, {first: 'Orders', second: 'Checkout'})
            source.write_text("globalThis.label='changed';", encoding='utf-8')
            (second / 'start.js').unlink()
            for _ in range(2):
                with capture.visit(client, url.removesuffix('menu') + 'checkout') as session:
                    title = text(client, session, 'document.title')
                    if title != 'tea:one/undefined:undefined:coffee:two/printed/undefined/undefined':
                        raise ValueError(f'wrong isolated or main world labels: {title!r}')
                    expect_paths(requests, '/checkout')
            if not requests.empty():
                raise ValueError('unexpected extension network activity')
            check_extensions(client, {first: 'Orders', second: 'Checkout'})
    print('two immutable unpacked extensions, CDP inventory, ordered worlds, manifest and script limits', flush=True)


@contextmanager
def unpacked(browser: Native | capture.Cdp, root: Path) -> Iterator[capture.Cdp]:
    if isinstance(browser, Native):
        with connected(browser, extensions=(root,)) as client:
            yield client
    else:
        loaded = browser.send('Extensions.loadUnpacked', {'path': str(root.resolve())})
        if not loaded.get('id'):
            raise ValueError('Hydrogen did not return an extension ID')
        yield browser


@contextmanager
def installed_session(
    browser: Path | capture.Cdp, root: Path, tools: Path | None,
) -> Iterator[tuple[capture.Cdp, tuple[Path, Path] | None]]:
    if tools is None:
        with unpacked(browser, root) as client:
            yield client, None
        return
    if not isinstance(browser, Path):
        raise ValueError('Tinyland requires the native executable')
    with desktop_session(browser, tools.resolve(strict=True), f'--load-extension={root}') as (client, runtime, output):
        yield client, (runtime, output)


def extension_runtime(browser: Native | capture.Cdp) -> None:
    display = 'Notes "at noon" \u2028 tea'
    spec = {'matches': ['http://127.0.0.1/*'], 'run_at': 'document_start'}
    manifest = {
        'manifest_version': 3, 'name': display, 'version': '2.4',
        'content_scripts': [{**spec, 'js': ['report.js']}, {**spec, 'js': ['finish.js']}],
    }
    report = """const api = chrome.runtime;
        const copied = api.getManifest();
        copied.name = 'other';
        copied.content_scripts[0].js[0] = 'none';
        const first = api.id;
        document.addEventListener('headers', () => {
            const copy = api.getManifest();
            document.documentElement.dataset.manifest = JSON.stringify([
                first, first === chrome.runtime.id && api === chrome.runtime,
                copy.name, copy.version, copy.manifest_version, copy.content_scripts[0].js[0],
                api.getURL('icons/tea.svg?size=16#item'), api.getURL('/options.html'),
                api.getURL('https://example.net/other')
            ]);
        });"""
    finish = """document.addEventListener('headers', () => {
        document.documentElement.dataset.extension = chrome.runtime.id;
    });"""
    html = b"""<!doctype html><link rel=icon href=data:,><script>
        document.dispatchEvent(new Event('headers'));
        document.title = typeof globalThis.chrome?.runtime?.id;
    </script>"""
    with tempfile.TemporaryDirectory() as directory, application('', assets={'/menu': ('text/html', html)}) as (url, requests, _, _):
        root = Path(directory)
        (root / 'manifest.json').write_text(json.dumps(manifest), encoding='utf-8')
        (root / 'report.js').write_text(report, encoding='utf-8')
        (root / 'finish.js').write_text(finish, encoding='utf-8')
        with unpacked(browser, root) as client, capture.visit(client, url) as page:
            first = text(client, page, 'String(document.documentElement.dataset.extension)')
            fields = text(client, page, 'String(document.documentElement.dataset.manifest)')
            if text(client, page, 'document.title') != 'undefined':
                raise ValueError('page received extension identity')
            identifier = extension_path_id(root)
            base = f'chrome-extension://{identifier}/'
            if first != identifier or json.loads(fields) != [identifier, True, display, '2.4', 3, 'report.js',
                    base + 'icons/tea.svg?size=16#item', base + 'options.html', base + 'https://example.net/other']:
                raise ValueError(f'wrong runtime ID or metadata {first!r}, {fields!r}')
            expect_paths(requests, '/menu')
            if not requests.empty():
                raise ValueError('unexpected extension request')
            print('isolated extension ID, two script groups, fresh manifest copies and extension URLs', flush=True)


def extension_labels(browser: Native | capture.Cdp) -> None:
    manifest = {
        'manifest_version': 3, 'name': 'Order labels', 'version': '1.0',
        'content_scripts': [{'matches': ['http://127.0.0.1/*'], 'js': ['label.js'], 'run_at': 'document_start'}],
    }
    markup = b"""<!doctype html><script>
        globalThis.pageMarker = 'page';
        document.pageMarker = 'page';
        document.dispatchEvent(new Event('order-start'));
    </script><title>Order</title><link rel=icon href=data:,>
    <button style="position:absolute;left:0;top:0;width:210px;height:80px" id=item data-count=3>Order</button>"""
    source = """globalThis.extensionMarker = 'private'
    document.extensionMarker = 'private'
    document.addEventListener('order-start', () => document.documentElement.dataset.started = 'yes')
    addEventListener('DOMContentLoaded', () => {
        const item = document.getElementById('item')
        item.textContent = 'Tea ' + item.dataset.count
        item.addEventListener('click', event => {
            item.textContent = [event.isTrusted, globalThis.extensionMarker, document.extensionMarker,
                typeof globalThis.pageMarker, typeof document.pageMarker].join('/')
        })
    })"""
    state = """[document.title, typeof globalThis.extensionMarker, typeof document.extensionMarker,
        document.documentElement.dataset.started || '-', document.getElementById('item').textContent].join('|')"""
    redirects: dict[str, str] = {}
    with tempfile.TemporaryDirectory() as temp, application('', assets={'/menu': ('text/html', markup)},
                                                         redirects=redirects) as (url, requests, _, _):
        root = Path(temp)
        (root / 'manifest.json').write_text(json.dumps(manifest), encoding='utf-8')
        (root / 'label.js').write_text(source, encoding='utf-8')
        other = url.replace('127.0.0.1', 'localhost')
        redirects['/leave'] = other
        with unpacked(browser, root) as client:
            with capture.visit(client, url) as page:
                expected = 'Order|undefined|undefined|yes|'
                if (before := text(client, page, state)) != expected + 'Tea 3':
                    raise ValueError(f'wrong extension start or isolated state: {before!r}')
                click(client, page, 45, 32)
                if (after := text(client, page, state)) != expected + 'true/private/private/undefined/undefined':
                    raise ValueError(f'wrong extension click result: {after!r}')
            with capture.visit(client, url.removesuffix('menu') + 'leave') as page:
                if (other_state := text(client, page, state)) != 'Order|undefined|undefined|-|Order':
                    raise ValueError(f'content script matched the redirect source: {other_state!r}')
            expect_paths(requests, '/menu', '/leave', '/menu')
            print('isolated labels before the first page script, trusted click and redirect exclusion', flush=True)


def appliance(browser: Native) -> None:
    def blocked(client: capture.Cdp, url: str, reason: str) -> None:
        try:
            with capture.visit(client, url):
                raise ValueError(f'appliance reached {url} without relay permission')
        except capture.NavigationError as error:
            if error.reason != reason or error.cleanup_failed:
                raise

    def evaluate(client: capture.Cdp, page: str, expression: str, expected: str) -> None:
        result = client.send('Runtime.evaluate', {
            'expression': expression, 'returnByValue': True, 'awaitPromise': True,
        }, session=page, timeout=12)
        if 'exceptionDetails' in result or result['result'].get('value') != expected:
            raise ValueError(f'unexpected appliance response: {result}')

    def proxied(client: capture.Cdp, address: str) -> None:
        worker = b"fetch('/data').then(r => r.text()).then(value => postMessage(value));"
        assets = {'/agent.js': ('text/javascript', worker), '/data': ('text/plain', b'relay')}
        peer = socket_fixture.Peer(origin='http://127.0.0.1:8081')
        target = 'http://127.0.0.1:8081/basket'
        relay = socket_fixture.Relay()
        with application('', redirects={'/go': target}, assets=assets, sockets=peer, relay=relay) as (_, requests, _, _):
            with capture.visit(client, 'http://forms.test/go') as page:
                evaluate(client, page, "location.href", target)
                evaluate(client, page, """new Promise(resolve => {
                    const worker = new Worker('/agent.js');
                    worker.onmessage = e => resolve(e.data);
                    worker.onerror = () => resolve('worker failed');
                })""", 'relay')
                socket_echo(client, page, peer)
                expect_paths(requests, '/go', '/basket', '/agent.js', '/data', '/room?table=1')
            alias = 'http://100.96.0.1:8080/basket'
            with capture.visit(client, alias) as page:
                evaluate(client, page, "!isSecureContext && location.href", alias)
                evaluate(client, page, "fetch('/data').then(r => r.text())", 'relay')
                expect_paths(requests, '/basket', '/data')
            blocked(client, 'https://blocked.test/', 'net::ERR_SOCKS_CONNECTION_FAILED')
            blocked(client, address, 'net::ERR_SOCKS_CONNECTION_FAILED')
        expected = [
            ('forms.test', 80), *[('127.0.0.1', 8081)] * 4, *[('100.96.0.1', 8080)] * 2,
            ('blocked.test', 443), ('127.0.0.1', urlsplit(address).port),
        ]
        if relay.destinations != expected:
            raise ValueError(f'unexpected guest CONNECTs: {relay.destinations}')

    with tempfile.TemporaryDirectory() as directory, application('') as (trap, direct, _, _):
        options = ['--appliance', '--remote-debugging-port=9221', f'--user-data-dir={directory}/profile']
        with native_process(browser, *options) as (process, fd):
            client = capture.Cdp(native_endpoint(browser, process, fd))
            try:
                proxied(client, trap)
                blocked(client, trap, 'net::ERR_PROXY_CONNECTION_FAILED')
                client.send('Browser.close')
                if process.wait(timeout=10):
                    raise RuntimeError('appliance browser failed to close')
            finally:
                client.close()
        if not direct.empty():
            raise ValueError('appliance contacted the origin directly')
        print('SOCKS5 name, redirect, worker, fetch and socket, no direct fallback after denial or shutdown', flush=True)


def run(browser: Native, case: Case) -> None:
    if case is Case.APPLIANCE:
        appliance(browser)
        return
    if case is Case.EXTENSION_OPTIONS:
        extension_options(browser)
        return
    if case is Case.EXTENSION_POPUP:
        extension_popup(browser)
        return
    if case is Case.WORKER_SETTINGS:
        worker_settings(browser)
        return
    if case is Case.WORKER_ALARMS:
        worker_alarms(browser)
        return
    if case is Case.EXTENSION_SCRIPTING:
        extension_scripting(browser)
        return
    if case is Case.EXTENSION_SENDER:
        extension_sender(browser)
        return
    if case is Case.EXTENSION_BROADCAST:
        extension_broadcast(browser)
        return
    if case is Case.EXTENSION_EXTERNAL:
        extension_external(browser)
        return
    if case is Case.EXTENSION_RULES:
        extension_rules(browser)
        return
    if case is Case.EXTENSION_ASSETS:
        extension_assets(browser)
        return
    if case is Case.EXTENSION_OFFSCREEN:
        extension_offscreen(browser)
        return
    if case is Case.EXTENSION_HEADERS:
        extension_headers(browser)
        return
    if case is Case.EXTENSION_CALLBACK:
        extension_callback(browser)
        return
    if case is Case.EXTENSION_MANAGER:
        extension_manager(browser)
        return
    if case is Case.EXTENSION_LOOKUP:
        extension_lookup(browser)
        return
    if case is Case.EXTENSION_BADGE:
        extension_badge(browser)
        return
    if case is Case.EXTENSION_PORTS:
        extension_ports(browser)
        return
    if case is Case.EXTENSION_TABS:
        extension_tabs(browser)
        if isinstance(browser, Window):
            extension_commands(browser.binary, browser.tools)
        return
    if case is Case.EXTENSION_WORKER:
        extension_worker(browser)
        return
    if case is Case.EXTENSION_ACTION:
        extension_action(browser)
        return
    if case is Case.EXTENSION_STORAGE:
        extension_storage(browser)
        return
    if case is Case.EXTENSION_KEY:
        extension_key(browser)
        return
    if case is Case.EXTENSION_INSTALL:
        extension_install(browser)
        return
    if case is Case.EXTENSION_RUNTIME:
        extension_runtime(browser)
        return
    if case is Case.EXTENSION_BUDGET:
        extension_budget(browser)
        return
    if case is Case.EXTENSION_LABELS:
        extension_labels(browser)
        return
    if case is Case.ORDERS:
        orders(browser)
        return
    if case is Case.PAGES:
        with tempfile.TemporaryDirectory() as directory:
            expected, required = local.fixtures(Path(directory))
            names = sorted(expected)
            with capture.serve(Path(directory)) as origin:
                def read() -> dict[str, str | None]:
                    with connected(browser) as client:
                        return capture.read_pages(client, 'Manganese', origin, names, local.read)

                rows = local.repeated('Manganese', read(), read())
            local.report(expected, required, {'manganese': rows})
        return
    with connected(browser) as client:
        if case is Case.ORIGIN:
            for url, title in [('data:text/html,<title>Opaque</title>', 'Opaque'), ('about:blank', '')]:
                with capture.visit(client, url) as page:
                    if text(client, page, "document.title+'|'+location.origin") != title + '|null':
                        raise ValueError(f'unexpected origin for {url}')
                    print(url, 'opaque origin serialized as null', flush=True)
        elif case is Case.CHILD_FORM:
            child_form(client)
        elif case is Case.CHILD_BUDGET:
            child_budget(client)
        elif case is Case.CHILD_INPUT:
            child_input(client)
        elif case is Case.CHILD_PIXELS:
            child_pixels(client)
        elif case is Case.CHILD_LOAD:
            child_load(client)
        elif case is Case.CHILD_INLINE:
            child_inline(client)
        elif case is Case.CHILD_REFUSAL:
            refused_children(client)
        elif case in (Case.IMAGE, Case.CHILD):
            painted_resource(client, case)
        elif case is Case.CANVAS:
            canvas_pixels(client)
        elif case is Case.JPEG:
            canvas_jpeg(client)
        elif case is Case.PNG:
            network_png(client)
        elif case is Case.INSERT:
            insert_text(client)
        elif case is Case.KEYBOARD:
            keyboard(client)
        elif case is Case.SERVICES:
            timed_services(client)
        elif case is Case.HANDLE_BUDGET:
            handle_budget(client)
        elif case is Case.PROMISES:
            promises(client)
            pending_evaluations(client)
        elif case is Case.EMULATION:
            emulation(client)
        elif case is Case.STARTUP:
            startup(client)
        elif case is Case.TURNS:
            turns(client)
        elif case is Case.SILENT:
            abort_with_replacement(client)
            silent_abort(client)
            silent(client)
        elif case is Case.SOCKET:
            socket_failure(client)
        elif case is Case.SOCKET_EXCHANGE:
            socket_exchange(client)
        elif case is Case.DEDICATED:
            dedicated_worker(client)
        elif case is Case.WORKER_TARGET:
            worker_target(client)
        elif case is Case.WORKER_CHANNEL:
            worker_channel(client)
        elif case in CONTROL_CASES:
            CONTROL_CASES[case](client)
        elif case is Case.WORKER_BURST:
            worker_burst(client)
        elif case is Case.MEDIA:
            media_surface(client)
            media_elements(client)
        elif case is Case.INCOMPLETE:
            incomplete(client)
        elif case is Case.NAVIGATION:
            document_navigation(client)
            pending_navigation(client)
        elif case is Case.ORIGIN_RETRY:
            origin_cache_retry(client)
        elif case is Case.INTERCEPTION:
            intercepted_images(client)
        elif case is Case.ASSETS:
            live_assets(client)
        elif case is Case.QUEUE:
            queued_fetches(client)
        elif case is Case.FRAGMENTS:
            fragment_navigation(client)
            stop_before_fragment(client)
        elif case is Case.HISTORY:
            session_history(client)
        elif case is Case.WIDE:
            shallow_tree(client)
        elif case is Case.UNICODE_MAPPING:
            unicode_integration(client)
        elif case is Case.UNICODE_BIDI:
            unicode_bidi(client)
        elif case is Case.UNICODE_QUOTES:
            unicode_quotes(client)
        elif case is Case.RUNTIME:
            runtime(client)
        elif case is Case.MARGINS:
            margins(client)
        elif case is Case.GEOMETRY:
            geometry(client)
        elif case is Case.PROPERTIES:
            properties(client)
        elif case is Case.PROFILE:
            profile(client)
        else:
            check(client, 'available p' if case is Case.ASCII else ANSWER, case is Case.CANCEL)


if __name__ == '__main__':
    try:
        capture.run_interruptible(main, force_on_second=True)
    except Empty:
        sys.exit('journey.py: timed out waiting for a request')
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'journey.py: {error}')
