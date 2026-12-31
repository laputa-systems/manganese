"""Compare input-driven guest frames and run bctl's original Shadowdriver capture.

Set BCTL_FORM to the bctl-proof form example, BCTL_SOURCE to its checkout
and put the pinned xsh executable on PATH.
"""
from contextlib import closing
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


def frames(client: journey.capture.Cdp) -> None:
    html = b"""<!doctype html><link rel=icon href=data:,>
    <style>body{margin:0}div{width:120px;height:96px;background:red}</style>
    <div id=tile onclick="if(event.isTrusted)this.style.background='blue'"></div>"""
    with journey.application('', assets={'/menu': ('text/html', html)}) as (url, _, _, _):
        with journey.capture.visit(client, url.replace('127.0.0.1', '100.96.0.1')) as tab:
            red = journey.screenshot(client, tab)
            journey.click(client, tab, 40, 40)
            blue = journey.screenshot(client, tab)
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
            stages = ('Emulation.setDeviceMetricsOverride', 'navigate', 'Accessibility.getFullAXTree',
                      'evaluate', 'Input.insertText', 'Input.dispatchMouseEvent', 'Page.captureScreenshot',
                      'Browser.getVersion')
            stage = next((name for name in stages if f'Shadowdriver failed during {name}' in result.stderr), None)
            if not stage:
                stage = next((msg for msg in ('missing accessible Name textbox', 'form submission did not complete',
                                               'browser cleanup failed') if msg in result.stderr), 'unknown step')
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
