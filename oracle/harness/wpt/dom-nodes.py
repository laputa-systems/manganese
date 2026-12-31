"""Compare processing instructions, form moves and preferred styles with the pinned engines."""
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
        ('radio-style', """(() => {
            const style = document.head.appendChild(document.createElement('style'));
            style.textContent = 'input { opacity: 1 } input:indeterminate { opacity: 0.5 }';
            const a = document.createElement('input');
            a.type = 'radio';
            a.name = 'group';
            const b = a.cloneNode();
            document.body.append(a, b);
            const read = () => [a.matches(':indeterminate'), getComputedStyle(a).opacity].join(',');
            const log = [read()];
            b.checked = true;
            log.push(read());
            b.name = 'other';
            log.push(read());
            b.name = 'group';
            log.push(read());
            b.checked = false;
            return [...log, read()].join('|');
        })()""", 'true,0.5|false,1|true,0.5|false,1|true,0.5'),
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
        ('radio-move', """(() => {
            const host = document.body.appendChild(document.createElement('div'));
            const shadow = host.attachShadow({mode:'open'});
            const a = document.createElement('input');
            a.type = 'radio';
            a.name = 'group';
            const b = a.cloneNode();
            document.body.append(a, b);
            b.checked = true;
            const read = () => [a.matches(':indeterminate'), b.matches(':indeterminate')].join(',');
            const before = read();
            shadow.moveBefore(b, null);
            const moved = read();
            document.body.moveBefore(b, a);
            return [before, moved, read()].join('|');
        })()""", 'false,false|true,false|false,false'),
        ('option-move', """(() => {
            const select = document.body.appendChild(document.createElement('select'));
            select.innerHTML = '<option selected>A<option>C';
            const [a, c] = select.options;
            document.body.moveBefore(a, null);
            const outside = [a.selected, c.selected];
            select.moveBefore(a, c);
            return [outside, [a.selected, c.selected], select.value].join('|');
        })()""", 'true,true|true,false|A'),
    ]
    with local.workspace() as root:
        pages = root / 'pages'
        pages.mkdir()
        fixtures = [
            dict(name=name, markup='', read=expression, expected=value, required=True)
            for name, expression, value in cases
        ]
        fixtures.append(dict(name='default-style', required=True, expected='block|none',
            markup='<link rel="alternate stylesheet" title="second" href="data:text/css,body{display:none}">',
            read="""(() => {
            const meta = document.createElement('meta');
            meta.httpEquiv = 'default-style';
            meta.content = 'second';
            const before = getComputedStyle(document.body).display;
            document.head.append(meta);
            return [before, getComputedStyle(document.body).display].join('|');
        })()"""))
        expected, required = local.write_pages(pages, fixtures)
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
