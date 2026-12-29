"""Exercise page and extension blob downloads in a private browser home."""
import argparse
from collections.abc import Iterator
from contextlib import contextmanager
from enum import StrEnum
from functools import partial
import hashlib
from itertools import product
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from journey import (
    Native, Window, application, capture, click, connected, enqueue, expect_paths, prepare_loopback,
    renderer_pool, tab_request, text, unpacked, wait_for_navigation,
)


DIRECTORY = Path('/home/browser/Downloads')
NAME = 'client-download.txt'
PAYLOAD = b'client download'
PAGE = """<!doctype html><meta charset=utf-8><button style="width:160px;height:64px" onclick="
let a=document.createElement('a');
a.href=window.URL.createObjectURL(new Blob([{source}]));
a.download='{name}';a.click();window.download=a.href;{after}
">Download</button>"""


class DownloadBehavior(StrEnum):
    ALLOW = 'allow'
    ALLOW_AND_NAME = 'allowAndName'
    DENY = 'deny'


class DownloadState(StrEnum):
    IN_PROGRESS = 'inProgress'
    COMPLETED = 'completed'
    CANCELED = 'canceled'


class DownloadEvent(StrEnum):
    START = 'Browser.downloadWillBegin'
    PROGRESS = 'Browser.downloadProgress'


def download_start(client: capture.Cdp) -> dict[str, object]:
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        event = client.next_message(deadline)
        match event.get('method'):
            case DownloadEvent.PROGRESS:
                raise ValueError(f'progress before download start: {event}')
            case DownloadEvent.START:
                params = event.get('params')
                if not isinstance(params, dict):
                    raise ValueError(event)
                return params
    raise TimeoutError('missing download start')


@contextmanager
def download_page(client: capture.Cdp, html: str, secure: bool) -> Iterator[tuple[str, str]]:
    if secure:
        from thread_archive import respond
        url = 'https://shop.test:8443/menu'
        with capture.visit(client, 'data:text/html,blank') as page:
            client.send('Fetch.enable', {'patterns': [{'urlPattern': url}]}, session=page)
            client.events.clear()
            navigation = enqueue(client, page, 'Page.navigate', {'url': url})
            respond(client, url, 'text/html; charset=utf-8', html, page)
            wait_for_navigation(client, page, navigation)
            yield url, page
    else:
        with application('', assets={'/menu': ('text/html', html.encode())}) as (url, _, _, _), capture.visit(client, url) as page:
            yield url, page


