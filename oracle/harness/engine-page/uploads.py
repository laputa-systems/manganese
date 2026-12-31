"""Select a local file through the desktop or CDP and verify the document POST."""
import argparse
from collections.abc import Callable
from contextlib import closing
import hashlib
import os
from pathlib import Path
from queue import SimpleQueue
import re
import struct
import subprocess
import tempfile
import time

from journey import (
    CdpError, Native, Window, application, banner, browser_process, capture, click, connected, native_process,
    peer_address, peer_click, peer_command, peer_ctrl, peer_key, prepare_loopback, quit_window,
    renderer_pool, text, wait_color, window_process,
)


PAYLOAD = (bytes(range(256)) * 586)[:150000]
PAGE = b"""<!doctype html><meta charset=utf-8><link rel=icon href=data:,>
<style>body{margin:0}input,button{display:block;width:300px;height:60px}</style>
<input id="upload" type="file"><button id="send-upload"
 onclick="fetch('/upload',{method:'POST',body:document.querySelector('#upload').files[0]}).then(r=>r.text()).then(n=>document.title='Stored '+n)">Upload</button>
<script>
const control=document.querySelector('#upload'), events=[];
for(const name of ['input','change']) control.addEventListener(name,e=>events.push(e.type+':'+e.isTrusted));
</script>"""


def picker(browser: Path, tools: Path, home: Path) -> None:
    page = b"""<!doctype html><link rel=icon href=data:,>
    <style>body{margin:0;background:#436fa3}input,a{display:block;width:300px;height:60px}</style>
    <input type=file id=pick><a href=/file>Download</a><input id=other>
    <script>
    let trusted=false;
    pick.onfocus=()=>document.body.style.background='#488451';
    other.onfocus=()=>document.body.style.background='#604881';
    pick.oninput=e=>trusted=e.isTrusted;
    pick.onchange=e=>{
      if (!trusted || !e.isTrusted || pick.files.length!==1 || pick.files[0].name!=='input.bin') return;
      fetch('/upload',{method:'POST',body:pick.files[0]}).then(()=>document.body.style.background='#824839');
    };
    </script>"""
    posts: SimpleQueue[tuple[str, dict[str, str], bytes]] = SimpleQueue()
    assets = {'/menu': ('text/html', page), '/file': ('application/octet-stream', PAYLOAD)}
    downloads = home / 'Downloads'
    downloads.mkdir(mode=0o700)
    occupied = downloads / 'saved.bin'
    occupied.write_bytes(b'keep')
    environment = {**os.environ, 'HOME': str(home)}
    environment.pop('MANGANESE_FILE_INPUT', None)
    with application('', assets=assets, posts=posts, dispositions={'/file': 'attachment; filename=saved.bin'}) as (
        url, requests, _, _,
    ), window_process(browser, tools, environment=environment) as (process, fd, runtime, output):
        frame = output / 'frame.rgba'
        file = runtime / 'input.bin'
        file.write_bytes(PAYLOAD)

        def wait_pixels(offset: int, expected: bytes) -> None:
            end = time.monotonic() + 5
            while frame.read_bytes()[offset:offset + len(expected)] != expected:
                if time.monotonic() >= end:
                    raise ValueError(f'expected desktop pixels at {offset}')
                time.sleep(.025)

        def enter_path(path: str) -> None:
            peer_ctrl(runtime, 22, shift=True)
            wait_pixels(0, bytes.fromhex('1f2f41ff'))
            payload = os.fsencode(path)
            peer_command(runtime, struct.pack('<BH', 8, len(payload)) + payload)
            peer_ctrl(runtime, 47)
            end = time.monotonic() + 5
            while True:
                pixels = frame.read_bytes()
                if any(min(pixels[y * 3200 + 40 * 4:y * 3200 + 740 * 4:4]) < 100 for y in range(10, 34)):
                    break
                if time.monotonic() >= end:
                    raise ValueError('pasted path did not appear')
                time.sleep(.025)
            peer_key(runtime, 28)

        wait_color(output, bytes.fromhex('ffffffff'))
        peer_ctrl(runtime, 38)
        peer_address(runtime, url)
        peer_key(runtime, 28)
        wait_color(output, bytes.fromhex('436fa3ff'))
        peer_click(runtime, 60, 30)
        wait_color(output, bytes.fromhex('488451ff'))
        top = frame.read_bytes()[:44 * 3200]
        enter_path('/' + 'w' * 200)
        wait_pixels(0, bytes.fromhex('aa2a30ff'))
        peer_key(runtime, 1)
        wait_pixels(0, top)
        before = frame.read_bytes()[516 * 3200:]
        enter_path(str(file))
        prompt = banner(output)
        peer_key(runtime, 1)
        wait_pixels(516 * 3200, before)
        enter_path(str(file))
        if banner(output) != prompt or not posts.empty():
            raise ValueError('cancelled selection posted bytes or changed the next prompt')
        peer_click(runtime, 60, 150)
        wait_color(output, bytes.fromhex('604881ff'))
        peer_ctrl(runtime, 22, shift=True)
        banner(output, previous=prompt)
        peer_click(runtime, 60, 30)
        wait_color(output, bytes.fromhex('488451ff'))
        enter_path(str(file))
        if banner(output) != prompt or not posts.empty():
            raise ValueError('focus change authorized the previous upload')
        peer_ctrl(runtime, 22, shift=True)
        route, headers, body = posts.get(timeout=10)
        if (route != '/upload' or headers.get('origin') != url.removesuffix('/menu') or body != PAYLOAD):
            raise ValueError((route, len(body)))
        wait_color(output, bytes.fromhex('824839ff'))
        before = frame.read_bytes()[516 * 3200:]
        peer_click(runtime, 60, 90)
        prompt = banner(output)
        peer_key(runtime, 1)
        wait_pixels(516 * 3200, before)
        if list(downloads.iterdir()) != [occupied] or occupied.read_bytes() != b'keep':
            raise ValueError('cancel changed the occupied destination')
        peer_click(runtime, 60, 90)
        if banner(output) != prompt:
            raise ValueError('download prompt changed after cancellation')
        peer_ctrl(runtime, 31, shift=True)
        banner(output, previous=prompt)
        if {f.name: f.read_bytes() for f in downloads.iterdir()} != {'saved.bin': b'keep', 'saved (1).bin': PAYLOAD}:
            raise ValueError('download clobbered the original or failed to save the next file')
        quit_window(process, fd, runtime)
        if ([requests.get(timeout=2)[0] for _ in range(4)] != ['/menu', '/upload', '/file', '/file']
                or not requests.empty() or not posts.empty()):
            raise ValueError('unexpected transfer requests')
        print('Tinyland upload and occupied download', len(body), hashlib.sha256(body).hexdigest(), flush=True)


