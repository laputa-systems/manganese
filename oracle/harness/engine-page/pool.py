"""Check the experimental renderer pool with the real crawler and an isolated allocation failure."""
from contextlib import ExitStack, contextmanager
from collections.abc import Iterator
import os
from pathlib import Path
from queue import Empty
import re
import select
import signal
import subprocess
import sys
import tempfile
import time

import journey
from cdp import CdpError
import crawler
from crawler import SCRATCH, WPT

HOST = SCRATCH / 'engine-page/pooled/x86_64-unknown-linux-musl/release/manganese'
MIB = 1 << 20


def value(path: Path) -> int:
    return int(path.read_text().strip())


def counters(path: Path) -> dict[str, int]:
    return {key: int(count) for key, count in (line.split() for line in path.read_text().splitlines())}


@contextmanager
def cleanup() -> Iterator[ExitStack]:
    stack = ExitStack()
    try:
        yield stack
    except BaseException:
        try:
            stack.close()
        except Exception as error:
            print(f'pool.py: cleanup also failed: {error}', file=sys.stderr)
        raise
    else:
        stack.close()


def wait_empty(group: Path) -> None:
    with (group / 'cgroup.events').open() as events:
        poll = select.poll()
        poll.register(events, select.POLLPRI)
        deadline = time.monotonic() + 2
        while 'populated 1' in events.read().splitlines():
            remaining = deadline - time.monotonic()
            if remaining <= 0 or not poll.poll(remaining * 1000):
                raise TimeoutError(f'{group} is still populated')
            events.seek(0)


def drain(pages: Path) -> None:
    print('renderer events', counters(pages / 'memory.events'), flush=True)
    wait_empty(pages)
    for leaf in pages.glob('page-*'):
        print('unreaped', leaf.name, counters(leaf / 'memory.events'), flush=True)
        leaf.rmdir()


@contextmanager
def delegated() -> Iterator[Path]:
    entry = Path('/proc/self/cgroup').read_text().strip()
    if not re.fullmatch(r'0::/experimental/agent/[-_A-Za-z0-9]+', entry):
        raise ValueError('expected a private agent-admit leaf')
    root = Path('/sys/fs/cgroup') / entry[4:]
    if (root / 'cgroup.procs').read_text().split() != [str(os.getpid())]:
        raise ValueError('use cpu-slot outside agent-admit so only this test owns the leaf')
    if value(root / 'memory.max') != 384 * MIB or value(root / 'memory.swap.max') != 0:
        raise ValueError('expected a 384 MiB leaf with no swap')
    control = root / 'cgroup.subtree_control'
    if control.read_text().strip():
        raise ValueError('expected no delegated controllers yet')
    with cleanup() as stack:
        manager = root / 'manager'
        manager.mkdir()
        stack.callback(manager.rmdir)
        stack.callback(wait_empty, manager)
        (manager / 'cgroup.procs').write_text('0')
        stack.callback((root / 'cgroup.procs').write_text, '0')
        control.write_text('+memory')
        stack.callback(control.write_text, '-memory')
        pages = root / 'renderers'
        pages.mkdir()
        stack.callback(pages.rmdir)
        (pages / 'memory.max').write_text(str(256 * MIB))
        (pages / 'memory.swap.max').write_text('0')
        (pages / 'cgroup.subtree_control').write_text('+memory')
        stack.callback(drain, pages)
        yield pages


