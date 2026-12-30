"""Check pinned Rust SDK tests in the experimental browser fixtures."""

import argparse
from enum import StrEnum
import hashlib
import os
from pathlib import Path
import subprocess
import sys

WPT = Path(__file__).resolve().parents[1] / 'wpt'
sys.path.insert(0, str(WPT))
import capture
from resources_linux import prepare_loopback

SCRATCH = capture.ROOT / '.work/tmp'


class TestCase(StrEnum):
    def arguments(self) -> tuple[str, ...]:
        return '--nocapture', '--test-threads=1', '--exact', self


class Journey(TestCase):
    PASSIVE = 'crawler_captures_independent_pages_and_releases_them'
    INSTRUMENTED = 'crawler_tracks_requests_across_instrumented_pages'
    OWNERSHIP = 'concurrent_tabs_keep_request_and_fragment_ownership_after_cancellation'
    OVERLAP = 'simultaneously_started_tab_navigations_both_reach_the_server'
    RENDER = 'render::concurrent_render_pool'


def options(description: str, instructions: str, *sources: Path, suite: bool = False) -> capture.Parser:
    build = '--build-suite' if suite else '--build-only'
    example = '--target chromium_tabs "$suite"' if suite else '"$test_bin"'
    parser = capture.Parser(allow_abbrev=False, description=description,
        formatter_class=argparse.RawDescriptionHelpFormatter, epilog=f"""{instructions}
Run on Threadripper inside agent-admit and cpu-slot, which supplies CPU_SLOT_COUNT.
Set TMPDIR to the checkout scratch directory. Use the path printed by run.sh {build}.
  unshare -Urn python3 -B oracle/harness/{Path(sys.argv[0]).resolve().parent.name}/{Path(sys.argv[0]).name} {example}

Ctrl-C interrupts the trial and closes its children before SIGINT exit (130).
Cleanup can delay exit. A second Ctrl-C forces exit. Rerun from the beginning.

{capture.FOOTER}""")
    modules = [Path(__file__), *sources, WPT / 'capture.py', WPT / 'resources_linux.py', WPT / 'ladybird.rev']
    revision = hashlib.sha256(b''.join(path.read_bytes() for path in modules)).hexdigest()[:12]
    parser.add_argument('-v', '--version', action='version',
                        version=f'%(prog)s 1 (source sha256 {revision})' + ('\n' + capture.FOOTER if sys.stdout.isatty() else ''))
    subject = 'suite directory from run.sh --build-suite' if suite else 'test path from run.sh --build-only'
    parser.add_argument('crawler', type=Path, metavar='SUITE' if suite else 'crawler', help=f'absolute {subject}')
    return parser


def parse(parser: capture.Parser) -> argparse.Namespace:
    if not sys.argv[1:]:
        parser.print_help()
        parser.exit()
    args = parser.parse_args()
    crawler = args.crawler.resolve(strict=True)
    if not args.crawler.is_absolute() or not crawler.is_relative_to(SCRATCH / 'shadowdriver-target'):
        parser.error('use the test path from this checkout')
    if not os.getenv('CPU_SLOT_COUNT') or os.getenv('TMPDIR') != str(SCRATCH):
        parser.error(f'run under cpu-slot with TMPDIR={SCRATCH}')
    prepare_loopback()
    args.crawler = crawler
    return args


def verify(run: subprocess.CompletedProcess[str], journey: TestCase) -> None:
    print(run.stdout, flush=True)
    run.check_returncode()
    if 'test result: ok. 1 passed; 0 failed; 0 ignored;' not in run.stdout or f'test {journey} ...' not in run.stdout:
        raise ValueError('expected exactly one passing crawler test')