def reject(operation: Callable[[], object]) -> None:
    try:
        operation()
    except CdpError:
        return
    raise ValueError('invalid selection succeeded')


def exercise(client: capture.Cdp, file: Path, *, grants: bool) -> None:
    posts: SimpleQueue[tuple[str, dict[str, str], bytes]] = SimpleQueue()
    with application('', assets={'/menu': ('text/html', PAGE)}, posts=posts) as (url, paths, _, _), \
            capture.visit(client, url) as page:
        def query(selector: str) -> int:
            params = {'nodeId': root, 'selector': selector}
            return client.send('DOM.querySelector', params, session=page)['nodeId']

        def select(node: int, *files: Path) -> None:
            params = {'nodeId': node, 'files': list(map(str, files))}
            client.send('DOM.setFileInputFiles', params, session=page)

        file.write_bytes(PAYLOAD)
        root = client.send('DOM.getDocument', session=page)['root']['nodeId']
        node = query('#upload')
        button = query('#send-upload')
        if node <= 0 or button <= 0:
            raise ValueError('missing file control or upload button')
        reject(lambda: select(button, file))
        if grants:
            reject(lambda: select(node, file, file))
            other = file.with_name('other.bin')
            other.write_bytes(b'ungranted')
            reject(lambda: select(node, other))
            file.unlink()
            file.symlink_to(other)
            reject(lambda: select(node, file))
            file.unlink()
            file.write_bytes(bytes((1 << 20) + 1))
            reject(lambda: select(node, file))
            file.write_bytes(PAYLOAD)
        if text(client, page, "control.files.length+'|'+events.length") != '0|0':
            raise ValueError('rejected selection changed the document')
        select(node, file)
        deadline = time.monotonic() + 5
        while text(client, page, "''+events.length") != '2':
            if time.monotonic() >= deadline:
                raise TimeoutError('file events did not arrive')
            time.sleep(.025)
        actual = text(client, page, "[control.files.length,control.files[0].name,control.files[0].size,control.files[0].type,events].join('|')")
        if actual != f'1|{file.name}|150000|application/octet-stream|input:true,change:true':
            raise ValueError(actual)
        if grants:
            file.write_bytes(b'replaced')
        click(client, page, 70, 90)
        route, headers, body = posts.get(timeout=10)
        if (route != '/upload' or headers.get('origin') != url.removesuffix('/menu')
                or headers.get('content-type') != 'application/octet-stream'
                or headers.get('content-length') != str(len(PAYLOAD)) or body != PAYLOAD):
            raise ValueError((route, len(body), headers.get('content-type')))
        if [paths.get(timeout=2)[0] for _ in range(2)] != ['/menu', '/upload'] or not paths.empty() or not posts.empty():
            raise ValueError('unexpected request')
        print(actual, headers.get('content-type'), hashlib.sha256(body).hexdigest(), flush=True)
        if not grants:
            select(node, file, file)
            print('duplicate paths selected', text(client, page, "''+control.files.length"), flush=True)


