"""Compare live Blink box models and full viewport pixels with frozen Hydrogen."""
import argparse
import base64
from collections.abc import Iterator
from http.server import ThreadingHTTPServer
from pathlib import Path
import struct
import sys
import threading
import zlib

from renderer import Cdp, RelayPage, ROOT, compare, run_interruptible

sys.path.insert(0, str(ROOT / 'oracle/harness/png'))
from corpus import SIGNATURE, chunk, paeth

STATIC = {
    'block': '<div id="proof" style="width:100px;height:50px;background:#134579;border-top:4px solid red">'
             '<span style="display:inline-block;width:25px;height:16px;background:lime"></span></div>'
             '<script>document.body.remove()</script>',
    'effects': '<div id="proof" style="overflow:hidden;width:60px;height:30px;background:black">'
               '<div style="transform:translate(12px,8px);width:80px;height:40px;background:white;opacity:.5"></div></div>',
    'resources': '<link rel="stylesheet" href="/sheet.css"><img id="proof" src="/tile.png">',
    'text': '<div style="font:16px Noto Sans"><span id="proof">Simple text</span></div>',
}
SCRIPT = {
    'scroll': '<div id="proof" style="overflow:hidden;width:50px;height:32px"><div style="height:50px;background:blue"></div>'
              '<div style="height:50px;background:red"></div></div><script>document.getElementById("proof").scrollTop=35</script>',
}


class StaticPage(RelayPage):
    def do_GET(self) -> None:
        if self.path == '/sheet.css':
            mime, data = 'text/css', b'body{background:#234567}img{display:block;margin:15px}'
        elif self.path == '/tile.png':
            header = struct.pack('>IIBBBBB', 12, 8, 8, 2, 0, 0, 0)
            rows = (b'\0' + b'\xff\x88\0\0\xff\xff' * 6) * 8
            mime, data = 'image/png', SIGNATURE + chunk(b'IHDR', header) + chunk(b'IDAT', zlib.compress(rows)) + chunk(b'IEND', b'')
        elif (body := (STATIC | SCRIPT).get(self.path[1:])) is not None:
            mime, data = 'text/html', ('<!doctype html><body>' + body).encode()
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header('Content-Type', mime)
        self.send_header('Content-Length', str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def pixels(encoded: str, *, viewport: tuple[int, int] = (640, 480)) -> bytearray:
    png = base64.b64decode(encoded, validate=True)
    if not png.startswith(SIGNATURE):
        raise ValueError('invalid screenshot signature')
    offset, packed = 8, bytearray()
    while offset < len(png):
        size, kind = struct.unpack_from('>I4s', png, offset)
        body = png[offset + 8:offset + 8 + size]
        if png[offset:offset + 12 + size] != chunk(kind, body):
            raise ValueError('invalid screenshot chunk')
        offset += 12 + size
        if kind == b'IHDR':
            width, height, bits, color, method, filtering, interlace = struct.unpack('>IIBBBBB', body)
            if (width, height, bits, method, filtering, interlace) != (*viewport, 8, 0, 0, 0):
                raise ValueError(f'unexpected viewport or PNG mode {body!r}')
            channels = {2: 3, 6: 4}[color]
        elif kind == b'IDAT':
            packed.extend(body)
    stride = width * channels
    expected = (stride + 1) * height
    decoder = zlib.decompressobj()
    data = decoder.decompress(packed, expected + 1)
    if not decoder.eof or decoder.unused_data or len(data) != expected:
        raise ValueError('truncated screenshot')
    prior = bytearray(stride)
    result = bytearray()
    for offset in range(0, len(data), stride + 1):
        mode = data[offset]
        row = bytearray(data[offset + 1:offset + stride + 1])
        for i, byte in enumerate(row):
            left = row[i - channels] if i >= channels else 0
            above = prior[i]
            diagonal = prior[i - channels] if i >= channels else 0
            predictor = paeth(left, above, diagonal) if mode == 4 else (0, left, above, (left + above) // 2)[mode]
            row[i] = (byte + predictor) & 255
        prior = row
        if channels == 4:
            result.extend(row)
        else:
            for i in range(0, stride, 3):
                result.extend(row[i:i+3])
                result.append(255)
    return result


type Observations = dict[str, tuple[object, bytearray]]


def inspect(client: Cdp, origin: str, script: bool, hydrogen: bool) -> Observations:
    page = client.page()
    client.send('Page.enable', session=page)
    if hydrogen:
        client.send('Emulation.setDeviceMetricsOverride',
                    dict(width=640, height=480, deviceScaleFactor=1, mobile=False), session=page)
        client.send('Emulation.setScriptExecutionDisabled', {'value': not script}, session=page)
    results = {}
    for name in SCRIPT if script else STATIC:
        print('Hydrogen' if hydrogen else 'Manganese', name, flush=True)
        client.send('Page.navigate', {'url': origin + '/' + name}, session=page)
        client.wait_event('Page.loadEventFired', page, timeout=15)
        root = client.send('DOM.getDocument', {'depth': -1}, session=page)['root']
        def nodes(node: dict) -> Iterator[dict]:
            yield node
            for child in node.get('children', []):
                yield from nodes(child)
        node, = [n for n in nodes(root) if 'proof' in n.get('attributes', [])[1::2]]
        model = client.send('DOM.getBoxModel', {'nodeId': node['nodeId']}, session=page)['model']
        screenshot = client.send('Page.captureScreenshot', {'format': 'png'}, session=page)
        results[name] = model, pixels(screenshot['data'])
    return results


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False,
        epilog='Example: static_renderer.py --hydrogen /browser/chrome --launcher /bin/document_service --scratch /scratch. '
               'Ctrl-C shuts down the browser and relay. A second interrupt forces exit.')
    for field in ('hydrogen', 'launcher', 'scratch'):
        parser.add_argument('--' + field, type=Path, required=True)
    if len(sys.argv) == 1:
        parser.print_help()
        return
    args = parser.parse_args()
    with ThreadingHTTPServer(('127.0.0.1', 0), StaticPage) as server:
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            mismatches = []
            for script in (False, True):
                def capture(binary: Path, hydrogen: bool) -> Observations:
                    return compare(binary, args.scratch, server, hydrogen,
                                   lambda client, origin: inspect(client, origin, script, hydrogen), script)
                reference = capture(args.hydrogen, True)
                actual = capture(args.launcher, False)
                for name, (model, expected) in reference.items():
                    box, result = actual[name]
                    if model != box:
                        mismatches.append(f'{name} box: {model} != {box}')
                    if expected != result:
                        i = next(i for i, pair in enumerate(zip(expected, result, strict=True)) if pair[0] != pair[1])
                        i -= i % 4
                        mismatches.append(f'{name} pixel ({i//4%640},{i//4//640}): {list(expected[i:i+4])} != {list(result[i:i+4])}')
                    if model == box and expected == result:
                        print(f'{name}: exact box and 307200 RGBA pixels')
            if mismatches:
                raise ValueError('\n'.join(mismatches))
        finally:
            server.shutdown()
            thread.join()


if __name__ == '__main__':
    run_interruptible(main)
