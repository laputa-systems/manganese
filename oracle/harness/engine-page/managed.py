"""Run a managed Shadowdriver integration target against the static browser."""
from enum import StrEnum
from pathlib import Path
import os
import subprocess
import sys

import crawler
import journey
import pool
import renderer_pool


class Target(StrEnum):
    TABS = 'chromium_tabs'
    CRAWLER = 'crawler_tabs'
    PERSISTENCE = 'chromium_persistence'
    DETACH = 'shd56_detach'
    CAPTURE = 'capture_contract'


CASES = {Target.TABS: 2, Target.CRAWLER: 1, Target.PERSISTENCE: 4, Target.DETACH: 1, Target.CAPTURE: 15}


def managed(suite: Path, target: Target, pages: Path) -> None:
    root = suite / 'source'
    fixtures = root / 'tests/fixtures'
    chrome = str(suite / 'chrome')
    command = [
        *pool.sandbox(pages), '--setenv', 'SHADOWDRIVER_CHROMIUM_BINARY', chrome,
        '--setenv', 'MANGANESE_TEST_LAUNCH', '1', '--ro-bind', str(pool.EMBEDDED), chrome,
        '--ro-bind', str(suite / target), '/suite', '--ro-bind', str(fixtures), str(fixtures),
        '--tmpfs', str(root / '.work/tmp'), '--remount-ro', '/', '--', '/suite',
        '--ignored', '--nocapture', '--test-threads=1',
    ]
    result = pool.run_client(command, 330)
    print(result.stdout, flush=True)
    renderer_pool.wait_empty(pages)
    if list(pages.glob('page-*')):
        raise ValueError(f'{target} left renderer groups')
    if any(renderer_pool.counters(group / 'memory.events')['max'] for group in (pages, pages.parent)):
        raise ValueError(f'{target} hit a memory limit')
    result.check_returncode()
    if f'test result: ok. {CASES[target]} passed; 0 failed; 0 ignored;' not in result.stdout:
        raise ValueError(f'expected exactly {CASES[target]} passing tests in {target}')


def main() -> None:
    parser = crawler.options(__doc__, 'Use cpu-slot outside a 384 MiB agent-admit leaf. Run one target per leaf.',
                             Path(__file__), Path(pool.__file__), Path(renderer_pool.__file__),
                             Path(journey.__file__), suite=True)
    parser.add_argument('--target', type=Target, choices=Target, required=True, help='pinned Rust integration target')
    args = crawler.parse(parser)
    if not args.crawler.is_dir():
        parser.error('expected the directory from run.sh --build-suite')
    old = os.umask(0o077)
    try:
        with renderer_pool.delegated() as pages:
            managed(args.crawler, args.target, pages)
    finally:
        os.umask(old)


if __name__ == '__main__':
    try:
        journey.capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'managed.py: {error}')
