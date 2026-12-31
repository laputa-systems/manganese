"""Check page selections, paste cancellation and composition through the Tinyland seat."""
import argparse
import hashlib
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
from unittest.mock import patch

from journey import (
    application, capture, desktop_session, peer_click, peer_command, peer_ctrl, peer_key, prepare_loopback,
    presented_png, renderer_pool, screenshot_png, wait_color,
)
from right_click import wait_for


def clipboard(browser: Path, tools: Path) -> None:
    sample = 'pi π, 茶, e\u0301, 🌱'
    html = b"""<!doctype html><meta charset=utf-8><link rel=icon href=data:,>
    <style>body{margin:0;background:#546945}input{display:block;width:70%;height:60px}</style>
    <input id=edit><input id=secret type=password value=private>
    <script>
    window.events=[];
    edit.onpaste=e=>{
      events.push('paste:'+e.isTrusted);
      if (events.length===1) e.preventDefault();
    };
    edit.oninput=e=>events.push('input:'+e.isTrusted);
    </script>"""
    with application('', assets={'/menu': ('text/html', html)}) as (url, _, _, _), \
            desktop_session(browser, tools) as (client, runtime, output), capture.visit(client, url) as page:
        def offer(data: bytes) -> None:
            peer_command(runtime, struct.pack('<BH', 8, len(data)) + data)

        def selection(stage: str, expected: bytes) -> None:
            actual = subprocess.check_output([tools / 'selection', runtime], timeout=6)
            if actual != expected:
                raise ValueError(f'{stage}: expected {len(expected)} selection bytes, got {len(actual)}')
            presented_png(output, screenshot_png(client, page))

        wait_color(output, bytes.fromhex('546945ff'))
        peer_click(runtime, 40, 30)
        wait_for(client, page, 'document.activeElement.id', 'edit')
        offer(sample.encode())
        state = "events.join(',')+'|'+edit.value"
        peer_ctrl(runtime, 47)
        wait_for(client, page, state, 'paste:true|')
        peer_ctrl(runtime, 47)
        wait_for(client, page, state, 'paste:true,paste:true,input:true|' + sample)
        offer(b'not the selection')
        wait_for(client, page, 'String(edit.selectionStart===edit.selectionEnd)', 'true')
        peer_ctrl(runtime, 46)
        peer_ctrl(runtime, 30)
        wait_for(client, page, 'edit.value.slice(edit.selectionStart,edit.selectionEnd)', sample)
        selection('empty copy', b'not the selection')
        peer_ctrl(runtime, 46)
        peer_click(runtime, 40, 90)
        wait_for(client, page, 'document.activeElement.id', 'secret')
        selection('Unicode copy', sample.encode())
        peer_ctrl(runtime, 30)
        wait_for(client, page, "String(secret.selectionEnd-secret.selectionStart)", '7')
        peer_ctrl(runtime, 46)
        peer_click(runtime, 40, 30)
        wait_for(client, page, 'document.activeElement.id', 'edit')
        selection('password copy', sample.encode())
        print('Tinyland preserved the exact Unicode selection across cancelled paste and protected copy', flush=True)


def composition(browser: Path, tools: Path) -> None:
    html = b"""<!doctype html><link rel=icon href=data:,>
    <style>body{margin:0;background:#546945}input{width:70%;height:60px}</style>
    <input id=edit><script>
    window.values=[];
    edit.oninput=e=>values.push(e.isTrusted+':'+edit.value);
    </script>"""
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory) / 'xkb'
        shutil.copytree(os.environ['TINYLAND_XKB_ROOT'], root)
        symbols = root / 'symbols/us'
        original = symbols.read_text()
        if 'apostrophe,' not in original:
            raise ValueError('missing US apostrophe in pinned seat data')
        symbols.write_text(original.replace('apostrophe,', 'dead_acute,', 1))
        with patch.dict(os.environ, TINYLAND_XKB_ROOT=str(root)), \
                application('', assets={'/menu': ('text/html', html)}) as (url, _, _, _), \
                desktop_session(browser, tools) as (client, runtime, output), capture.visit(client, url) as page:
            wait_color(output, bytes.fromhex('546945ff'))
            peer_click(runtime, 40, 30)
            wait_for(client, page, 'document.activeElement.id', 'edit')
            state = "values.join(',')+'|'+edit.value"
            peer_key(runtime, 40)
            peer_key(runtime, 18)
            wait_for(client, page, state, 'true:é|é')
            peer_key(runtime, 40)
            peer_key(runtime, 16)
            peer_key(runtime, 48)
            wait_for(client, page, state, 'true:é,true:éb|éb')
            presented_png(output, screenshot_png(client, page))
            print('Tinyland dead acute committed once, cancelled on q and accepted b', flush=True)


def main() -> None:
    parser = capture.Parser(description=__doc__, allow_abbrev=False, formatter_class=argparse.RawDescriptionHelpFormatter,
                            epilog=f"""On Threadripper, set TMPDIR to checkout scratch and TINYLAND_XKB_ROOT to the pinned keyboard data.
Run under cpu-slot, agent-admit (384 MiB, 128 pids) and unshare -Urn.
Example: %(prog)s --browser ./manganese --tinyland ./tools
Ctrl-C discards the run. Repeat with a fresh profile.

{capture.FOOTER}""")
    digest = hashlib.sha256(Path(__file__).read_bytes()).hexdigest()[:12]
    parser.add_argument('-v', '--version', action='version', version=f'%(prog)s 1 (source sha256 {digest})')
    parser.add_argument('--browser', type=Path, required=True, help='static browser executable')
    parser.add_argument('--tinyland', type=Path, required=True, help='directory containing Tinyland and its peers')
    if not sys.argv[1:]:
        parser.print_help()
        return
    args = parser.parse_args()
    if not os.getenv('TMPDIR') or not os.getenv('CPU_SLOT_COUNT'):
        parser.error('run with checkout scratch under cpu-slot')
    if not os.getenv('TINYLAND_XKB_ROOT'):
        parser.error('set TINYLAND_XKB_ROOT to the pinned seat data')
    for path in (args.browser, args.tinyland / 'tinyland', args.tinyland / 'remote-host', args.tinyland / 'selection'):
        if not path.is_file() or not os.access(path, os.X_OK):
            parser.error(f'expected executable: {path}')
    prepare_loopback()
    with renderer_pool.delegated():
        clipboard(args.browser.resolve(), args.tinyland.resolve())
        composition(args.browser.resolve(), args.tinyland.resolve())


if __name__ == '__main__':
    try:
        capture.run_interruptible(main, force_on_second=True)
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f'desktop_text.py: {error}')
