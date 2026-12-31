"""Compare Tinyland image pixels and browser canvas exports with frozen Hydrogen r2."""
import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from journey import application, capture, desktop_session, expect_paths, prepare_loopback, renderer_pool, text

FIXTURES = Path(__file__).resolve().parents[2] / 'probes/capability/fixtures'
FORMATS = {'png': 'png', 'jpg': 'jpeg', 'webp': 'webp', 'gif': 'gif', 'bmp': 'bmp',
           'ico': 'x-icon', 'jxl': 'jxl', 'svg': 'svg+xml'}
RED = bytes.fromhex('ff0000ff') * 4
PIXELS = {'png': RED, 'gif': RED, 'bmp': RED, 'ico': RED, 'svg': RED,
          'jpg': bytes.fromhex('fe0000ff') * 4, 'webp': bytes.fromhex('ff0002ff') * 4,
          'jxl': bytes.fromhex('ff000bff') * 3 + bytes.fromhex('ff000aff')}
EXPORT = """(() => {
    const c = document.createElement('canvas'); c.width = 3; c.height = 1;
    const g = c.getContext('2d');
    g.fillStyle = '#ff0000'; g.fillRect(0,0,1,1);
    g.fillStyle = '#00ff0080'; g.fillRect(1,0,1,1);
    return JSON.stringify(['png', 'webp'].map(t => c.toDataURL('image/' + t, 1)));
})()"""
DECODE = """async url => {
    const image = new Image(); image.src = url;
    await image.decode();
    const c = document.createElement('canvas');
    c.width = image.naturalWidth; c.height = image.naturalHeight;
    const g = c.getContext('2d'); g.drawImage(image, 0, 0);
    return [c.width, c.height, ...g.getImageData(0, 0, c.width, c.height).data];
}"""


def reference(client: capture.Cdp, urls: dict[str, str]) -> dict[str, list[int]]:
    with application('', assets={'/menu': ('text/html', b'<!doctype html>')}) as (menu, *_):
        with capture.visit(client, menu) as page:
            return {name: client.evaluate(page, f'({DECODE})({json.dumps(url)})', timeout=6)
                    for name, url in urls.items()}


def observe(output: Path, expected: bytes, marker: int) -> bytes:
    end = time.monotonic() + 3
    while True:
        frame = (output / 'frame.rgba').read_bytes()
        if len(frame) == 800 * 600 * 4:
            start = 4 * (128 * 800 + 128)
            if frame[start - 4:start] == bytes((0, marker, 255, 255)):
                actual = frame[start:start + 8] + frame[start + 3200:start + 3208]
                if actual == expected or time.monotonic() >= end:
                    return actual
        if time.monotonic() >= end:
            raise ValueError(f'missing Tinyland frame for marker {marker}')
        time.sleep(.025)


