"""Verify the Rust SDK's binary transfers before and after reconnect."""

from pathlib import Path
from queue import Empty, SimpleQueue
import subprocess
import sys
from threading import Lock

import crawler
import pool
import renderer_pool
import uploads
from journey import application, capture


class Transfer(crawler.TestCase):
    RECONNECT = 'transfer::reconnect_and_transfer'


Post = tuple[str, dict[str, str], bytes]


class Uploads(SimpleQueue[Post]):
    def __init__(self) -> None:
        super().__init__()
        self.lock = Lock()
        self.overflow = False

    def put(self, item: Post, block: bool = True, timeout: float | None = None) -> None:
        with self.lock:
            if self.qsize() >= 2:
                self.overflow = True
                return
            super().put(item)


def main() -> None:
    parser = crawler.options(__doc__, 'Use a private 384 MiB agent-admit leaf and the --build-only binary.',
                             Path(__file__), Path(pool.__file__), Path(uploads.__file__))
    parser.add_argument('--browser', type=Path, default=pool.CRABC, help='static browser executable (default: Crabc replay)')
    args = crawler.parse(parser)
    posts = Uploads()
    assets = {'/menu': ('text/html', uploads.PAGE), '/file': ('application/octet-stream', bytes(range(256)))}
    disposition = {'/file': 'attachment; filename="receipt.bin"'}
    with renderer_pool.delegated() as pages, application(
        '', assets=assets, posts=posts, dispositions=disposition,
    ) as (url, requests, *_):
        case = Transfer.RECONNECT
        command = [*pool.sandbox(pages), '--setenv', 'MANGANESE', '/manganese',
                   '--setenv', 'MANGANESE_TEST_PROFILE', '/tmp/profile',
                   '--setenv', 'MANGANESE_FILE_INPUT', '/tmp/input.bin', '--setenv', 'TRANSFER_URL', url,
                   '--tmpfs', '/home/browser/Downloads',
                   '--ro-bind', str(args.browser.resolve(strict=True)), '/manganese',
                   '--ro-bind', str(args.crawler), '/crawler', '--remount-ro', '/', '--',
                   '/crawler', '--ignored', *case.arguments()]
        crawler.verify(pool.run_client(command, 90), case)
        renderer_pool.wait_empty(pages)
        if list(pages.glob('page-*')) or any(renderer_pool.counters(group / 'memory.events')['max']
                                              for group in (pages, pages.parent)):
            raise ValueError('renderer group leak or memory limit event')
        for _ in range(2):
            try:
                path, headers, body = posts.get_nowait()
            except Empty as error:
                raise ValueError('missing SDK upload') from error
            if path != '/upload' or headers.get('content-type') != 'application/octet-stream' or body != uploads.PAYLOAD:
                raise ValueError(f'unexpected upload to {path} with {len(body)} bytes')
        paths = [requests.get_nowait()[0] for _ in range(requests.qsize())]
        if posts.overflow or not posts.empty() or paths != ['/menu', '/upload', '/file', '/file', '/menu', '/upload', '/file']:
            raise ValueError(f'unexpected requests {paths}')
        print('Two exact uploads and downloads, occupied destination preserved, no residual page groups.')


if __name__ == '__main__':
    try:
        capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'sdk_transfer.py: {error}')
