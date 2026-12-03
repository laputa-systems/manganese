import base64, hashlib, json, os, shutil, signal, subprocess, sys, time
from pathlib import Path
from urllib.parse import quote
sys.stdout = open('/proof/driver.stdout', 'w', buffering=1)
sys.stderr = open('/proof/driver.stderr', 'w', buffering=1)
sys.path.insert(0, '/launch')
import appliance
from cdp import Cdp

def preserve_binary():
    source = Path('/output/chrome')
    with source.open('rb') as source_file:
        digest = hashlib.file_digest(source_file, 'sha256').hexdigest()
    Path('/proof/chrome.sha256').write_text(digest + '\n')
    required = source.stat().st_size + 16 * 1024**3
    while True:
        disk = os.statvfs('/proof')
        if disk.f_bavail * disk.f_frsize >= required:
            break
        print('waiting for disk headroom to preserve linked browser', file=sys.stderr, flush=True)
        time.sleep(30)
    shutil.copyfile(source, '/proof/chrome')
    print('preserved linked browser at /proof/chrome', file=sys.stderr, flush=True)

def preserve_failed_binary(kind, value, traceback):
    try:
        preserve_binary()
    except OSError as error:
        print(f'could not preserve linked browser: {error}', file=sys.stderr, flush=True)
    sys.__excepthook__(kind, value, traceback)

sys.excepthook = preserve_failed_binary

browser_dir = Path('/output')
for path in Path('/opt/browser').iterdir():
    if path.name != 'chrome':
        (browser_dir / path.name).symlink_to(path)
for path in ('/profile', '/home/browser', '/home/browser/Downloads'):
    Path(path).mkdir(parents=True, exist_ok=True)
    os.chown(path, appliance.UID, appliance.GID)

def child_user():
    os.setsid()
    os.setgid(appliance.GID)
    os.setuid(appliance.UID)

command = appliance.argv(str(browser_dir / 'chrome'), 'headless')
process = subprocess.Popen(command, env=appliance.ENVIRONMENT, stdout=subprocess.DEVNULL, stderr=open('/proof/browser.log', 'wb'), preexec_fn=child_user)
try:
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
        handle = client.wait_event('Tracing.tracingComplete', timeout=20)['stream']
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
        preserve_binary()
    finally:
        client.close()
finally:
    if process.poll() is None:
        os.killpg(process.pid, signal.SIGTERM)
        try: process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait(timeout=10)
