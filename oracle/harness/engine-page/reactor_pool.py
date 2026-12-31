"""Exercise the declared renderer pool limit with several live pages on Linux."""
from contextlib import ExitStack
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import time

import journey
import pool
import renderer_pool
from cdp import CdpError


def aggregate(pages: Path, browser: Path) -> None:
    with journey.connected(browser) as client:
        initial = pool.initial_session(client)
        original, = pages.glob('page-*')
        sessions = [initial]
        targets = []
        leaves = {original}
        with ExitStack() as files:
            for _ in range(6):
                target = client.send('Target.createTarget', {'url': 'about:blank'})['targetId']
                if not isinstance(target, str) or not target:
                    raise ValueError('missing target ID')
                targets.append(target)
                session = client.send('Target.attachToTarget', {'targetId': target, 'flatten': True}).get('sessionId')
                if not isinstance(session, str) or not session:
                    raise ValueError('missing page session')
                sessions.append(session)
                if journey.text(client, session, 'String(42)') != '42':
                    raise ValueError('new page did not answer')
                new = set(pages.glob('page-*')) - leaves
                if len(new) != 1:
                    raise ValueError('expected one group for each new page')
                leaves.update(new)
            if renderer_pool.value(pages / 'memory.max') != 256 * renderer_pool.MIB:
                raise ValueError('unexpected aggregate limit')
            for leaf in leaves:
                pool.inspect(leaf)
                if renderer_pool.counters(leaf / 'memory.events.local')['max']:
                    raise ValueError('a page reached its limit during startup')
            local = {leaf: files.enter_context((leaf / 'memory.events.local').open()) for leaf in leaves}
            peak = {leaf: files.enter_context((leaf / 'memory.peak').open()) for leaf in leaves}
            before = renderer_pool.counters(pages / 'memory.events.local')
            if before['max'] or before['oom']:
                raise ValueError('the pool reached its limit during startup')
            # Keep every buffer live across turns. The shared limit must bind before any page hits 64 MiB.
            for count in range(1, 6):
                for session in sessions:
                    try:
                        result = client.send('Runtime.evaluate', {
                            'expression': '(window.buffers ||= []).push(new Uint8Array(8*1024*1024).fill(7))',
                            'returnByValue': True,
                        }, session=session, timeout=10)
                        if 'exceptionDetails' in result or result.get('result', {}).get('value') != count:
                            raise ValueError(f'failed to retain allocation {count}: {str(result)[:200]}')
                    except CdpError:
                        if not renderer_pool.counters(pages / 'memory.events.local')['oom']:
                            raise
                    events = renderer_pool.counters(pages / 'memory.events.local')
                    if events['oom']:
                        break
                if events['oom']:
                    break
            if not events['oom'] or not events['max']:
                raise ValueError(f'the declared pool limit was not reached: {events}')
            children = {leaf.name: renderer_pool.parse_counters(stream.read()) for leaf, stream in local.items()}
            peaks = {leaf.name: int(stream.read()) for leaf, stream in peak.items()}
            print('pool events', events, 'page events', children, 'page peaks', peaks, flush=True)
            if any(event['max'] or event['oom'] for event in children.values()):
                raise ValueError('a page reached its own limit')
            if not any(event['oom_group_kill'] for event in children.values()):
                raise ValueError('no child group was killed by the pool')
            if any(peak_bytes >= 64 * renderer_pool.MIB for peak_bytes in peaks.values()):
                raise ValueError('a page reached its individual memory budget')
            if renderer_pool.counters(pages.parent / 'memory.events.local')['max']:
                raise ValueError('the session limit was reached')
            for target in reversed(targets):
                client.send('Target.closeTarget', {'targetId': target})
        deadline = time.monotonic() + 2
        while set(pages.glob('page-*')) - {original}:
            if time.monotonic() >= deadline:
                raise TimeoutError('closed pages retained their groups')
            time.sleep(0.01)
        target = client.send('Target.createTarget', {'url': 'about:blank'})['targetId']
        if not isinstance(target, str) or not target:
            raise ValueError('missing replacement target ID')
        replacement = client.send('Target.attachToTarget', {'targetId': target, 'flatten': True}).get('sessionId')
        if not isinstance(replacement, str) or not replacement or journey.text(client, replacement, 'String(6*7)') != '42':
            raise ValueError('a new page did not answer after cleanup')
        client.send('Target.closeTarget', {'targetId': target})
        if renderer_pool.value(pages / 'memory.max') != 256 * renderer_pool.MIB:
            raise ValueError('the pool limit changed')
    renderer_pool.wait_empty(pages)
    if list(pages.glob('page-*')):
        raise ValueError('browser shutdown retained renderer groups')
    print('host aggregate limit and recovery passed', flush=True)


def main() -> None:
    parser = journey.capture.Parser(description=__doc__, allow_abbrev=False,
        epilog=f"""On Threadripper set TMPDIR to checkout scratch and run
        cpu-slot run --cpus 2 -- agent-admit --memory-max 384M --pids-max 128 --
        unshare -Urn python3 -B oracle/harness/engine-page/reactor_pool.py BROWSER.
        Exit 1 on failure, 2 on invalid arguments. Ctrl-C cancels the run (130).
        Discard partial output and restart with a fresh pool. {journey.capture.FOOTER}""")
    sources = (__file__, pool.__file__, renderer_pool.__file__, journey.__file__, journey.capture.__file__)
    digest = hashlib.sha256(b''.join(Path(path).read_bytes() for path in sources)).hexdigest()[:12]
    parser.add_argument('-v', '--version', action='version', version=f'%(prog)s 1 (source sha256 {digest})')
    parser.add_argument('browser', type=Path, help='native browser executable')
    if not sys.argv[1:]:
        parser.print_help()
        return
    args = parser.parse_args()
    browser = args.browser.resolve(strict=True)
    if not browser.is_file() or not os.access(browser, os.X_OK):
        parser.error('expected an executable browser')
    if not os.getenv('TMPDIR') or not os.getenv('CPU_SLOT_COUNT'):
        parser.error('run under cpu-slot with TMPDIR set to checkout scratch')
    journey.prepare_loopback()
    with renderer_pool.delegated() as pages:
        aggregate(pages, browser)
        if renderer_pool.counters(pages.parent / 'memory.events.local')['max']:
            raise ValueError('the session limit was reached during recovery')


if __name__ == '__main__':
    try:
        journey.capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'reactor_pool.py: {error}')
