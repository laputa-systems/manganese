"""Capture independent Hydrogen screenshots or the observed software frame stream."""

import base64
import os
from pathlib import Path
import sys
from urllib.parse import quote

sys.path.insert(0, '/input/renderer-capture')
from live import appliance, browser_process, child_user, Cdp, run_interruptible

output = Path('/proof')


def page_pass(records: list[bytes]) -> bytes:
    paints: dict[bytes, list[bytes]] = {}
    candidates: set[bytes] = set()
    frames: list[bytes] = []
    current: list[bytes] | None = None
    for record in records:
        if record.startswith(b'paint '):
            _, canvas, op = record.split(b' ', 2)
            if op == b'begin\n':
                paints[canvas] = []
            elif op == b'end\n':
                draws = paints.pop(canvas, [])
                if draws and draws[0].startswith(b'rect 0 0 16 16 0 0 64 64 '):
                    candidates.add(b''.join(draws))
            elif canvas in paints:
                paints[canvas].append(op)
        elif record == b'begin\n':
            current = []
        elif record == b'end\n' and current is not None:
            if current and current[0].startswith(b'quad 64 64 '):
                frames.append(b''.join(current).split(b'quad 780 580 ', 1)[0])
            current = None
        elif current is not None:
            current.append(record)
    if not frames:
        raise ValueError('no complete page pass')
    frame = frames[-1]
    if b'tile ' in frame:
        if frame.count(b'tile ') != 1 or len(candidates) != 1:
            raise ValueError('ambiguous tile playback')
        start = frame.index(b'\n', frame.index(b'tile ')) + 1
        frame = frame[:start] + candidates.pop() + b'finish\n' + frame[start:]
    return frame + b'end\n'


def capture() -> None:
    for directory in ('/profile', '/home/browser', '/home/browser/Downloads'):
        Path(directory).mkdir(parents=True, exist_ok=True)
        os.chown(directory, appliance.UID, appliance.GID)
    mode = sys.argv[1]
    if mode not in ('reference', 'observed'):
        raise ValueError(mode)
    command = appliance.argv('/opt/browser/chrome', 'headless')
    with (output / f'{mode}.log').open('w+b') as log, browser_process(
            command, appliance.ENVIRONMENT, log, child_user) as process:
        client = Cdp.connect_when_ready()
        try:
            page = client.page()
            client.send('Emulation.setDeviceMetricsOverride', {
                'width': 16, 'height': 16, 'deviceScaleFactor': 1, 'mobile': False,
            }, session=page)
            client.send('Page.enable', session=page)
            for name in ('clip', 'matrix', 'layers', 'window'):
                html = Path(f'/input/fixtures/{name}.html').read_text()
                start = log.tell()
                client.send('Page.navigate', {'url': 'data:text/html,' + quote(html)}, session=page)
                client.wait_event('Page.loadEventFired', session=page)
                screenshot = client.send('Page.captureScreenshot', session=page)['data']
                if not isinstance(screenshot, str):
                    raise ValueError('expected PNG data')
                png = base64.b64decode(screenshot, validate=True)
                reference = output / f'{name}.png'
                if mode == 'reference':
                    reference.write_bytes(png)
                else:
                    if png != reference.read_bytes():
                        raise ValueError(f'{name}: probe changed screenshot')
                    with (output / 'observed.log').open('rb') as stream:
                        stream.seek(start)
                        records = [line[3:] for line in stream if line.startswith(b'M5 ')]
                    (output / f'{name}.frame').write_bytes(page_pass(records))
                print(mode, name, len(png), flush=True)
            client.send('Browser.close')
            if process.wait(timeout=15):
                raise RuntimeError('browser failed')
        finally:
            client.close()


if __name__ == '__main__':
    run_interruptible(capture)
