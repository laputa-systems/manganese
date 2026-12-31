"""Replay the signed-out Hacker News discussion at item?id=8863 on isolated loopback."""

import argparse
from hashlib import sha256
import os
from pathlib import Path
import sys
import tempfile
import time

from journey import (
    application, capture, click, connected, desktop_session, peer_click, prepare_loopback,
    renderer_pool, text,
)
from right_click import wait_for


ITEM = '/item?id=8863'
RECORDING = {
    ITEM: ('hn.html', 'text/html; charset=utf-8', '669146c874ace80f790e37de954450e949597490c99c6cd37d6783005b3366c5'),
    '/news.css?VkUQE0XTkPoMv1wmNxaO': ('news.css', 'text/css', 'fa01f2b42a4054110da8eb2bee11f5c07388ffc617c6f894af19d965af731755'),
    '/hn.js?VkUQE0XTkPoMv1wmNxaO': ('hn.js', 'text/javascript', 'bc97efaa63fee03505e94d28f4aef65bf7beb1e3459ff204f4cbea7e99a2af68'),
    '/s.gif': ('s.gif', 'image/gif', '2dfe28cbdb83f01c940de6a88ab86200154fd772d568035ac568664e52068363'),
    '/y18.svg': ('y18.svg', 'image/svg+xml', 'e1b6622b6ea15f1f48dfda6e720265cd426981d2a7ae1f9d7ddeb8409897c6ff'),
    '/triangle.svg': ('triangle.svg', 'image/svg+xml', '3e155f895282e786a1a3c540eba727b4f04865eccbdad5dac17b3c2e184a5bd8'),
}
STATE = """(() => {
    const visible = id => document.getElementById(id).getClientRects().length > 0;
    return [document.querySelector('a.togg').textContent, visible('9272'),
            visible('9479'), visible('8917')].join(',');
})()"""


EXPANDED = 'a0b648f3ef52c74776f6f2dbea7d25fce6be5f09a49b74ed39bd914a199aaeb6'
COLLAPSED = '69a8e8d52819fdd9c01a1d35f897f5540b85d94ca8012713cf55c4ed66eb9d17'
LOGO = 'c3e5d9fc56174575ad44f6df1028f8305c82c9ad71d970d844ab8446ab503cc3'


def wait_for_frame(output: Path, expected: str) -> None:
    deadline = time.monotonic() + 4
    while True:
        pixels = (output / 'frame.rgba').read_bytes()
        stride = 800 * 4
        observed = sha256(pixels[100 * stride:584 * stride]).hexdigest()
        logo = sha256(b''.join(pixels[y * stride + 40:y * stride + 120] for y in range(10, 30))).hexdigest()
        if len(pixels) == 600 * stride and observed == expected and logo == LOGO:
            print('Tinyland comments', observed, 'logo', logo, flush=True)
            return
        if time.monotonic() >= deadline:
            raise ValueError(f'Tinyland comments {observed} in {len(pixels)} bytes, expected {expected}, '
                             f'logo {logo}, expected {LOGO}')
        time.sleep(.025)


def exercise(client: capture.Cdp, assets: dict[str, tuple[str, bytes]], desktop: tuple[Path, Path] | None = None) -> None:
    with application('', assets=assets) as (menu, requests, *_), capture.visit(client, menu.removesuffix('/menu') + ITEM) as page:
        wait_for(client, page, "document.querySelector('a[href^=\"login?\"]').textContent", 'login')
        wait_for(client, page, "String(document.querySelectorAll('tr.comtr').length)", '71')
        expanded = '[–],true,true,true'
        wait_for(client, page, STATE, expanded)
        print('signed out, 71 comments', expanded, flush=True)
        if desktop:
            wait_for_frame(desktop[1], EXPANDED)
        for expected, frame in (('[3 more],false,false,true', COLLAPSED), (expanded, EXPANDED)):
            point = text(client, page, """(() => {
                const r = document.querySelector('a.togg').getBoundingClientRect();
                return [r.left + r.width / 2, r.top + r.height / 2].join(',');
            })()""")
            x, y = point.split(',')
            if desktop:
                peer_click(desktop[0], round(float(x)), round(float(y)))
            else:
                click(client, page, float(x), float(y))
            wait_for(client, page, STATE, expected)
            if desktop:
                wait_for_frame(desktop[1], frame)
            print(expected, flush=True)
    paths = {requests.get_nowait()[0] for _ in range(requests.qsize())}
    if paths != RECORDING.keys():
        raise ValueError(f'missing {RECORDING.keys() - paths}, unexpected {paths - RECORDING.keys()}')
    print('all six recorded paths served', flush=True)


def recording(directory: Path) -> dict[str, tuple[str, bytes]]:
    assets: dict[str, tuple[str, bytes]] = {}
    for path, (name, mime, digest) in RECORDING.items():
        body = (directory / name).read_bytes()
        if sha256(body).hexdigest() != digest:
            raise ValueError(f'changed Hacker News recording: {name}')
        assets[path] = (mime, body)
    return assets


def main() -> None:
    parser = capture.Parser(description=__doc__, allow_abbrev=False, formatter_class=argparse.RawDescriptionHelpFormatter,
                            epilog=f"""On Threadripper under agent-admit and cpu-slot (sets CPU_SLOT_COUNT):
  unshare -Urn python3 -B oracle/harness/engine-page/hacker_news.py "$HOME/.local/share/manganese/signed-out/hn-8863" --browser "$BROWSER"

Ctrl-C closes the browser and exits by SIGINT (130 in a shell). A second Ctrl-C forces exit.
Discard partial results and restart from the beginning.

{capture.FOOTER}""")
    revision = sha256(Path(__file__).read_bytes()).hexdigest()[:12]
    parser.add_argument('-v', '--version', action='version', version=f'%(prog)s 1 (source sha256 {revision})'
                        + ('\n' + capture.FOOTER if sys.stdout.isatty() else ''))
    parser.add_argument('recording', type=Path, help='directory containing the six pinned response bodies')
    target = parser.add_mutually_exclusive_group(required=True)
    target.add_argument('--browser', type=Path, help='Manganese with delegated renderer limits')
    target.add_argument('--hydrogen', type=Path, help='frozen Hydrogen r2 launcher with shared limits')
    parser.add_argument('--tinyland', type=Path, help='run the native desktop with compositor input and frame checks')
    if not sys.argv[1:]:
        parser.print_help()
        return
    args = parser.parse_args()
    if args.hydrogen and args.tinyland:
        parser.error('--tinyland requires --browser')
    if not os.getenv('TMPDIR') or not os.getenv('CPU_SLOT_COUNT'):
        parser.error('run under cpu-slot with TMPDIR set to checkout scratch')
    assets = recording(args.recording)
    prepare_loopback()
    if args.hydrogen:
        print('Hydrogen r2', capture.verify_browser(args.hydrogen), flush=True)
        with tempfile.TemporaryDirectory() as profile:
            capture.replay(args.hydrogen, Path(profile), '', ['thread'], lambda client, _: exercise(client, assets))
    elif args.tinyland:
        with renderer_pool.delegated(), desktop_session(args.browser.resolve(strict=True), args.tinyland.resolve(strict=True)) as (client, runtime, output):
            exercise(client, assets, (runtime, output))
    else:
        with renderer_pool.delegated(), connected(args.browser.resolve(strict=True)) as client:
            exercise(client, assets)


if __name__ == '__main__':
    try:
        capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError) as error:
        sys.exit(f'hacker_news.py: {error}')
