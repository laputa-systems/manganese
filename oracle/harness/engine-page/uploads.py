"""Select a local file through CDP and send it through a real document POST."""
import argparse
from collections.abc import Callable
from contextlib import closing
import hashlib
import os
from pathlib import Path
from queue import SimpleQueue
import re
import subprocess
import tempfile
import time

from journey import (
    CdpError, Native, Window, application, browser_process, capture, click, connected, native_process,
    prepare_loopback, renderer_pool, text,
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
                browser = Window(browser.resolve(strict=True), args.tinyland.resolve(strict=True))
            with renderer_pool.budget(args.limits), connected(browser) as client:
                exercise(client, file, grants=bool(args.browser))


if __name__ == '__main__':
    capture.run_interruptible(main, force_on_second=True)
