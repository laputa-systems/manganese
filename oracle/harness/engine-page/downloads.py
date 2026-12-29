"""Exercise the Shadowdriver blob download through trusted input and the browser CDP session."""
import argparse
from pathlib import Path
import subprocess
import sys
import tempfile

from journey import application, capture, click, connected, prepare_loopback, renderer_pool, text


DIRECTORY = Path('/home/browser/Downloads')
NAME = 'client-download.txt'
PAYLOAD = b'client download'
PAGE = """<!doctype html><meta charset=utf-8><button style="width:160px;height:64px" onclick="
let a=document.createElement('a');
a.href=window.URL.createObjectURL(new Blob([{source}]));
a.download='{name}';a.click();window.download=a.href;{after}
">Download</button>"""


def exercise(client: capture.Cdp) -> None:
    files = {NAME: b'earlier download'}
    with (DIRECTORY / NAME).open('xb') as previous:
        previous.write(files[NAME])
    seen = set()
    for policy, name, source, body, after in [
        ('allow', NAME, "'client download'", PAYLOAD, ''),
        ('allowAndName', NAME, "'client download'", PAYLOAD, ''),
        ('allow', '資料.bin', 'new Uint8Array([0,1,128,255])', bytes([0, 1, 128, 255]), 'URL.revokeObjectURL(a.href)'),
        ('allow', 'empty.txt', "''", b'', ''),
        ('deny', 'blocked.txt', "'client download'", PAYLOAD, ''),
    ]:
        html = PAGE.format(source=source, name=name, after=after).encode()
        params = {'behavior': policy, 'eventsEnabled': True}
        if policy != 'deny':
            params['downloadPath'] = str(DIRECTORY)
        client.send('Browser.setDownloadBehavior', params)
        with application('', assets={'/menu': ('text/html', html)}) as (url, _, _, _), capture.visit(client, url) as page:
            click(client, page, 40, 30)
            begin = client.wait_event('Browser.downloadWillBegin', timeout=5)
            guid = begin['guid']
            source = text(client, page, 'window.download')
            if (begin.get('suggestedFilename') != name or begin.get('url') != source
                    or not source.startswith('blob:' + url.removesuffix('menu'))
                    or not begin.get('frameId') or not guid or guid in seen):
                raise ValueError(begin)
            seen.add(guid)
            for _ in range(16):
                progress = client.wait_event('Browser.downloadProgress', timeout=5)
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
            print(policy, expected, sorted(files), flush=True)


def main() -> None:
    parser = argparse.ArgumentParser(
        description=__doc__,
        epilog='Example: %(prog)s --browser ./manganese --limits delegated',
    )
    target = parser.add_mutually_exclusive_group(required=True)
    target.add_argument('--browser', type=Path, help='combined static Manganese executable')
    target.add_argument('--hydrogen', type=Path, help='pinned Hydrogen r2 executable')
    parser.add_argument('--sdk', type=Path, help='run the XSH file journey with this client image directory')
    renderer_pool.add_limits(parser)
    parser.add_argument('--private-home', action='store_true', help=argparse.SUPPRESS)
    args = parser.parse_args()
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
    if args.sdk:
        from uploads import sdk_files
        sdk_files(args.hydrogen or args.browser, bool(args.hydrogen), args.sdk.resolve(strict=True), DIRECTORY)
        return
    if args.hydrogen:
        print('Hydrogen r2', capture.verify_browser(args.hydrogen), flush=True)
        with tempfile.TemporaryDirectory() as profile:
            capture.replay(args.hydrogen, Path(profile), '', ['blob'], lambda client, _: exercise(client))
    else:
        with connected(args.browser) as client:
            exercise(client)


if __name__ == '__main__':
    capture.run_interruptible(main, force_on_second=True)
