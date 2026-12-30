"""Verify frame and worker sessions with the pinned Rust SDK."""

import argparse
import hashlib
import os
from pathlib import Path
import subprocess
import sys

import crawler
import pool
from journey import application, capture, native_endpoint, native_process, renderer_pool


class Target(crawler.TestCase):
    ROUTING = 'crawler::targets::evaluate_and_detach'


def main() -> None:
    parser = capture.Parser(description=__doc__, allow_abbrev=False, formatter_class=argparse.RawDescriptionHelpFormatter,
                            epilog=f"""Use an isolated 384 MiB group under agent-admit and cpu-slot.
Set TMPDIR to the checkout scratch directory. Run with the absolute suite path.
  unshare -Urn python3 -B oracle/harness/engine-page/sdk_targets.py "$SUITE" --browser "$BROWSER"

Ctrl-C stops the browser and client and exits with status 130.
A second Ctrl-C forces exit. Rerun from the beginning.
Exit 1 on mismatch, 2 on invalid arguments.

{capture.FOOTER}""")
    revision = hashlib.sha256(Path(__file__).read_bytes()).hexdigest()[:12]
    parser.add_argument('-v', '--version', action='version', version=f'%(prog)s 1 (source sha256 {revision})'
                        + ('\n' + capture.FOOTER if sys.stdout.isatty() else ''))
    parser.add_argument('crawler', type=Path, metavar='SUITE', help='directory from run.sh --build-suite')
    parser.add_argument('--browser', type=Path, required=True, help='static Manganese executable')
    args = crawler.parse(parser)
    root = args.crawler / 'source/tests/fixtures/frame-routing'
    assets = {'/' + name: (mime, (root / name).read_bytes()) for name, mime in
              [('index.html', 'text/html'), ('child.html', 'text/html'), ('worker.js', 'application/javascript')]}
    browser = args.browser.resolve(strict=True)
    with renderer_pool.delegated() as pages, application('', assets=assets) as (menu, *_), native_process(
        browser, '--remote-debugging-address=127.0.0.1', '--remote-debugging-port=0',
    ) as (process, fd):
        endpoint = native_endpoint(browser, process, fd)
        env = dict(os.environ, TARGET_ORIGIN=menu.removesuffix('/menu'), TARGET_ENDPOINT=endpoint)
        case = Target.ROUTING
        command = [str(args.crawler / 'targets'), '--ignored', *case.arguments()]
        crawler.verify(pool.run_client(command, 45, env=env), case)
        if process.wait(timeout=8):
            raise RuntimeError('browser shutdown failed')
        renderer_pool.wait_empty(pages)
        if list(pages.glob('page-*')) or any(renderer_pool.counters(group / 'memory.events')['max']
                                              for group in (pages, pages.parent)):
            raise ValueError('renderer group leak or memory limit event')


if __name__ == '__main__':
    try:
        capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'sdk_targets.py: {error}')
