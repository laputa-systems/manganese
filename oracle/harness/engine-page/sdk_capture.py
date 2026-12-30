"""Compare the pinned interval deadline before and after the layout change."""

import argparse
from hashlib import sha256
import os
from pathlib import Path
import sys
import tempfile
import time

from journey import application, capture, connected, prepare_loopback, renderer_pool, text
from right_click import wait_for


HEIGHT = "document.querySelector('#deadline-shift').style.height"
STATE = """(() => {
    const s = window.__grabReadinessState;
    return [s.termination, s.terminationReason, s.intervals.size, (s.layoutShifts ?? 0) > 0].join('|');
})()"""


def checked(file: Path, digest: str) -> bytes:
    data = file.read_bytes()
    if sha256(data).hexdigest() != digest:
        raise ValueError(f'changed SDK input {file}')
    return data


def exercise(client: capture.Cdp, menu: str, sdk: Path) -> None:
    scripts = sdk / 'ts/browser/generated'
    start = checked(scripts / 'document_start.js', 'd916f289417a06168ba7e4a32633c2994ea1ccd983dc106f6b940c0897bf4cc8')
    before = checked(scripts / 'pre_capture.js', 'd922bf880700eb8bad1106f89d6bdf46fa529083bc35d9048a5dbc211063361f')
    final = checked(scripts / 'final_readiness.js', 'd6499a8844d0723f7bc4e6bf9eb33158e540f6c57367acfdb91d5e0cf7c2f054')
    for delayed in (False, True):
        with capture.visit(client, menu) as page:
            client.send('Page.addScriptToEvaluateOnNewDocument', {'source': start.decode()}, session=page)
            reply = client.send('Page.navigate', {'url': menu.removesuffix('menu') + 'deadline'}, session=page)
            if reply.get('errorText') or not reply.get('loaderId'):
                raise capture.NavigationError(reply)
            deadline = time.monotonic() + 15
            while True:
                event = client.wait_event('Page.lifecycleEvent', session=page, timeout=deadline - time.monotonic())
                if event.get('loaderId') == reply['loaderId'] and event.get('name') == 'load':
                    break
            for script in (before, final):
                if script is final and delayed:
                    wait_for(client, page, HEIGHT, '2000px')
                result = client.send('Runtime.evaluate', {'expression': script.decode(), 'awaitPromise': True},
                                     session=page, timeout=30)
                if 'exceptionDetails' in result:
                    raise ValueError(f'capture script failed {result}')
            height = text(client, page, HEIGHT)
            state = text(client, page, STATE)
            print(f'delayed={delayed} height={height} readiness={state}', flush=True)
            if height != '2000px' or state != ('deadline|intervals|1|false' if delayed else 'deadline|intervals|1|true'):
                raise ValueError('unexpected interval deadline or shift observation')


def main() -> None:
    parser = capture.Parser(description=__doc__, allow_abbrev=False, formatter_class=argparse.RawDescriptionHelpFormatter,
                            epilog=f"""Run under cpu-slot and agent-admit in a private network namespace.
  unshare -Urn python3 -B oracle/harness/engine-page/sdk_capture.py "$SUITE/source" --browser "$BROWSER"

Ctrl-C closes the browser and stops the run (SIGINT, shell status 130).
A second Ctrl-C forces exit. Rerun from the start.
Exit 1 on mismatch, 2 on invalid arguments.

{capture.FOOTER}""")
    revision = sha256(Path(__file__).read_bytes()).hexdigest()[:12]
    parser.add_argument('-v', '--version', action='version', version=f'%(prog)s 1 (source sha256 {revision})'
                        + ('\n' + capture.FOOTER if sys.stdout.isatty() else ''))
    parser.add_argument('sdk', type=Path, help='staged SDK source at 8b83347f')
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--hydrogen', type=Path, help='verified Hydrogen r2 launcher')
    mode.add_argument('--browser', type=Path, help='static Manganese executable')
    if not sys.argv[1:]:
        parser.print_help()
        return
    args = parser.parse_args()
    if not os.getenv('TMPDIR') or not os.getenv('CPU_SLOT_COUNT'):
        parser.error('run under cpu-slot with TMPDIR set to checkout scratch')
    html = checked(args.sdk / 'tests/fixtures/interval-deadline/index.html',
                   '1436bb635e4563282c194add15048202d53d3319824fba73297814be6b5ce983')
    prepare_loopback()
    with application('', assets={'/deadline': ('text/html', html)}) as (menu, *_):
        if args.hydrogen:
            print('Hydrogen r2', capture.verify_browser(args.hydrogen), flush=True)
            with tempfile.TemporaryDirectory() as profile:
                capture.replay(args.hydrogen, Path(profile), '', ['deadline'], lambda client, _: exercise(client, menu, args.sdk))
        else:
            with renderer_pool.delegated(), connected(args.browser.resolve(strict=True)) as client:
                exercise(client, menu, args.sdk)


if __name__ == '__main__':
    try:
        capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError) as error:
        sys.exit(f'sdk_capture.py: {error}')
