"""Compare input-driven guest frames and run bctl's original Shadowdriver capture.

Set BCTL_FORM to the bctl-proof form example, BCTL_SOURCE to its checkout
and put the pinned xsh executable on PATH.
"""
import base64
from contextlib import closing
from enum import StrEnum
import hashlib
import json
import os
from pathlib import Path
import struct
import subprocess
import sys

from browser_use import site
import journey
from reactor_egress import Guest, arguments, guest
from reactor_rollback import Image, appliance

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'blink-embed'))
from static_renderer import pixels


class Stage(StrEnum):
    METRICS = 'Emulation.setDeviceMetricsOverride'
    NAVIGATE = 'navigate'
    TREE = 'Accessibility.getFullAXTree'
    EVALUATE = 'evaluate'
    TEXT = 'Input.insertText'
    MOUSE = 'Input.dispatchMouseEvent'
    SCREENSHOT = 'Page.captureScreenshot'
    VERSION = 'Browser.getVersion'
    UNKNOWN = 'unknown step'

    @classmethod
    def diagnostic(cls, stderr: str) -> 'Stage':
        return next((step for step in cls if f'Shadowdriver failed during {step}' in stderr), cls.UNKNOWN)


def tile(client: journey.capture.Cdp, tab: str, color: bytes) -> str:
    png = journey.screenshot_png(client, tab)
    actual = pixels(base64.b64encode(png).decode('ascii'), viewport=(800, 600))
    white = b'\xff' * 4
    expected = (color * 120 + white * 680) * 96 + white * (800 * 504)
    if actual != expected:
        raise ValueError(f'800x600 frame differs from the {color.hex()} tile on white')
    return hashlib.sha256(png).hexdigest()


def frames(client: journey.capture.Cdp) -> None:
    html = b"""<!doctype html><link rel=icon href=data:,>
    <style>body{margin:0}div{width:120px;height:96px;background:red}</style>
    <div id=tile onclick="if(event.isTrusted)this.style.background='blue'"></div>"""
    with journey.application('', assets={'/menu': ('text/html', html)}) as (url, _, _, _):
        with journey.capture.visit(client, url.replace('127.0.0.1', '100.96.0.1')) as tab:
            red = tile(client, tab, b'\xff\0\0\xff')
            journey.click(client, tab, 40, 40)
            blue = tile(client, tab, b'\0\0\xff\xff')
            if red == blue or journey.text(client, tab, 'tile.style.background') != 'blue':
                raise ValueError('trusted click did not repaint the tile')
            journey.text(client, tab, """document.body.innerHTML =
                '<section style="width:120px;height:96px;background:blue"></section>'; 'blue'""")
            if journey.screenshot(client, tab) != blue:
                raise ValueError('clicked frame differs from blue reference')
            journey.text(client, tab, "document.querySelector('section').style.background='red'; 'red'")
            if journey.screenshot(client, tab) != red:
                raise ValueError('initial frame differs from red reference')
            print('800x600', red, blue, flush=True)


def workflow(session: Guest, root: Path, source: Path, driver: Path) -> None:
    with closing(journey.capture.Cdp.connect(session.endpoint)) as client:
        product = client.send('Browser.getVersion').get('product')
        frames(client)
    shot = root / (session.name + '.png')
    with site(Path(sys.executable), source / 'tests/interop/fixture.py') as port:
        command = ['xsh', source / 'tests/bench/shadowdriver_workflow.xsh', '--', driver,
                   f'http://100.96.0.1:{port}', shot]
        result = subprocess.run(command, input=session.endpoint + '\n', text=True, capture_output=True, timeout=140)
        if result.returncode:
            stage = Stage.diagnostic(result.stderr)
            raise RuntimeError(f'form workflow exited {result.returncode} at {stage}')
        reply = json.loads(result.stdout)
        with shot.open('rb') as image:
            if image.read(24) != b'\x89PNG\r\n\x1a\n\0\0\0\rIHDR' + struct.pack('>II', 1280, 720):
                raise ValueError('expected a 1280 by 720 PNG')
        if (reply.get('submitted') != 'Ada Lovelace' or reply.get('ax_textbox') is not True
                or not product or reply.get('product') != product or shot.stat().st_size != reply.get('screenshot_bytes')):
            raise ValueError('unexpected form receipt')
        print('1280x720', reply, flush=True)
        shot.unlink()


def main() -> None:
    args = arguments(Path(__file__), __doc__)
    if not os.getenv('BCTL_SOURCE') or not os.getenv('BCTL_FORM'):
        raise ValueError('set BCTL_SOURCE and BCTL_FORM')
    source = Path(os.environ['BCTL_SOURCE']).resolve(strict=True)
    driver = Path(os.environ['BCTL_FORM']).resolve(strict=True)
    binary = args.binary.resolve(strict=True)
    failed = []
    with appliance(binary, args.runtime.resolve(strict=True), args.images.resolve(strict=True)) as root:
        for headed in (False, True):
            for image in Image:
                print(image, 'headed' if headed else 'headless', flush=True)
                with guest(binary, root, image, headed=headed) as session:
                    try:
                        workflow(session, root, source, driver)
                    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
                        failed.append(image)
                        print(error, flush=True)
    if failed:
        raise ValueError(f'{len(failed)} guest capture failures')


if __name__ == '__main__':
    try:
        journey.capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'reactor_capture.py: {error}')
