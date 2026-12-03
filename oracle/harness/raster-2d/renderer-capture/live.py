"""Capture a renderer trace with a linked diagnostic Chromium binary."""

import base64
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import traceback
from urllib.parse import quote

launch = Path('/launch')
if not launch.is_dir():
    launch = Path(__file__).resolve().parents[3] / 'launch'
sys.path.insert(0, str(launch))
import appliance
from cdp import Cdp
from witness_signals import run_interruptible


def preserve_binary(source: Path = Path('/output/chrome'), output: Path = Path('/proof')) -> None:
    with source.open('rb') as source_file:
        digest = hashlib.file_digest(source_file, 'sha256').hexdigest()
    required = source.stat().st_size + 16 * 1024**3
    disk = os.statvfs(output)
    if disk.f_bavail * disk.f_frsize < required:
        raise OSError('insufficient disk headroom to preserve linked browser')
    with tempfile.NamedTemporaryFile(prefix='.chrome-', dir=output, delete=False) as temporary:
        staged = Path(temporary.name)
    try:
        shutil.copyfile(source, staged)
        os.chmod(staged, stat.S_IMODE(source.stat().st_mode))
        os.replace(staged, output / 'chrome')
    finally:
        staged.unlink(missing_ok=True)
    (output / 'chrome.sha256').write_text(digest + '\n')
    print(f'preserved linked browser at {output / "chrome"}', file=sys.stderr, flush=True)


@contextmanager
def browser_process(command, environment, log, preexec_fn=None):
    process = subprocess.Popen(command, env=environment, stdout=subprocess.DEVNULL, stderr=log,
                               preexec_fn=preexec_fn, start_new_session=True)
    try:
        yield process
    finally:
        try:
            os.killpg(process.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
        try:
            process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            process.wait(timeout=10)


def child_user():
    os.setgid(appliance.GID)
    os.setuid(appliance.UID)


def capture() -> None:
    browser_dir = Path('/output')
    for path in Path('/opt/browser').iterdir():
        if path.name != 'chrome':
            (browser_dir / path.name).symlink_to(path)
    for path in ('/profile', '/home/browser', '/home/browser/Downloads'):
        Path(path).mkdir(parents=True, exist_ok=True)
        os.chown(path, appliance.UID, appliance.GID)
    command = appliance.argv(str(browser_dir / 'chrome'), 'headless')
    with Path('/proof/browser.log').open('wb') as log, browser_process(command, appliance.ENVIRONMENT, log, child_user) as process:
        client = Cdp.connect_when_ready()
        try:
            page = client.page()
            client.send('Emulation.setDeviceMetricsOverride', {'width': 16, 'height': 16, 'deviceScaleFactor': 1, 'mobile': False}, session=page)
            client.send('Page.enable', session=page)
            client.send('Tracing.start', {'transferMode':'ReturnAsStream','traceConfig':{'includedCategories':['disabled-by-default-cc.debug.display_items'],'excludedCategories':['*']}})
            html = Path('/input/clip.html').read_text()
            client.send('Page.navigate', {'url':'data:text/html,' + quote(html)}, session=page)
            client.wait_event('Page.loadEventFired', session=page)
            screenshot = client.send('Page.captureScreenshot', session=page)
            Path('/proof/page.png').write_bytes(base64.b64decode(screenshot['data'], validate=True))
            client.send('Tracing.end')
            complete = client.wait_event('Tracing.tracingComplete', timeout=20)
            Path('/proof/trace-complete.json').write_text(json.dumps(complete, separators=(',',':'))+'\n')
            handle = complete['stream']
            chunks = []
            size = 0
            try:
                while True:
                    part = client.send('IO.read', {'handle':handle,'size':1024*1024})
                    chunk = base64.b64decode(part['data'], validate=True) if part.get('base64Encoded') else part['data'].encode()
                    size += len(chunk)
                    if size > 64*1024*1024:
                        raise RuntimeError('trace exceeds 64 MiB')
                    chunks.append(chunk)
                    if part.get('eof'): break
            finally:
                client.send('IO.close', {'handle':handle})
            trace = json.loads(b''.join(chunks))
            events = [event for event in trace['traceEvents'] if event.get('name','').startswith('manganese::')]
            Path('/proof/events.json').write_text(json.dumps(events, separators=(',',':'))+'\n')
            print('instrumented trace events:', len(events), flush=True)
            client.send('Browser.close')
            process.wait(timeout=15)
        finally:
            client.close()


def capture_and_preserve() -> None:
    try:
        capture()
    except Exception:
        traceback.print_exc(file=sys.stderr)
        try:
            preserve_binary()
        except OSError as error:
            print(f'could not preserve linked browser: {error}', file=sys.stderr, flush=True)
        raise
    preserve_binary()


def main() -> None:
    previous_stdout, previous_stderr = sys.stdout, sys.stderr
    try:
        with Path('/proof/driver.stdout').open('w', buffering=1) as stdout, Path('/proof/driver.stderr').open('w', buffering=1) as stderr:
            sys.stdout = stdout
            sys.stderr = stderr
            capture_and_preserve()
    finally:
        sys.stdout, sys.stderr = previous_stdout, previous_stderr


if __name__ == '__main__':
    run_interruptible(main)
