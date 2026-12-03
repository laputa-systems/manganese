"""Capture a page's layer command log and Skia replay PNG from pinned Chromium."""

import argparse
import base64
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
from urllib.parse import quote

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
from cdp import Cdp
from witness_signals import run_interruptible


def write_atomic(path: Path, data: bytes) -> None:
    descriptor, name = tempfile.mkstemp(prefix=f'.{path.name}.', dir=path.parent)
    try:
        with os.fdopen(descriptor, 'wb') as output:
            output.write(data)
        os.replace(name, path)
    finally:
        Path(name).unlink(missing_ok=True)


def finish_display_items(client: Cdp, page: str, output: Path) -> None:
    client.send('Tracing.end')
    handle = client.wait_event('Tracing.tracingComplete', timeout=20)['stream']
    chunks = []
    total = 0
    try:
        while True:
            part = client.send('IO.read', {'handle': handle, 'size': 1024 * 1024})
            chunk = base64.b64decode(part['data'], validate=True) if part.get('base64Encoded') else part['data'].encode()
            total += len(chunk)
            if total > 64 * 1024 * 1024:
                raise ValueError('trace exceeds 64 MiB')
            chunks.append(chunk)
            if part.get('eof'):
                break
    finally:
        client.send('IO.close', {'handle': handle})
    trace = json.loads(b''.join(chunks))
    selected = None
    for event in trace.get('traceEvents', []):
        if event.get('name') != 'cc::DisplayItemList:snapshot':
            continue
        snapshot = event.get('args', {}).get('snapshot', {}).get('params', {})
        if snapshot.get('layer_rect') == [0, 0, 16, 16] and snapshot.get('items'):
            selected = snapshot
            break
    if selected is None:
        raise RuntimeError('no 16x16 renderer display list in trace')
    for item in selected['items']:
        if 'skp64' not in item:
            continue
        snapshot = client.send('LayerTree.loadSnapshot', {'tiles': [{'x': 0, 'y': 0, 'picture': item['skp64']}]}, session=page)['snapshotId']
        try:
            item['commands'] = client.send('LayerTree.snapshotCommandLog', {'snapshotId': snapshot}, session=page)['commandLog']
        finally:
            client.send('LayerTree.releaseSnapshot', {'snapshotId': snapshot}, session=page)
    write_atomic(output, (json.dumps(selected, separators=(',', ':')) + '\n').encode())


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog='Example: python3 -B oracle/harness/raster-2d/capture.py --browser /path/chrome --page oracle/harness/raster-2d/fixtures/clip.html --output .work/tmp/clip --scratch /path/.work/tmp. Ctrl-C stops the browser and discards temporary files.')
    parser.add_argument('--browser', required=True, type=Path, help='pinned Chromium executable')
    parser.add_argument('--page', required=True, type=Path, help='HTML page to capture')
    parser.add_argument('--output', required=True, type=Path, help='output prefix for .json and .png')
    parser.add_argument('--scratch', required=True, type=Path, help='short absolute scratch directory')
    parser.add_argument('--display-items', type=Path, help='also capture renderer display items and their per-item SkPictures')
    args = parser.parse_args()
    if not args.scratch.is_absolute():
        parser.error('--scratch must be an absolute path')
    with tempfile.TemporaryDirectory(prefix='raster-reference-', dir=args.scratch) as directory:
        profile = Path(directory)
        env = {**os.environ, 'TMPDIR': str(args.scratch), 'LD_LIBRARY_PATH': str(args.browser.parent / 'lib')}
        command = [str(args.browser), '--headless', '--no-sandbox', '--disable-gpu', '--no-proxy-server',
                   '--remote-debugging-port=0', f'--user-data-dir={profile}', 'about:blank']
        process = subprocess.Popen(command, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
        try:
            active = profile / 'DevToolsActivePort'
            deadline = time.monotonic() + 30
            while not active.exists():
                if process.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError('browser did not start')
                time.sleep(.05)
            port, path = active.read_text().splitlines()[:2]
            client = Cdp(f'ws://127.0.0.1:{port}{path}')
            try:
                page = client.page()
                client.send('Emulation.setDeviceMetricsOverride', {'width': 16, 'height': 16, 'deviceScaleFactor': 1, 'mobile': False}, session=page)
                client.send('Page.enable', session=page)
                if args.display_items is not None:
                    client.send('Tracing.start', {'transferMode': 'ReturnAsStream', 'traceConfig': {
                        'includedCategories': ['disabled-by-default-cc.debug.display_items'], 'excludedCategories': ['*']}})
                client.send('Page.navigate', {'url': 'data:text/html,' + quote(args.page.read_text())}, session=page)
                client.wait_event('Page.loadEventFired', session=page)
                client.send('LayerTree.enable', session=page)
                client.send('Page.captureScreenshot', session=page)
                deadline = time.monotonic() + 15
                while True:
                    event = client.wait_event('LayerTree.layerTreeDidChange', session=page, timeout=max(.01, deadline - time.monotonic()))
                    layers = [layer for layer in event.get('layers', []) if layer.get('drawsContent') and layer.get('width') == 16 and layer.get('height') == 16]
                    if layers:
                        break
                    if time.monotonic() >= deadline:
                        raise TimeoutError('no drawable page layer')
                snapshot = client.send('LayerTree.makeSnapshot', {'layerId': layers[0]['layerId']}, session=page)['snapshotId']
                try:
                    commands = client.send('LayerTree.snapshotCommandLog', {'snapshotId': snapshot}, session=page)['commandLog']
                    image = client.send('LayerTree.replaySnapshot', {'snapshotId': snapshot}, session=page)['dataURL']
                    metadata = (json.dumps({'width': 16, 'height': 16, 'commands': commands}, separators=(',', ':')) + '\n').encode()
                    pixels = base64.b64decode(image.split(',', 1)[1], validate=True)
                    write_atomic(args.output.with_suffix('.json'), metadata)
                    write_atomic(args.output.with_suffix('.png'), pixels)
                finally:
                    client.send('LayerTree.releaseSnapshot', {'snapshotId': snapshot}, session=page)
                if args.display_items is not None:
                    finish_display_items(client, page, args.display_items)
                client.send('Browser.close')
                if process.wait(timeout=15) != 0:
                    raise RuntimeError('browser did not exit cleanly')
            finally:
                client.close()
        finally:
            try:
                os.killpg(process.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait(timeout=10)


if __name__ == '__main__':
    run_interruptible(main)