def attachments(client: capture.Cdp) -> None:
    body = bytes(range(256)) + b'\0\nHTTP download\n'
    assets = {
        '/menu': ('text/html', b'<title>Active</title><link rel=icon href="data:,"><a id=link href="/download">Save</a>'),
        '/download': ('application/octet-stream', body),
        '/saved': ('text/html', b'<script>document.title = "Replaced"</script>'),
    }
    dispositions = {
        '/download': 'attachment; filename="headed-proof.txt"',
        '/saved': "ATTACHMENT; filename=fallback.txt; filename*=UTF-8''saved%20copy.txt",
    }
    with application('', assets=assets, redirects={'/redirect': '/saved'}, dispositions=dispositions) as fixture:
        url, requests, _, _ = fixture
        base = url.removesuffix('menu')
        with capture.visit(client, url) as page:
            frame = client.send('Page.getFrameTree', session=page)['frameTree']['frame']['id']
            client.send('Network.enable', session=page)
            for policy, redirect, name in [
                (DownloadBehavior.ALLOW, False, 'headed-proof.txt'),
                (DownloadBehavior.ALLOW_AND_NAME, True, 'saved copy.txt'),
                (DownloadBehavior.DENY, False, 'headed-proof.txt'),
            ]:
                params = {'behavior': policy.value, 'eventsEnabled': True}
                if policy is not DownloadBehavior.DENY:
                    params['downloadPath'] = str(DIRECTORY)
                client.send('Browser.setDownloadBehavior', params)
                client.events.clear()
                if redirect:
                    result = client.send('Page.navigate', {'url': base + 'redirect'}, session=page)
                    if (result.get('frameId') != frame or result.get('isDownload') is not True
                            or result.get('errorText') != 'net::ERR_ABORTED' or not result.get('loaderId')):
                        raise ValueError(result)
                elif text(client, page, 'document.getElementById("link").click(); document.title') != 'Active':
                    raise ValueError('unexpected document replacement')
                begin = client.wait_event(DownloadEvent.START, timeout=5)
                final = 'saved' if redirect else 'download'
                response = client.wait_event('Network.responseReceived', session=page, timeout=5)
                failed = client.wait_event('Network.loadingFailed', session=page, timeout=5)
                if (response.get('type') != 'Document' or response.get('response', {}).get('url') != base + final
                        or not response.get('requestId') or response['requestId'] != failed.get('requestId')
                        or failed.get('errorText') != 'net::ERR_ABORTED' or failed.get('canceled') is not True):
                    raise ValueError((response, failed))
                if (begin.get('frameId') != frame or begin.get('url') != base + final
                        or begin.get('suggestedFilename') != name or not begin.get('guid')):
                    raise ValueError(begin)
                for _ in range(16):
                    progress = client.wait_event(DownloadEvent.PROGRESS, timeout=5)
                    if progress.get('guid') != begin['guid']:
                        raise ValueError(progress)
                    state = DownloadState(progress.get('state'))
                    if state is not DownloadState.IN_PROGRESS:
                        break
                expected_state = DownloadState.CANCELED if policy is DownloadBehavior.DENY else DownloadState.COMPLETED
                if state is not expected_state:
                    raise ValueError(progress)
                if policy is not DownloadBehavior.DENY:
                    destination = DIRECTORY / (begin['guid'] if policy is DownloadBehavior.ALLOW_AND_NAME else name)
                    expected = assets['/' + final][1]
                    if destination.read_bytes() != expected or progress.get('receivedBytes') != len(expected):
                        raise ValueError(progress)
                    destination.unlink()
                if list(DIRECTORY.iterdir()) or text(client, page, 'location.href + "|" + document.title') != url + '|Active':
                    raise ValueError('attachment changed the document or left unexpected files')
                print('attachment', policy, name, state, flush=True)
            expect_paths(requests, '/menu', '/download', '/redirect', '/saved', '/download')


def exercise(client: capture.Cdp) -> None:
    attachments(client)
    files = {NAME: b'earlier download'}
    with (DIRECTORY / NAME).open('xb') as previous:
        previous.write(files[NAME])
    seen = set()
    cases = [
        ('allow', NAME, "'client download'", PAYLOAD, ''),
        ('allowAndName', NAME, "'client download'", PAYLOAD, ''),
        ('allow', '資料.bin', 'new Uint8Array([0,1,128,255])', bytes([0, 1, 128, 255]), 'URL.revokeObjectURL(a.href)'),
        ('allow', 'empty.txt', "''", b'', ''),
        ('deny', 'blocked.txt', "'client download'", PAYLOAD, ''),
    ]
    for secure, (policy, name, source, body, after) in product((False, True), cases):
        html = PAGE.format(source=source, name=name, after=after)
        params = {'behavior': policy, 'eventsEnabled': True}
        if policy != 'deny':
            params['downloadPath'] = str(DIRECTORY)
        client.send('Browser.setDownloadBehavior', params)
        with download_page(client, html, secure) as (url, page):
            click(client, page, 40, 30)
            begin = download_start(client)
            guid = begin['guid']
            source = text(client, page, 'window.download')
            if (begin.get('suggestedFilename') != name or begin.get('url') != source
                    or not source.startswith('blob:' + url.removesuffix('menu'))
                    or not begin.get('frameId') or not guid or guid in seen):
                raise ValueError(begin)
            seen.add(guid)
            for _ in range(16):
                progress = client.wait_event(DownloadEvent.PROGRESS, timeout=5)
                if progress['guid'] != guid:
                    raise ValueError(progress)
                if progress['state'] != 'inProgress':
                    break
            expected = 'canceled' if policy == 'deny' else 'completed'
            if progress['state'] != expected:
                raise ValueError(progress)
            if policy != 'deny':
                if progress['receivedBytes'] != len(body) or progress['totalBytes'] != len(body):
                    raise ValueError(progress)
                destination = guid if policy == 'allowAndName' else name
                if 'filePath' in progress and progress['filePath'] != str(DIRECTORY / destination):
                    raise ValueError(progress)
                files[destination] = body
            if {path.name: path.read_bytes() for path in DIRECTORY.iterdir()} != files:
                raise ValueError(f'wrong files for {policy}: {[(p.name, p.stat().st_size) for p in DIRECTORY.iterdir()]}')
            print(url, policy, expected, sorted(files), flush=True)


