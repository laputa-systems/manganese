"""Replace a document with a dedicated worker fetch in flight and verify teardown."""
from dataclasses import dataclass
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

import journey
import pool
import renderer_pool

WORKER = b"""
onmessage = async ({data}) => {
    if (data !== 'fetch') return postMessage(data);
    const response = await fetch('/next');
    postMessage(await response.text());
};
"""
START = """
window.agent = new Worker('/echo.js');
window.messages = [];
window.answers = new Promise(resolve => {
    agent.onerror = () => resolve('error');
    agent.onmessage = ({data}) => {
        messages.push(data);
        if (messages.length === 3) resolve(messages.join(','));
    };
});
for (const value of ['one', 'two', 'three']) agent.postMessage(value);
answers
"""


@dataclass(frozen=True)
class WorkerTarget:
    identifier: str

    @classmethod
    def created(cls, client: journey.capture.Cdp) -> 'WorkerTarget':
        info = client.wait_event('Target.targetCreated', timeout=5)['targetInfo']
        identifier = info.get('targetId')
        if info.get('type') != 'worker' or not isinstance(identifier, str) or not identifier:
            raise ValueError('expected a dedicated worker target')
        return cls(identifier)


def exercise(client: journey.capture.Cdp, groups: Path | None) -> None:
    assets = {
        '/menu': ('text/html', b'<!doctype html><link rel=icon href=data:,><title>Old</title>'),
        '/fresh': ('text/html', b'<!doctype html><link rel=icon href=data:,><title>Fresh</title>'),
        '/echo.js': ('application/javascript', WORKER),
    }
    if groups is not None:
        original, = groups.glob('page-*')
        baseline = {original: pool.inspect(original)}
    with journey.application('delivered', assets=assets) as (url, requests, release, delivered):
        with journey.capture.visit(client, url) as page:
            client.send('Target.setDiscoverTargets', {'discover': True, 'filter': [{'type': 'worker'}, {'exclude': True}]})
            if groups is not None:
                stable = {leaf: pool.inspect(leaf) for leaf in groups.glob('page-*')}
            if client.evaluate(page, START, timeout=6) != 'one,two,three':
                raise ValueError('wrong message order')
            journey.expect_paths(requests, '/menu', '/echo.js')
            old = WorkerTarget.created(client)
            if groups is not None:
                worker = pool.worker_pid(groups, stable, b'--dedicated')
            if journey.text(client, page, "agent.postMessage('fetch'); messages.join(',')") != 'one,two,three':
                raise ValueError('unexpected message before navigation')
            journey.expect_paths(requests, '/next')
            if delivered.is_set():
                raise ValueError('request completed before navigation')
            client.events.clear()
            journey.text(client, page, "location.replace('/fresh'); 'replacing'")
            deadline = time.monotonic() + 6
            client.wait_event('Page.loadEventFired', session=page, timeout=6)
            journey.expect_paths(requests, '/fresh')
            destroyed = client.wait_event('Target.targetDestroyed', timeout=deadline - time.monotonic())
            if destroyed['targetId'] != old.identifier or any(
                info['targetId'] == old.identifier for info in client.send('Target.getTargets')['targetInfos']
            ):
                raise ValueError('wrong worker destroyed during navigation')
            if delivered.is_set() or journey.text(client, page, 'document.title') != 'Fresh':
                raise ValueError('navigation did not finish before the response')
            if groups is not None:
                current = {leaf: pool.inspect(leaf) for leaf in groups.glob('page-*')}
                if len(current) != 2 or not baseline.items() <= current.items() or worker in current.values():
                    raise ValueError('navigation retained the old worker or displaced the blank page')
                pool.wait_for_exit(client, groups, current, worker)
            release.set()
            if not delivered.wait(timeout=5):
                raise TimeoutError('missing stale response')
            if client.evaluate(page, START, timeout=6) != 'one,two,three':
                raise ValueError('wrong message order on replacement')
            journey.expect_paths(requests, '/echo.js')
            if WorkerTarget.created(client) == old:
                raise ValueError('replacement did not create a distinct worker')
            if client.send('Network.getCookies', {'urls': [url]}, session=page)['cookies']:
                raise ValueError('discarded worker response committed a cookie')
            if groups is not None:
                replacement = pool.worker_pid(groups, current, b'--dedicated')
            value = client.evaluate(page, """new Promise(resolve => {
                agent.onmessage = ({data}) => resolve(data);
                agent.postMessage('fetch');
            })""", timeout=6)
            journey.expect_paths(requests, '/next')
            if value != 'delivered':
                raise ValueError('fresh worker did not receive its own response')
            cookies = client.send('Network.getCookies', {'urls': [url]}, session=page)['cookies']
            if [(c['name'], c['value'], c['httpOnly']) for c in cookies] != [('late', 'one', True)]:
                raise ValueError('live response failed to commit the control cookie')
            print('order one,two,three twice, stale cookie absent, fresh HttpOnly cookie present', flush=True)
        if groups is not None:
            pool.wait_for_exit(client, groups, baseline, replacement)


def main() -> None:
    parser = journey.capture.Parser(description=__doc__, allow_abbrev=False,
        epilog=f"""Set TMPDIR to checkout scratch on Threadripper. Use cpu-slot outside agent-admit,
        then unshare -Urn. Native runs require a 384 MiB no-swap leaf. Allow 2 GiB for Hydrogen.
        Exit 1 on failure, 2 on invalid arguments. Ctrl-C cancels the run (130).
        Discard partial output and restart with a fresh profile. {journey.capture.FOOTER}""")
    sources = (__file__, pool.__file__, renderer_pool.__file__, journey.__file__, journey.capture.__file__)
    digest = hashlib.sha256(b''.join(Path(path).read_bytes() for path in sources)).hexdigest()[:12]
    parser.add_argument('-v', '--version', action='version', version=f'%(prog)s 1 (source sha256 {digest})')
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--hydrogen', type=Path, help='frozen r2 chromium launcher')
    mode.add_argument('--browser', type=Path, help='native Manganese executable')
    if not sys.argv[1:]:
        parser.print_help()
        return
    args = parser.parse_args()
    if not (args.browser or args.hydrogen).is_file() or not os.access(args.browser or args.hydrogen, os.X_OK):
        parser.error('provide an executable browser')
    if not os.getenv('TMPDIR') or not os.getenv('CPU_SLOT_COUNT'):
        parser.error('run under cpu-slot with TMPDIR set to checkout scratch')
    journey.prepare_loopback()
    if args.hydrogen:
        print('Hydrogen r2 chrome sha256', journey.capture.verify_browser(args.hydrogen))
        with tempfile.TemporaryDirectory() as profile:
            journey.capture.replay(args.hydrogen, Path(profile), '', ['worker-navigation'], lambda client, _: exercise(client, None))
    else:
        with args.browser.open('rb') as executable:
            print('browser sha256', hashlib.file_digest(executable, 'sha256').hexdigest())
        with renderer_pool.delegated() as groups:
            with journey.connected(args.browser) as client:
                exercise(client, groups)
            renderer_pool.wait_empty(groups)
            if list(groups.glob('page-*')):
                raise ValueError('page groups remained after shutdown')
            print('worker processes and renderer groups released')


if __name__ == '__main__':
    try:
        journey.capture.run_interruptible(main, force_on_second=True)
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f'worker_navigation.py: {error}')
