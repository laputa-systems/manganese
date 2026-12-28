"""Run a managed Shadowdriver integration target against the static browser."""
from enum import StrEnum
from pathlib import Path
import json
import os
import subprocess
import sys

import closure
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
    CONSUMER = 'consumer'


CASES = {Target.TABS: 2, Target.CRAWLER: 1, Target.PERSISTENCE: 4, Target.DETACH: 1, Target.CAPTURE: 15, Target.CONSUMER: 3}


def verify(result: subprocess.CompletedProcess[str], target: Target) -> None:
    result.check_returncode()
    lines = result.stdout.splitlines()
    if not lines:
        raise ValueError(f'{target} returned no test report')
    report = json.loads(lines[-1])
    expected = {'type': 'suite', 'event': 'ok', 'passed': CASES[target], 'failed': 0, 'ignored': 0, 'measured': 0}
    if not isinstance(report, dict) or any(
        type(report.get(key)) is not type(value) or report[key] != value for key, value in expected.items()
    ):
        raise ValueError(f'expected exactly {CASES[target]} passing tests in {target}, got {report!r}')


def managed(suite: Path, target: Target, pages: Path, browser: Path) -> None:
    root = suite / 'source'
    fixtures = root / 'tests/fixtures'
    chrome = str(suite / 'chrome')
    # The Rust SDK uses ps to find live profile owners when the PID file is absent.
    ps = Path('/bin/ps')
    command = [*pool.sandbox(pages), '--setenv', 'PATH', str(ps.parent)]
    if target is Target.CONSUMER:
        command.extend(['--setenv', 'MANGANESE_TEST_RENDERERS', str(pages)])
    for path in sorted({ps} | closure.libraries_for(ps)):
        command.extend(['--ro-bind', str(path), str(path)])
    command += [
        '--setenv', 'SHADOWDRIVER_CHROMIUM_BINARY', chrome,
        '--setenv', 'MANGANESE_TEST_LAUNCH', '1', '--ro-bind', str(browser), chrome,
        '--ro-bind', str(suite / target), '/suite', '--ro-bind', str(fixtures), str(fixtures),
        '--tmpfs', str(root / '.work/tmp'), '--remount-ro', '/', '--', '/suite',
        '--ignored', '--test-threads=1', '-Z', 'unstable-options', '--format', 'json',
    ]
    result = pool.run_client(command, 330)
    print(result.stdout, end='', flush=True)
    if result.returncode:
        print(f'{target} failed with status {result.returncode}', file=sys.stderr, flush=True)
    renderer_pool.wait_empty(pages)
    if list(pages.glob('page-*')):
        raise ValueError(f'{target} left renderer groups')
    if any(renderer_pool.counters(group / 'memory.events')['max'] for group in (pages, pages.parent)):
        raise ValueError(f'{target} hit a memory limit')
    verify(result, target)


def main() -> None:
    parser = crawler.options(__doc__, 'Use cpu-slot outside a 384 MiB agent-admit leaf. Run one target per leaf.',
                             Path(__file__), Path(pool.__file__), Path(renderer_pool.__file__),
                             Path(journey.__file__), Path(closure.__file__), suite=True)
    parser.add_argument('--browser', type=Path, action='append', metavar='FILE',
                        help='static browser under test (default: the combined engine-page build)')
    parser.add_argument('--target', type=Target, choices=Target, required=True, help='pinned Rust integration target')
    args = crawler.parse(parser)
    if not args.crawler.is_dir():
        parser.error('expected the directory from run.sh --build-suite')
    if args.browser and len(args.browser) != 1:
        parser.error('supply --browser at most once')
    browser = (args.browser[0] if args.browser else pool.EMBEDDED).resolve()
    if not browser.is_file() or not os.access(browser, os.X_OK):
        parser.error(f'expected an executable browser at {browser}')
    print(f'Running {args.target} against {browser}', file=sys.stderr, flush=True)
    old = os.umask(0o077)
    try:
        with renderer_pool.delegated() as pages:
            managed(args.crawler, args.target, pages, browser)
    finally:
        os.umask(old)


if __name__ == '__main__':
    try:
        journey.capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'managed.py: {error}')