ONEFILE = {
    'features/onefile/offscreen.html': 'beb5dec980c83079d28ffb6736fb2cfd7f507958f248096594fc17f4b68557d0',
    'features/onefile/offscreen.js': '0db5b0b70e08a85b48aebd75675bacc97e9de70c71cb33b94553e4469d0fb2af',
}
ONEFILE_WORKER = """
const path = 'features/onefile/offscreen.html';
let live;
let released;
async function prepare(key) {
    if (key === 'revoked') return {url:released, release() {}};
    const windows = await clients.matchAll({type:'window', includeUncontrolled:true});
    const target = windows.find(client => client.url === chrome.runtime.getURL(path));
    if (!target || !(target instanceof WindowClient) || target.type !== 'window' ||
        target.focused || (await clients.get(target.id))?.url !== target.url ||
        (await clients.matchAll({type:'worker', includeUncontrolled:true})).some(item => item.id === target.id))
        throw Error('wrong offscreen client');
    if (live && live.id !== target.id) throw Error('lost client');
    live = target;
    const view = new Uint8Array(150000);
    for (let i = 0; i < view.length; ++i) view[i] = i + key.length;
    const bytes = view.buffer;
    const channel = new MessageChannel();
    const url = await new Promise((resolve, reject) => {
        channel.port1.onmessage = event => resolve(event.data);
        channel.port1.onmessageerror = () => reject(Error('port error'));
        target.postMessage({kind:'onefile/blob-url', type:'text/html', bytes}, [bytes, channel.port2]);
        if (bytes.byteLength !== 0) reject(Error('buffer not detached'));
    });
    return {url, release() {
        released = url;
        channel.port1.postMessage('onefile/release-blob');
        channel.port1.close();
    }};
}
async function retired() {
    await chrome.offscreen.closeDocument();
    return await clients.get(live.id) === undefined;
}
"""


