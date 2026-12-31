"""Interrupt a desktop IndexedDB transaction and reopen committed site data."""

from collections.abc import Iterator
from contextlib import contextmanager, suppress
import hashlib
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile

import journey
import renderer_pool


DATABASE = """
function openStore() {
    return new Promise((resolve, reject) => {
        const request = indexedDB.open('desktop', 1);
        request.onupgradeneeded = () => request.result.createObjectStore('items');
        request.onsuccess = () => resolve(request.result);
        request.onerror = () => reject(request.error);
    });
}
"""
WRITE = """(async () => {
    document.cookie = 'profile=committed; Max-Age=3600; Path=/';
    localStorage.setItem('profile', 'committed');
    const failures = [];
    const blob = new Blob(['bytes π'], {type: 'text/plain'});
    try {
        const db = await openStore();
        await new Promise((resolve, reject) => {
            const tx = db.transaction('items', 'readwrite');
            tx.oncomplete = resolve;
            tx.onabort = () => reject(tx.error);
            tx.objectStore('items').put({state: 'committed', blob}, 'entry');
        });
        db.close();
    } catch (e) { failures.push('IndexedDB ' + e.name + ': ' + e.message); }
    try {
        const cache = await caches.open('desktop');
        await cache.put('/item', new Response(blob));
    } catch (e) { failures.push('Cache Storage ' + e.name + ': ' + e.message); }
    return failures.join(', ') || 'committed';
})()"""
HOLD = """(async () => {
    const db = await openStore();
    return new Promise((resolve, reject) => {
        navigator.locks.request('desktop', () => {
            const tx = db.transaction('items', 'readwrite');
            const store = tx.objectStore('items');
            tx.onabort = () => reject(tx.error);
            store.put({state: 'pending', blob: new Blob(['pending'])}, 'entry');
            function read() {
                store.get('entry').onsuccess = event => {
                    if (event.target.result.state !== 'pending') return reject(Error('wrong pending write'));
                    read();
                    resolve('pending and locked');
                };
            }
            read();
            return new Promise(() => {});
        }).catch(reject);
    });
})()"""
READ = """(async () => {
    const db = await openStore();
    const row = await new Promise((resolve, reject) => {
        const request = db.transaction('items').objectStore('items').get('entry');
        request.onsuccess = () => resolve(request.result);
        request.onerror = () => reject(request.error);
    });
    db.close();
    const cached = await caches.match('/item');
    return [document.cookie, localStorage.getItem('profile'), row.state, row.blob.type,
        await row.blob.text(), await cached.text(),
        await navigator.locks.request('desktop', {ifAvailable: true}, lock => !!lock)].join('|');
})()"""
COMMITTED = 'profile=committed|committed|committed|text/plain|bytes π|bytes π|true'
FOREIGN = """(async () => {
    return [document.cookie, localStorage.length, (await indexedDB.databases()).length,
            (await caches.keys()).length].join('|');
})()"""


@contextmanager
def launch(browser: Path, tools: Path | None, profile: Path) -> Iterator[tuple[subprocess.Popen[bytes], journey.capture.Cdp]]:
    if tools is None:
        process, client = journey.capture.start(browser, profile, False)
        try:
            yield process, client
        finally:
            client.close()
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
    else:
        with renderer_pool.delegated(), journey.window_process(
            browser, tools, '--remote-debugging-port=0', f'--user-data-dir={profile}',
        ) as (process, fd, _, _):
            client = journey.capture.Cdp(journey.desktop_endpoint(process, fd))
            try:
                yield process, client
            finally:
                client.close()


def check(client: journey.capture.Cdp, page: str, source: str, expected: str) -> None:
    result = client.evaluate(page, source, timeout=10)
    if result != expected:
        raise ValueError(f'expected {expected!r}, observed {result!r}')
    print(result, flush=True)


def exercise(browser: Path, tools: Path | None, profile: Path, first: str, second: str) -> None:
    with launch(browser, tools, profile) as (process, client):
        try:
            with journey.capture.visit(client, first) as page:
                check(client, page, DATABASE + WRITE, 'committed')
        except Exception:
            with suppress(Exception):
                client.send('Browser.close')
                process.wait(timeout=10)
            raise
        client.send('Browser.close')
        if process.wait(timeout=10):
            raise RuntimeError('failed to close after commit')

    with launch(browser, tools, profile) as (process, client):
        target = client.send('Target.createTarget', {'url': 'about:blank'})['targetId']
        page = client.send('Target.attachToTarget', {'targetId': target, 'flatten': True})['sessionId']
        client.send('Page.enable', session=page)
        client.send('Page.navigate', {'url': first}, session=page)
        client.wait_event('Page.loadEventFired', session=page, timeout=10)
        check(client, page, 'location.href', first)
        check(client, page, DATABASE + READ, COMMITTED)
        check(client, page, HOLD, 'pending and locked')
        os.killpg(process.pid, signal.SIGKILL)
        if process.wait(timeout=10) != -signal.SIGKILL:
            raise RuntimeError('browser group escaped the interruption')

    with launch(browser, tools, profile) as (process, client):
        with journey.capture.visit(client, second) as other:
            check(client, other, FOREIGN, '|0|0|0')
        with journey.capture.visit(client, first) as reopened:
            check(client, reopened, DATABASE + READ, COMMITTED)
        client.send('Browser.close')
        if process.wait(timeout=10):
            raise RuntimeError('failed to close after recovery')


def main() -> None:
    parser = journey.capture.Parser(description=__doc__, allow_abbrev=False,
        epilog=f"""On Threadripper use checkout TMPDIR, cpu-slot outside agent-admit and unshare -Urn.
        Use a short scratch path for Hydrogen. Exit 1 on failure, 2 on invalid arguments.
        Ctrl-C cancels (130). Discard partial output and rerun. {journey.capture.FOOTER}""")
    digest = hashlib.sha256(Path(__file__).read_bytes()).hexdigest()[:12]
    parser.add_argument('-v', '--version', action='version', version=f'%(prog)s 1 (source sha256 {digest})')
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--browser', type=Path, help='native executable')
    mode.add_argument('--hydrogen', type=Path, help='verified r2 launcher')
    parser.add_argument('--tinyland', type=Path, help='Tinyland tools for the native browser')
    args = parser.parse_args()
    if bool(args.browser) != bool(args.tinyland):
        parser.error('use --tinyland with --browser only')
    if not os.getenv('TMPDIR') or not os.getenv('CPU_SLOT_COUNT'):
        parser.error('run with cpu-slot and checkout scratch')
    browser = (args.browser or args.hydrogen).resolve(strict=True)
    if args.hydrogen:
        print('Hydrogen', journey.capture.verify_browser(browser), flush=True)
    journey.prepare_loopback()
    assets = {'/menu': ('text/html', b'<!doctype html><link rel=icon href=data:,><title>Recovery</title>')}
    with tempfile.TemporaryDirectory() as root, journey.application('', assets=assets) as a, journey.application('', assets=assets) as b:
        exercise(browser, args.tinyland, Path(root) / 'profile', a[0], b[0].replace('127.0.0.1', 'localhost'))


if __name__ == '__main__':
    try:
        journey.capture.run_interruptible(main, force_on_second=True)
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f'desktop_profile.py: {error}')
