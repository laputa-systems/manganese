"""Run reduced DOM comparisons on the frozen reference and the candidate browsers."""
import argparse
from collections.abc import Callable
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
from typing import NamedTuple

import capture
import local
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'engine-page'))
import renderer_pool


class Case(NamedTuple):
    name: str
    read: str
    expected: str
    markup: str = ''


def compare(browser: Path | None, source: Path | None, cases: list[Case], prepare: Callable[[Path], None] | None) -> None:
    local.prepare_loopback()
    with local.workspace() as root:
        pages = root / 'pages'
        pages.mkdir()
        if prepare:
            prepare(pages)
        expected, required = local.write_pages(pages, [
            dict(name=case.name, markup=case.markup, read=case.read, expected=case.expected, required=True)
            for case in cases
        ])
        names = sorted(expected)
        if browser:
            print('Manganese', local.digest(browser))
            with renderer_pool.delegated(), capture.serve(pages) as origin:
                current = local.repeated('Manganese', local.native(browser, origin, names), local.native(browser, origin, names))
            local.report(expected, required, dict(manganese=current))
            return
        assert source
        hydrogen = local.hydrogen()
        direct = local.ladybird(source, root, pages, names)
        with capture.serve(pages) as origin:
            reference = local.repeated('Hydrogen', *[
                capture.replay(hydrogen, root / run, origin, names, local.read) for run in ('one', 'two')
            ])
        for name in names:
            print(json.dumps(dict(case=name, expected=expected[name], hydrogen=reference[name], ladybird=direct[name])))


def main(description: str, cases: list[Case], prepare: Callable[[Path], None] | None) -> None:
    parser = capture.Parser(description=description, allow_abbrev=False, formatter_class=argparse.RawDescriptionHelpFormatter,
                            epilog=f"""On Threadripper, set TMPDIR to checkout scratch. Use a private loopback namespace.
Run under agent-admit and cpu-slot. Use 3 GiB for the references:
  %(prog)s --ladybird ./ladybird
Use 384 MiB with 128 pids and delegated memory for Manganese:
  %(prog)s --browser ./manganese
Exit 1 on failure or 2 for invalid arguments. Ctrl-C requests cleanup (130).
A second Ctrl-C forces exit. Rerun with fresh profiles.

{capture.FOOTER}""")
    files = [Path(sys.argv[0]), Path(__file__), Path(capture.__file__), Path(local.__file__), Path(renderer_pool.__file__)]
    digest = hashlib.sha256(b''.join(path.read_bytes() for path in files)).hexdigest()[:12]
    version = f'%(prog)s 1 (source sha256 {digest})'
    parser.add_argument('-v', '--version', action='version',
                        version=version + ('\n' + capture.FOOTER if sys.stdout.isatty() else ''))
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--browser', type=Path, help='static browser executable')
    mode.add_argument('--ladybird', type=Path, help='pinned test-web source and build for comparison with Hydrogen')
    if not sys.argv[1:]:
        parser.print_help()
        return
    args = parser.parse_args()
    if not os.getenv('TMPDIR') or not os.getenv('CPU_SLOT_COUNT'):
        parser.error('set TMPDIR to checkout scratch and run under cpu-slot')
    compare(args.browser and args.browser.resolve(strict=True), args.ladybird and args.ladybird.resolve(strict=True), cases, prepare)


def run(description: str, cases: list[Case], *, prepare: Callable[[Path], None] | None = None) -> None:
    try:
        capture.run_interruptible(lambda: main(description, cases, prepare), force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'{Path(sys.argv[0]).name}: {error}')
