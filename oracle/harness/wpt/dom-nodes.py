"""Compare processing instruction attributes with the pinned engines."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys

import capture
import local
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'engine-page'))
import renderer_pool


def compare(browser: Path | None, source: Path | None) -> None:
    local.prepare_loopback()
    cases = [
        ('interface', "typeof ProcessingInstruction.prototype.getAttribute", 'function'),
        ('parse', """(() => {
            const pi = document.createProcessingInstruction('t', "A='&amp;' a='&#x1F331;'");
            return [pi.getAttributeNames(), pi.getAttribute('A'), pi.getAttribute('a')].join('|');
        })()""", 'A,a|&|🌱'),
        ('duplicate', """(() => {
            const pi = document.createProcessingInstruction('t', 'a="a" a="b"');
            return pi.hasAttributes();
        })()""", 'false'),
        ('mutate', """(() => {
            const pi = document.createProcessingInstruction('t', "a='x'");
            const observer = new MutationObserver(() => {});
            observer.observe(pi, {characterData:true});
            pi.toggleAttribute('a', true);
            const before = pi.data;
            pi.setAttribute('a', '<&>');
            const clone = pi.cloneNode();
            pi.data = 'a="next"';
            return [before, clone.data, pi.getAttribute('a'), observer.takeRecords().length].join('|');
        })()""", """a='x'|a="&lt;&amp;&gt;"|next|2"""),
    ]
    with local.workspace() as root:
        pages = root / 'pages'
        pages.mkdir()
        expected, required = local.write_pages(pages, [
            dict(name=name, markup='', read=expression, expected=value, required=True)
            for name, expression, value in cases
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


def main() -> None:
    parser = capture.Parser(description=__doc__, allow_abbrev=False, formatter_class=argparse.RawDescriptionHelpFormatter,
                            epilog=f"""On Threadripper, set TMPDIR to checkout scratch. Use a private loopback namespace.
Run under agent-admit and cpu-slot. Use 3 GiB for the references:
  %(prog)s --ladybird ./ladybird
Use 384 MiB with 128 pids and delegated memory for Manganese:
  %(prog)s --browser ./manganese
Exit 1 on failure or 2 for invalid arguments. Ctrl-C requests cleanup (130).
A second Ctrl-C forces exit. Rerun with fresh profiles.

{capture.FOOTER}""")
    files = [Path(__file__), Path(capture.__file__), Path(local.__file__), Path(renderer_pool.__file__)]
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
    compare(args.browser and args.browser.resolve(strict=True), args.ladybird and args.ladybird.resolve(strict=True))


if __name__ == '__main__':
    try:
        capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'dom-nodes.py: {error}')
