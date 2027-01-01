"""Check the installed extension action on two restored Tinyland tabs without remote debugging."""

import argparse
import hashlib
from pathlib import Path
from queue import Empty
import sys
import tempfile
import time

from journey import (
    application, capture, expect_paths, peer_address, peer_click, peer_ctrl, peer_key, prepare_loopback,
    quit_window, renderer_pool, wait_color, window_process,
)
from settings import install_current


# The complete 800 × 600 RGBA popup for a5b5f69e with Allow Right-Click showing "Not active".
POPUP = '0b2df51ce9b627065fdf55a964ca5f358515b9ddeba5741b578e86f7e40ff302'
FIRST = '36547b'
SECOND = '635728'
BLOCKED = '864476'
ALLOWED = '07745f'


def page(color: str) -> tuple[str, bytes]:
    html = f"""<!doctype html><title>Orders</title><link rel=icon href=data:,>
        <style>html{{background:#{color}}}body{{margin:0}}button{{width:220px;height:90px}}</style>
        <button id=order style="user-select:none">Check selection</button>
        <script>
        let keys = 0;
        const paint = color => document.documentElement.style.background = '#' + color;
        window.onkeydown = input => {{
            if (input.isTrusted && input.key === 'x') paint(++keys === 1 ? 'aa720e' : 'f40000');
        }};
        order.oncontextmenu = event => event.preventDefault();
        order.onclick = input => {{
            if (!input.isTrusted || keys !== 1 || typeof window.pointers !== 'undefined') return;
            keys = 0;
            const cancelled = !order.dispatchEvent(new MouseEvent('contextmenu', {{bubbles:true, cancelable:true}}));
            if (cancelled && order.style.userSelect === 'none') paint('{BLOCKED}');
            if (!cancelled && order.style.userSelect === 'initial') paint('{ALLOWED}');
        }};
        </script>"""
    return 'text/html', html.encode()


def show_popup(runtime: Path, output: Path) -> None:
    peer_ctrl(runtime, 18, shift=True)
    end = time.monotonic() + 8
    while True:
        digest = hashlib.sha256((output / 'frame.rgba').read_bytes()).hexdigest()
        if digest == POPUP:
            return
        if time.monotonic() >= end:
            raise ValueError(f'expected the installed popup, received frame {digest}')
        time.sleep(.025)


def probe(runtime: Path, output: Path, expected: str) -> None:
    peer_key(runtime, 45)
    wait_color(output, bytes.fromhex('aa720eff'))
    peer_click(runtime, 60, 31)
    wait_color(output, bytes.fromhex(expected + 'ff'))


def exercise(browser: Path, tools: Path, root: Path, profile: Path) -> None:
    options = f'--load-extension={root}', f'--user-data-dir={profile}', '--restore-last-session'
    with application('', assets={'/menu': page(FIRST), '/other': page(SECOND)}) as (url, requests, _, _):
        for restart in (False, True):
            with window_process(browser, tools, *options) as (process, fd, runtime, output):
                if restart:
                    expect_paths(requests, '/menu', '/other')
                else:
                    for path, color in [('/menu', FIRST), ('/other', SECOND)]:
                        if path == '/other':
                            peer_ctrl(runtime, 20)
                        wait_color(output, bytes.fromhex('ffffffff'))
                        deadline = time.monotonic() + 3
                        # A blank frame can precede the tab's readiness for key events.
                        while not (output / 'frame.rgba').read_bytes().startswith(bytes.fromhex('1f2f41ff')):
                            if time.monotonic() >= deadline:
                                raise ValueError(f'missing address field before {path}')
                            peer_ctrl(runtime, 38)
                            time.sleep(.05)
                        peer_address(runtime, url.removesuffix('/menu') + path)
                        peer_key(runtime, 28)
                        expect_paths(requests, path)
                        wait_color(output, bytes.fromhex(color + 'ff'))
                wait_color(output, bytes.fromhex(SECOND + 'ff'))
                if restart:
                    peer_ctrl(runtime, 15)
                    wait_color(output, bytes.fromhex(FIRST + 'ff'))
                probe(runtime, output, BLOCKED)
                show_popup(runtime, output)
                peer_key(runtime, 45)
                peer_key(runtime, 1)
                wait_color(output, bytes.fromhex(BLOCKED + 'ff'))
                probe(runtime, output, BLOCKED)
                print('popup took focus, Escape returned to the unchanged page', flush=True)

                show_popup(runtime, output)
                peer_click(runtime, 400, 124)
                wait_color(output, bytes.fromhex(BLOCKED + 'ff'))
                probe(runtime, output, ALLOWED)
                peer_ctrl(runtime, 15)
                wait_color(output, bytes.fromhex((SECOND if restart else FIRST) + 'ff'))
                probe(runtime, output, BLOCKED)
                peer_ctrl(runtime, 15)
                wait_color(output, bytes.fromhex(ALLOWED + 'ff'))
                probe(runtime, output, ALLOWED)
                quit_window(process, fd, runtime)
                if not requests.empty():
                    raise ValueError('unexpected request during the standalone action')
                print('only the', 'first restored' if restart else 'second', 'tab changed without a debugger', flush=True)


def main() -> None:
    parser = capture.Parser(description=__doc__, allow_abbrev=False, formatter_class=argparse.RawDescriptionHelpFormatter,
                            epilog=f"""Example
  unshare -Urn python3 -B oracle/harness/engine-page/desktop_extension.py \\
      --browser "$BROWSER" --suite "$SUITE" --tinyland "$TOOLS"

Use the private loopback harness and a checkout TMPDIR. Ctrl-C closes
the window and exits by SIGINT (130 in a shell). A second Ctrl-C forces
exit. Rerun from the beginning with a fresh temporary profile.

{capture.FOOTER}""")
    revision = hashlib.sha256(Path(__file__).read_bytes()).hexdigest()[:12]
    parser.add_argument('-v', '--version', action='version', version=f'%(prog)s 1 (source sha256 {revision})'
                        + ('\n' + capture.FOOTER if sys.stdout.isatty() else ''))
    parser.add_argument('--browser', type=Path, required=True, help='native static Manganese executable')
    parser.add_argument('--suite', type=Path, required=True, help='unmodified extensions a5b5f69e distribution')
    parser.add_argument('--tinyland', type=Path, required=True, help='directory containing tinyland and remote-host')
    if not sys.argv[1:]:
        parser.print_help()
        return
    args = parser.parse_args()
    prepare_loopback()
    with renderer_pool.delegated(), tempfile.TemporaryDirectory() as directory:
        base = Path(directory).resolve()
        root = base / 'installed'
        install_current(args.suite.resolve(strict=True), root)
        exercise(args.browser.resolve(strict=True), args.tinyland.resolve(strict=True), root, base / 'profile')


if __name__ == '__main__':
    try:
        capture.run_interruptible(main, force_on_second=True)
    except Empty:
        sys.exit('desktop_extension.py: missing request for a tab on the local server')
    except (OSError, RuntimeError, ValueError) as error:
        sys.exit(f'desktop_extension.py: {error}')