def extension(browser: Native | capture.Cdp, *, onefile: Path | None) -> None:
    manifest = {
        'manifest_version': 3, 'name': 'Receipts', 'version': '1',
        'options_page': 'options.html' if onefile else 'helper.html', 'permissions': ['offscreen', 'downloads'],
        'background': {'type': 'module', 'service_worker': 'receipts.js'},
        'content_scripts': [{'matches': ['http://127.0.0.1/*'], 'js': ['load.js'], 'run_at': 'document_start'}],
    }
    worker = ONEFILE_WORKER if onefile else """
const path = 'helper.html';
async function prepare(key) {
    const url = await chrome.runtime.sendMessage({key});
    return {url, release() {}};
}
"""
    worker += """
async function save(key) {
    if (key === 'retired') return retired();
    if (typeof key === 'string' && key.startsWith('check:')) {
        for (let i = 0; i < 80; ++i) {
            const [item] = await chrome.downloads.search({id:Number(key.slice(6))});
            if (item && item.state !== 'in_progress') return [item.state, item.filename, item.fileSize, item.error];
            await new Promise(resolve => setTimeout(resolve, 25));
        }
        throw Error('no terminal download state');
    }
    if (key === 'first') await chrome.offscreen.createDocument({
        url:path, reasons:['BLOBS'], justification:'Prepare a receipt.'
    });
    const {url, release} = await prepare(key);
    try {
        const id = await chrome.downloads.download({url, filename:'order.html', conflictAction:'uniquify', saveAs:false});
        return [id, url];
    } finally {
        release();
    }
}
chrome.runtime.onMessage.addListener((key, sender, reply) => {
    save(key).then(reply, error => reply(String(error)));
    return true;
});
"""
    script = """
chrome.runtime.onMessage.addListener(({key}, sender, reply) => {
    if (typeof key !== 'string') return;
    const bytes = new Uint8Array(150000);
    for (let i = 0; i < bytes.length; ++i) bytes[i] = i + key.length;
    const url = URL.createObjectURL(new Blob([bytes], {type:'text/html'}));
    if (key === 'revoked') URL.revokeObjectURL(url);
    reply(url);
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
        (root / 'receipts.js').write_text(worker)
        (root / 'load.js').write_text(content)
        if onefile:
            (root / 'options.html').write_text('<!doctype html><title>Receipts</title>', encoding='utf-8')
            for path, digest in ONEFILE.items():
                asset = (onefile / path).read_bytes()
                if hashlib.sha256(asset).hexdigest() != digest:
                    raise ValueError(f'expected installed {path} at extensions 7e3cbdc')
                (root / path).parent.mkdir(parents=True, exist_ok=True)
                (root / path).write_bytes(asset)
        else:
            (root / 'helper.html').write_text('<!doctype html><script type="module" src="helper.js"></script>')
            (root / 'helper.js').write_text(script)
        with unpacked(browser, root) as client, capture.visit(client, url) as page:
            if isinstance(browser, Native):
                client.send('Browser.setDownloadBehavior', {'behavior': 'allow', 'eventsEnabled': True, 'downloadPath': str(DIRECTORY)})
            ids = set()
            files = {}
            for key, name in [('first', 'order.html'), ('second', 'order (1).html')]:
                result = tab_request(client, page, key)
                if not isinstance(result, list) or len(result) != 2:
                    raise ValueError(f'no extension download: {result!r}')
                serial, address = result
                if type(serial) is not int or serial <= 0 or serial in ids or not address.startswith('blob:chrome-extension://'):
                    raise ValueError(result)
                ids.add(serial)
                if isinstance(browser, Native):
                    begin = client.wait_event(DownloadEvent.START, timeout=5)
                    if begin['url'] != address or begin['suggestedFilename'] != 'order.html':
                        raise ValueError(begin)
                    for _ in range(16):
                        progress = client.wait_event(DownloadEvent.PROGRESS, timeout=5)
                        if progress['guid'] != begin['guid']:
                            raise ValueError(progress)
                        if progress['state'] != 'inProgress':
                            break
                    if progress['state'] != 'completed' or progress['receivedBytes'] != 150000:
                        raise ValueError(progress)
                    if progress.get('filePath') != str(DIRECTORY / name):
                        raise ValueError(progress)
                else:
                    state = tab_request(client, page, f'check:{serial}')
                    if state != ['complete', str(DIRECTORY / name), 150000, None]:
                        raise ValueError(state)
                files[name] = bytes((i + len(key)) % 256 for i in range(150000))
                if {path.name: path.read_bytes() for path in DIRECTORY.iterdir()} != files:
                    raise ValueError(f'wrong published archive for {key}')
            revoked = tab_request(client, page, 'revoked')
            if isinstance(browser, Native):
                if revoked != 'Error: Download refused':
                    raise ValueError(f'unexpected revoked blob result: {revoked!r}')
                client.send('Browser.setDownloadBehavior', {'behavior': 'deny', 'eventsEnabled': True})
                if tab_request(client, page, 'blocked') != 'Error: Download refused':
                    raise ValueError('policy did not deny the archive')
                begin = client.wait_event(DownloadEvent.START, timeout=5)
                for expected in ['inProgress', 'canceled']:
                    progress = client.wait_event(DownloadEvent.PROGRESS, timeout=5)
                    if progress['guid'] != begin['guid'] or progress['state'] != expected or progress['receivedBytes']:
                        raise ValueError(progress)
            else:
                if not isinstance(revoked, list) or len(revoked) != 2 or revoked[0] in ids:
                    raise ValueError(f'no revoked download state: {revoked!r}')
                state = tab_request(client, page, f'check:{revoked[0]}')
                if not isinstance(state, list) or state[0] != 'interrupted' or not state[3]:
                    raise ValueError(f'revoked blob result: {state!r}')
            if {path.name: path.read_bytes() for path in DIRECTORY.iterdir()} != files:
                raise ValueError('files changed after revocation')
            if onefile:
                if tab_request(client, page, 'retired') is not True:
                    raise ValueError('closed client remains addressable')
                print('Onefile received transferred buffers and ports, released its URL and retired its client ID', flush=True)
            expect_paths(requests, '/menu')
    print('two offscreen archives with unique names and 150000 exact bytes each, revoked URL rejected', flush=True)


def main() -> None:
    parser = argparse.ArgumentParser(
        description=__doc__,
        epilog='Example: %(prog)s --browser ./manganese --limits delegated',
    )
    target = parser.add_mutually_exclusive_group(required=True)
    target.add_argument('--browser', type=Path, help='combined static Manganese executable')
    target.add_argument('--hydrogen', type=Path, help='pinned Hydrogen r2 executable')
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--thread', type=Path, help='save a discussion from the installed suite')
    mode.add_argument('--capture', type=Path, help='use the unchanged production extension suite from this directory')
    mode.add_argument('--onefile', type=Path, help='use the installed suite offscreen helper from this directory')
    mode.add_argument('--extension', action='store_true', help='archive two blobs from an offscreen extension document')
    mode.add_argument('--sdk', type=Path, help='run the XSH file journey with this client image directory')
    parser.add_argument('--tinyland', type=Path, help='run the download workflow in a Tinyland window')
    renderer_pool.add_limits(parser)
    parser.add_argument('--private-home', action='store_true', help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.tinyland and (not args.browser or args.limits is not renderer_pool.Limits.DELEGATED):
        parser.error('--tinyland requires --browser and --limits delegated')
    if not args.private_home:
        prepare_loopback()
        home = str(Path.home())
        with renderer_pool.budget(args.limits):
            subprocess.run(['bwrap', '--die-with-parent', '--dev-bind', '/', '/', '--tmpfs', '/home',
                            '--bind', home, home, '--dir', str(DIRECTORY), '--chdir', str(Path.cwd()),
                            sys.executable, '-B', *sys.argv, '--private-home'], check=True, timeout=120)
        return
    if not DIRECTORY.parent.parent.is_mount() or list(DIRECTORY.iterdir()):
        raise ValueError('expected a private empty download directory')
    browser = args.browser or args.hydrogen
    native = Window(browser.resolve(strict=True), args.tinyland.resolve(strict=True)) if args.tinyland else browser
    if args.sdk:
        from uploads import sdk_files
        sdk_files(native, bool(args.hydrogen), args.sdk.resolve(strict=True), DIRECTORY)
        return
    if args.thread:
        from thread_archive import exercise as save_thread
        action = partial(save_thread, suite=args.thread, directory=DIRECTORY, tools=args.tinyland)
    elif args.capture:
        from onefile import exercise as save_page
        action = partial(save_page, suite=args.capture, directory=DIRECTORY, helper=ONEFILE, tools=args.tinyland)
    elif args.extension or args.onefile:
        action = partial(extension, onefile=args.onefile)
    else:
        action = exercise
    if args.hydrogen:
        print('Hydrogen r2', capture.verify_browser(args.hydrogen), flush=True)
        with tempfile.TemporaryDirectory() as profile:
            if action is not exercise:
                default = Path(profile) / 'Default'
                default.mkdir()
                (default / 'Preferences').write_text(json.dumps({
                    'download': {'default_directory': str(DIRECTORY), 'prompt_for_download': False},
                }))
            capture.replay(args.hydrogen, Path(profile), '', ['blob'], lambda client, _: action(client))
    elif action is not exercise:
        action(browser if args.capture or args.thread else native)
    else:
        with connected(native) as client:
            exercise(client)


if __name__ == '__main__':
    capture.run_interruptible(main, force_on_second=True)
