"""Check uploads, canceled attachments and retries through the Reactor files mount."""
from contextlib import closing
import hashlib
import os
from pathlib import Path
from queue import Empty, SimpleQueue
import stat
import subprocess
import sys
import time

from downloads import DIRECTORY, DownloadBehavior, DownloadEvent, DownloadState
import journey
from reactor_egress import arguments, guest
from reactor_rollback import Image, appliance
import uploads


def select(client: journey.capture.Cdp, page: str, name: str, *, denied: bool) -> None:
    root = client.send('DOM.getDocument', session=page)['root']['nodeId']
    node = client.send('DOM.querySelector', {'nodeId': root, 'selector': '#upload'}, session=page)['nodeId']
    if not node:
        raise ValueError('missing file input')
    try:
        client.send('DOM.setFileInputFiles', {'nodeId': node, 'files': [str(DIRECTORY / name)]}, session=page)
    except journey.CdpError as error:
        if not denied or error.cleanup_failed or error.error.get('code') != -32000:
            raise
        if journey.text(client, page, "String(control.files.length)") != '0':
            raise ValueError('denied selection changed the file input') from error
        print(name, 'refused', flush=True)
        return
    if denied:
        raise ValueError(f'accepted ungranted {name}')


def transfer(client: journey.capture.Cdp, directory: Path, image: Image) -> None:
    receipt = uploads.PAYLOAD[::-1]
    assets = {
        '/menu': ('text/html', uploads.PAGE + b'<a id="save" href="/receipt">Save</a>'),
        '/receipt': ('application/octet-stream', receipt),
    }
    posts: SimpleQueue[tuple[str, dict[str, str], bytes]] = SimpleQueue()
    dispositions = {'/receipt': 'attachment; filename="receipt.bin"'}
    if not stat.S_ISDIR(directory.lstat().st_mode) or list(directory.iterdir()):
        raise ValueError('expected a fresh files directory')
    with journey.application('', assets=assets, posts=posts, dispositions=dispositions) as fixture:
        local, paths, _, _ = fixture
        url = local.replace('127.0.0.1', '100.96.0.1')
        with journey.capture.visit(client, url) as page:
            for policy in (DownloadBehavior.DENY, DownloadBehavior.ALLOW):
                params = {'behavior': policy, 'eventsEnabled': True}
                if policy is DownloadBehavior.ALLOW:
                    params['downloadPath'] = str(DIRECTORY)
                client.send('Browser.setDownloadBehavior', params)
                client.events.clear()
                journey.text(client, page, "document.querySelector('#save').click(); 'sent'")
                begin = client.wait_event(DownloadEvent.START, timeout=10)
                if (not begin.get('guid') or begin.get('suggestedFilename') != 'receipt.bin'
                        or begin.get('url') != url.removesuffix('menu') + 'receipt'):
                    raise ValueError(begin)
                for _ in range(32):
                    progress = client.wait_event(DownloadEvent.PROGRESS, timeout=10)
                    if progress.get('guid') != begin['guid']:
                        raise ValueError(progress)
                    state = DownloadState(progress.get('state'))
                    if state is not DownloadState.IN_PROGRESS:
                        break
                if policy is DownloadBehavior.DENY:
                    deadline = time.monotonic() + 5
                    while list(directory.iterdir()) and time.monotonic() < deadline:
                        time.sleep(.05)
                    if state is not DownloadState.CANCELED or list(directory.iterdir()):
                        raise ValueError(f'cancel: {progress}, files: {[p.name for p in directory.iterdir()]}')
                    print(image, 'canceled with empty directory', flush=True)
                else:
                    if (state is not DownloadState.COMPLETED or progress.get('receivedBytes') != len(receipt)
                            or list(directory.iterdir()) != [directory / 'receipt.bin']):
                        raise ValueError(progress)
                    fd = os.open(directory / 'receipt.bin', os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
                    with os.fdopen(fd, 'rb') as stream:
                        if not stat.S_ISREG(os.fstat(fd).st_mode) or stream.read(len(receipt) + 1) != receipt:
                            raise ValueError('download mismatch')
                    print(image, 'download', hashlib.sha256(receipt).hexdigest(), flush=True)
            source = directory / 'input.bin'
            if image is Image.NATIVE:
                select(client, page, 'receipt.bin', denied=True)
                source.symlink_to('receipt.bin')
                try:
                    select(client, page, source.name, denied=True)
                    print(image, 'symlink refused', flush=True)
                finally:
                    source.unlink()
            with source.open('xb') as stream:
                stream.write(uploads.PAYLOAD)
            if image is Image.NATIVE:
                alias = directory / 'alias.bin'
                alias.hardlink_to(source)
                try:
                    if source.stat().st_nlink != 2:
                        raise ValueError('upload fixture must have two links')
                    select(client, page, source.name, denied=True)
                    print(image, 'hard-linked source refused', flush=True)
                finally:
                    alias.unlink()
                if source.stat().st_nlink != 1:
                    raise ValueError('upload fixture must have one link')
            select(client, page, source.name, denied=False)
            journey.click(client, page, 70, 90)
            route, _, body = posts.get(timeout=10)
            if route != '/upload' or body != uploads.PAYLOAD:
                raise ValueError(f'upload mismatch at {route}, {len(body)} bytes')
            print(image, 'upload', hashlib.sha256(body).hexdigest(), flush=True)
            journey.expect_paths(paths, '/menu', '/receipt', '/receipt', '/upload')
    if not posts.empty() or not paths.empty():
        raise ValueError('unexpected extra requests')


def main() -> None:
    args = arguments(Path(__file__), __doc__)
    binary = args.binary.resolve(strict=True)
    with appliance(binary, args.runtime.resolve(strict=True), args.images.resolve(strict=True)) as root:
        for image in Image:
            native = image is Image.NATIVE
            with guest(binary, root, image, grant_input_bin=native, keep_session=native) as session:
                with closing(journey.capture.Cdp.connect(session.endpoint)) as client:
                    transfer(client, session.files, image)
        with guest(binary, root, Image.NATIVE) as session, closing(journey.capture.Cdp.connect(session.endpoint)) as client:
            if not stat.S_ISREG((session.files / 'input.bin').lstat().st_mode):
                raise ValueError('upload source missing after restart')
            with journey.application('', assets={'/menu': ('text/html', uploads.PAGE)}) as (url, _, _, _):
                with journey.capture.visit(client, url.replace('127.0.0.1', '100.96.0.1')) as page:
                    select(client, page, 'input.bin', denied=True)
        print('paired downloads, uploads and grant expiry passed', flush=True)


if __name__ == '__main__':
    try:
        journey.capture.run_interruptible(main, force_on_second=True)
    except (Empty, OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'reactor_transfer.py: {type(error).__name__}: {error}')