def run(browser: Path, tools: Path, hydrogen: Path) -> None:
    inputs = {ext: (FIXTURES / ('sample.' + ext)).read_bytes() for ext in FORMATS}
    urls = {ext: 'data:image/' + FORMATS[ext] + ';base64,' + base64.b64encode(data).decode()
            for ext, data in inputs.items()}
    print('Hydrogen r2', capture.verify_browser(hydrogen), flush=True)
    with browser.open('rb') as source:
        print('browser sha256', hashlib.file_digest(source, 'sha256').hexdigest(), flush=True)
    with renderer_pool.delegated(), desktop_session(browser, tools) as (client, _, output):
        with application('', assets={'/menu': ('text/html', b'<!doctype html>')}) as (menu, *_):
            with capture.visit(client, menu) as page:
                exports = json.loads(text(client, page, EXPORT))
        errors = []
        declared = b'\xef\xbb\xbf<?xml\nversion="1.0"?>\n' + inputs['svg']
        for marker, (name, data) in enumerate({**inputs, 'declared-svg': declared}.items(), 1):
            ext = 'svg' if name == 'declared-svg' else name
            html = (f'<!doctype html><link rel=icon href=data:,><body style="margin:0;background:rgb(0,{marker},255)">'
                    '<img src=/pixel style="position:absolute;left:128px;top:128px">').encode()
            assets = {'/menu': ('text/html', html), '/pixel': ('image/' + FORMATS[ext], data)}
            with application('', assets=assets) as (menu, paths, *_):
                with capture.visit(client, menu) as page:
                    size = text(client, page, "[document.images[0].naturalWidth,document.images[0].naturalHeight].join(',')")
                    control = PIXELS[ext]
                    actual = observe(output, control, marker)
                    expect_paths(paths, '/menu', '/pixel')
                    print(name, size, actual.hex(), 'control', control.hex(), flush=True)
                    if size != '2,2' or actual != control or not paths.empty():
                        errors.append(name)
        external = b'<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"><image href="/other"/></svg>'
        for name, mime, body in [
            ('external SVG', 'image/svg+xml', external),
            ('unrelated XML', 'image/svg+xml', b'<?xml version="1.0"?><root/>'),
            ('wrong MIME', 'image/png', inputs['gif']),
            ('short GIF', 'image/gif', inputs['gif'][:-1]),
        ]:
            html = b'<!doctype html><link rel=icon href=data:,><img src=/pixel>'
            with application('', assets={'/menu': ('text/html', html), '/pixel': (mime, body)}) as (menu, paths, *_):
                with capture.visit(client, menu) as page:
                    state = text(client, page, "[document.images[0].complete,document.images[0].naturalWidth].join(',')")
                    expect_paths(paths, '/menu', '/pixel')
                    print(name, state, flush=True)
                    if state != 'true,0' or not paths.empty():
                        errors.append(name)
    for ext, value in zip(('png', 'webp'), exports, strict=True):
        if not value.startswith(f'data:image/{ext};base64,'):
            raise ValueError(f'wrong {ext} export')
        urls['export-' + ext] = value
    with tempfile.TemporaryDirectory() as profile:
        decoded = capture.replay(hydrogen, Path(profile), '', ['pixels'],
                                 lambda client, _: reference(client, urls))['pixels']
    for ext, pixels in PIXELS.items():
        if decoded[ext] != [2, 2, *pixels]:
            raise ValueError(f'Hydrogen fixture changed for {ext}')
    for ext in ('png', 'webp'):
        result = decoded['export-' + ext]
        print('Hydrogen decoded', ext, result, flush=True)
        if result != [3, 1, 255, 0, 0, 255, 0, 255, 0, 128, 0, 0, 0, 0]:
            errors.append('export-' + ext)
    if errors:
        raise ValueError('failed ' + ', '.join(errors))


def main() -> None:
    parser = capture.Parser(description=__doc__, allow_abbrev=False, formatter_class=argparse.RawDescriptionHelpFormatter,
                            epilog=f"""On Threadripper with TMPDIR set to checkout scratch, run under
cpu-slot, agent-admit (384 MiB, 128 pids) and unshare -Urn, in that order.
Set TINYLAND_XKB_ROOT to the pinned keyboard data.
Ctrl-C discards the run. Repeat with a fresh profile.

{capture.FOOTER}""")
    digest = hashlib.sha256(Path(__file__).read_bytes()).hexdigest()[:12]
    parser.add_argument('-v', '--version', action='version', version=f'%(prog)s 1 (source sha256 {digest})')
    parser.add_argument('--browser', type=Path, required=True, help='native Manganese executable')
    parser.add_argument('--tinyland', type=Path, required=True, help='directory with remote-host and tinyland')
    parser.add_argument('--hydrogen', type=Path, required=True, help='frozen r2 launcher for independent decoding')
    if not sys.argv[1:]:
        parser.print_help()
        return
    args = parser.parse_args()
    if not os.getenv('TMPDIR') or not os.getenv('CPU_SLOT_COUNT'):
        parser.error('run with checkout scratch under cpu-slot')
    for path in (args.browser, args.hydrogen, args.tinyland / 'tinyland', args.tinyland / 'remote-host'):
        if not path.is_file() or not os.access(path, os.X_OK):
            parser.error(f'expected executable: {path}')
    prepare_loopback()
    run(args.browser.resolve(), args.tinyland.resolve(), args.hydrogen.resolve())


if __name__ == '__main__':
    try:
        capture.run_interruptible(main, force_on_second=True)
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f'desktop_images.py: {error}')