def sdk_files(browser: Native, hydrogen: bool, tools: Path, downloads: Path) -> None:
    sources = Path(__file__).resolve().parents[2] / 'launch/contract/shadowdriver'
    incoming = downloads.with_name('Uploads')
    incoming.mkdir()
    page = PAGE + b"""<button id=blob onclick="
        const a=document.createElement('a');a.href=window.URL.createObjectURL(new Blob(['client download']));
        a.download='client-download.txt';a.click()">Download</button>"""
    posts: SimpleQueue[tuple[str, dict[str, str], bytes]] = SimpleQueue()
    with tempfile.TemporaryDirectory() as profile, application('', assets={'/menu': ('text/html', page)}, posts=posts) as (url, _, _, _):
        options = ['--remote-debugging-port=9221', f'--user-data-dir={profile}']
        env = os.environ.copy()
        if hydrogen:
            if not isinstance(browser, Path):
                raise ValueError('expected the Hydrogen executable')
            print('Hydrogen r2', capture.verify_browser(browser), flush=True)
            env['LD_LIBRARY_PATH'] = str(browser.parent / 'lib')
            launch = browser_process([browser, '--headless', *options, '--no-sandbox', '--disable-gpu',
                                      '--no-proxy-server', 'about:blank'], env)
        else:
            env['MANGANESE_FILE_INPUT'] = str(incoming / 'shadowdriver-upload.bin')
            launch = native_process(browser, *options, environment=env)
        with launch as (process, fd):
            deadline = time.monotonic() + 20
            while not (match := re.search(rb'DevTools listening on (ws://127\.0\.0\.1:9221/\S+)\n', os.pread(fd, 65536, 0))):
                if process.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError('missing browser endpoint')
                time.sleep(.025)
            with closing(capture.Cdp(match[1].decode())) as control:
                subprocess.run([
                    'bwrap', '--die-with-parent', '--unshare-pid', '--clearenv', '--dev', '/dev', '--proc', '/proc',
                    '--ro-bind', tools / 'sdk', '/bin/sdk', '--ro-bind', tools / 'xsh', '/bin/xsh',
                    '--ro-bind', sources, '/client', '--bind', incoming, incoming, '--ro-bind', downloads, downloads,
                    '--setenv', 'CDP_ENDPOINT', 'http://127.0.0.1:9221', '--chdir', '/client',
                    '/bin/xsh', 'native-files.xsh', url,
                ], check=True, timeout=75)
                route, headers, body = posts.get(timeout=5)
                if (route != '/upload' or body != PAYLOAD or not posts.empty()
                        or headers.get('content-type') != 'application/octet-stream'):
                    raise ValueError('wrong file or duplicate POST from SDK')
                print('SDK upload', len(body), hashlib.sha256(body).hexdigest(), flush=True)
                control.send('Browser.close')
                if process.wait(timeout=10):
                    raise RuntimeError('browser failed during shutdown')


def main() -> None:
    parser = argparse.ArgumentParser(
        description=__doc__,
        epilog='Example: %(prog)s --browser ./manganese --limits delegated',
    )
    target = parser.add_mutually_exclusive_group(required=True)
    target.add_argument('--browser', type=Path, help='combined static Manganese executable')
    target.add_argument('--hydrogen', type=Path, help='pinned Hydrogen r2 executable')
    target.add_argument('--direct', type=Path, help='direct Ladybird CDP launcher')
    parser.add_argument('--tinyland', type=Path, metavar='TOOLS', help='run the upload journey in a Tinyland window')
    renderer_pool.add_limits(parser)
    args = parser.parse_args()
    if args.tinyland and (not args.browser or args.limits is not renderer_pool.Limits.DELEGATED):
        parser.error('--tinyland requires --browser and --limits delegated')
    prepare_loopback()
    with tempfile.TemporaryDirectory() as folder:
        file = Path(folder).resolve() / 'shadowdriver-upload.bin'
        if args.hydrogen:
            print('Hydrogen r2', capture.verify_browser(args.hydrogen), flush=True)
            capture.replay(args.hydrogen, Path(folder) / 'profile', '', ['upload'],
                           lambda client, _: exercise(client, file, grants=False))
        else:
            if args.browser:
                os.environ['MANGANESE_FILE_INPUT'] = str(file)
            browser = args.browser or args.direct
            if args.tinyland:
                with renderer_pool.budget(args.limits):
                    picker(browser.resolve(strict=True), args.tinyland.resolve(strict=True), Path(folder).resolve())
                browser = Window(browser.resolve(strict=True), args.tinyland.resolve(strict=True))
            with renderer_pool.budget(args.limits), connected(browser) as client:
                exercise(client, file, grants=bool(args.browser))


if __name__ == '__main__':
    capture.run_interruptible(main, force_on_second=True)