def inspect(leaf: Path) -> int:
    if value(leaf / 'memory.max') != 64 * MIB or value(leaf / 'memory.swap.max') != 0:
        raise ValueError(f'wrong renderer budget in {leaf}')
    pid = value(leaf / 'cgroup.procs')
    proc = Path('/proc') / str(pid)
    limits = (proc / 'limits').read_text()
    cap = re.search(r'^Max address space\s+(\d+)\s+(\d+)', limits, re.MULTILINE)
    if not cap or cap[1] != cap[2] or not 96 << 30 <= int(cap[1]) <= 98 << 30:
        raise ValueError('unexpected renderer address limit')
    status = (proc / 'status').read_text()
    size = re.search(r'^VmSize:\s+(\d+) kB', status, re.MULTILINE)
    if not size or not 0 <= int(cap[1]) - int(size[1]) * 1024 <= 65 * MIB:
        raise ValueError('unexpected virtual headroom after startup')
    print('renderer', leaf.name, 'pid', pid, 'virtual KiB', size[1],
          'limit KiB', int(cap[1]) // 1024, 'charged bytes', value(leaf / 'memory.current'), flush=True)
    return pid


def exhaust(client: journey.capture.Cdp, tab: str, size: int) -> None:
    try:
        client.send('Runtime.evaluate', {'expression': f'new Uint8Array({size}*1024*1024).fill(7).length',
                                          'returnByValue': True}, session=tab, timeout=10)
    except CdpError as error:
        print('allocation result', error, flush=True)
    else:
        raise ValueError('oversized allocation unexpectedly returned')


def pressure(pages: Path) -> None:
    with journey.connected(HOST) as client, journey.capture.visit(client, 'data:text/html,<title>Sibling</title>') as sibling:
        before = {path: inspect(path) for path in pages.glob('page-*')}
        if len(before) != 2:
            raise ValueError('expected the initial blank page and one sibling')
        with journey.capture.visit(client, 'data:text/html,<title>Pressure</title>') as tab:
            new = set(pages.glob('page-*')) - before.keys()
            if len(new) != 1:
                raise ValueError('expected exactly one additional renderer')
            victim = new.pop()
            pid = inspect(victim)
            for size in (2, 8, 24):
                expression = f"String(new Uint8Array({size}*1024*1024).fill(7).at(-1))"
                if journey.text(client, tab, expression) != '7' or inspect(victim) != pid:
                    raise ValueError(f'failed to fill {size} MiB before exhaustion')
            if counters(victim / 'memory.events')['max']:
                raise ValueError('a routine collection hit the page limit')
            exhaust(client, tab, 60)
            if journey.text(client, sibling, "document.title+'|'+(40+2)") != 'Sibling|42':
                raise ValueError('a sibling stopped responding')
        events = counters(pages / 'memory.events')
        if events['oom_group_kill'] != 1 or not events['oom_kill'] or counters(pages / 'memory.events.local')['max']:
            raise ValueError(f'expected one group kill without exhausting the aggregate, got {events}')
        with journey.capture.visit(client, 'data:text/html,<title>After</title>') as replacement:
            if journey.text(client, replacement, 'document.title') != 'After':
                raise ValueError('failed to create a page after renderer death')
            if victim.exists() or (Path('/proc') / str(pid)).exists():
                raise ValueError('the browser did not reap the pressured page by replacement load')
            after = {path: inspect(path) for path in pages.glob('page-*')}
            if len(after) != len(before) + 1 or not before.items() <= after.items():
                raise ValueError('a sibling was replaced or extra renderers remain')


def initial_session(client: journey.capture.Cdp) -> str:
    targets = client.send('Target.getTargets').get('targetInfos')
    if (not isinstance(targets, list) or len(targets) != 1 or not isinstance(targets[0], dict)
            or targets[0].get('url') != 'about:blank'):
        raise ValueError('expected only the initial blank tab')
    target = targets[0].get('targetId')
    if not isinstance(target, str) or not target:
        raise ValueError('missing target ID for the initial tab')
    session = client.send('Target.attachToTarget', {'targetId': target, 'flatten': True}).get('sessionId')
    if not isinstance(session, str) or not session:
        raise ValueError('missing session ID for the initial tab')
    return session


def aggregate(pages: Path) -> None:
    with journey.connected(HOST) as client:
        session = initial_session(client)
        if journey.text(client, session, "'ready'") != 'ready':
            raise ValueError('initial tab did not respond')
        leaf, = pages.glob('page-*')
        pid = inspect(leaf)
        limit = pages / 'memory.max'
        original = value(limit)
        cap = value(pages / 'memory.current') + 8 * MIB
        if cap >= value(leaf / 'memory.max'):
            raise ValueError('expected a tighter aggregate limit than the single page')
        prior = counters(pages / 'memory.events.local')
        groups = counters(pages / 'memory.events')['oom_group_kill']
        with cleanup() as stack:
            stack.callback(limit.write_text, str(original))
            limit.write_text(str(cap))
            exhaust(client, session, 24)
        events = counters(pages / 'memory.events.local')
        if (events['max'] <= prior['max'] or events['oom'] <= prior['oom']
                or counters(pages / 'memory.events')['oom_group_kill'] != groups + 1):
            raise ValueError(f'expected a pool limit event and one more group kill, got {events}')
        with journey.capture.visit(client, 'data:text/html,<title>Next</title>') as replacement:
            if journey.text(client, replacement, 'document.title') != 'Next':
                raise ValueError('browser did not recover after pool exhaustion')
    if (Path('/proc') / str(pid)).exists() or list(pages.glob('page-*')):
        raise ValueError('the browser left a renderer after pool exhaustion')
    print('aggregate cap', cap, 'events', events, flush=True)


def kill_browser(process: subprocess.Popen[bytes], workers: list[int], timeout: float) -> None:
    def stop_survivor(fd: int) -> None:
        if fd in pending:
            try:
                signal.pidfd_send_signal(fd, signal.SIGKILL)
            except ProcessLookupError:
                pass

    with cleanup() as stack:
        poll = select.poll()
        pending: dict[int, int] = {}
        for pid in workers:
            fd = os.pidfd_open(pid)
            stack.callback(os.close, fd)
            pending[fd] = pid
            stack.callback(stop_survivor, fd)
            poll.register(fd, select.POLLIN)
        if poll.poll(0):
            raise ValueError('a worker died before its parent')
        process.kill()
        if process.wait(timeout=5) != -signal.SIGKILL:
            raise ValueError('expected the browser to die by SIGKILL')
        deadline = time.monotonic() + timeout
        while pending:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError(f'workers survived the browser: {list(pending.values())}')
            for fd, event in poll.poll(remaining * 1000):
                if not event & select.POLLIN:
                    raise ValueError(f'unexpected event {event} for worker {pending[fd]}')
                poll.unregister(fd)
                del pending[fd]


def browser_death(pages: Path) -> None:
    manager = pages.parent / 'manager/cgroup.procs'
    with journey.application('late') as (url, requests, _, _), journey.running(HOST) as (process, client):
        tab = initial_session(client)
        result = client.send('Page.navigate', {'url': url}, session=tab)
        if result.get('errorText') or not isinstance(result.get('loaderId'), str) or not result['loaderId']:
            raise journey.capture.NavigationError(result)
        if journey.text(client, tab, 'state') != 'ready':
            raise ValueError(f'failed to load the pending request fixture: {result}')
        if journey.text(client, tab, """
                let request = new XMLHttpRequest();
                request.open('GET', '/next');
                request.send();
                'sent'
            """) != 'sent':
            raise ValueError('could not send the pending request')
        try:
            if [requests.get(timeout=5)[0] for _ in range(2)] != ['/menu', '/next']:
                raise ValueError('unexpected requests before browser death')
        except Empty as error:
            raise TimeoutError('the request did not reach the server') from error
        leaf, = pages.glob('page-*')
        page = inspect(leaf)
        network = set(map(int, manager.read_text().split())) - {os.getpid(), process.pid}
        if not network or any((Path('/proc') / str(pid) / 'cmdline').read_bytes().split(b'\0')[1:] != [b'--network', b'']
                              for pid in network):
            raise ValueError(f'expected network workers in the manager: {network}')
        kill_browser(process, [page, *network], timeout=5)
        wait_empty(pages)
        if manager.read_text().split() != [str(os.getpid())]:
            raise ValueError('unexpected surviving manager process')
        leaf.rmdir()
        print('browser killed with XHR pending, page and network workers exited, budget reclaimed', flush=True)


def main() -> None:
    executable = crawler.executable(__doc__, 'Use cpu-slot outside a 384 MiB agent-admit leaf. Requires host.sh --pool.',
                                    Path(__file__), Path(journey.__file__), WPT / 'local.py',
                                    journey.capture.ROOT / 'oracle/launch/cdp.py')
    with delegated() as pages, tempfile.TemporaryDirectory(dir=SCRATCH) as profile:
        env = dict(os.environ, MANGANESE=str(HOST), MANGANESE_TEST_PROFILE=profile)
        command = [executable, *crawler.ARGS]
        with subprocess.Popen(command, env=env, start_new_session=True, stdout=subprocess.PIPE,
                              stderr=subprocess.STDOUT, text=True) as process:
            try:
                output, _ = process.communicate(timeout=90)
            except BaseException:
                try:
                    os.killpg(process.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                raise
            crawler.verify(subprocess.CompletedProcess(command, process.returncode, output))
        print('crawler renderer peak', value(pages / 'memory.peak'), flush=True)
        print('crawler complete trial peak', value(pages.parent / 'memory.peak'), flush=True)
        events = counters(pages / 'memory.events')
        local = counters(pages / 'memory.events.local')
        print('crawler renderer events', events, 'pool only', local, flush=True)
        leftovers = list(pages.glob('page-*'))
        if leftovers:
            raise ValueError(f'crawler left renderer groups: {leftovers}')
        if events['max']:
            raise ValueError(f"crawler reached a limit, pool events {local['max']}, leaf events {events['max'] - local['max']}")
        pressure(pages)
        print('one renderer reaped, siblings intact, replacement loaded', flush=True)
        aggregate(pages)
        browser_death(pages)
        if counters(pages.parent / 'memory.events.local')['max']:
            raise ValueError('the trial hit the outer group limit')


if __name__ == '__main__':
    try:
        journey.capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'pool.py: {error}')
