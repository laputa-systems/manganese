"""Delegate renderer memory limits for one local comparison."""
from argparse import ArgumentParser
from collections.abc import Iterator
from contextlib import AbstractContextManager, ExitStack, contextmanager, nullcontext
from enum import StrEnum
import os
from pathlib import Path
import re
import select
import sys
import time

MIB = 1 << 20


class Limits(StrEnum):
    SHARED = 'shared'
    DELEGATED = 'delegated'


def add_limits(parser: ArgumentParser) -> None:
    parser.add_argument('--limits', type=Limits, choices=Limits, default=Limits.SHARED,
                        help='share the current group (default) or delegate a private 384 MiB leaf to the renderer pool')


def budget(limits: Limits) -> AbstractContextManager[Path | None]:
    return delegated() if limits is Limits.DELEGATED else nullcontext()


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
            print(f'renderer pool cleanup also failed: {error}', file=sys.stderr)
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
    print('renderer events', counters(pages / 'memory.events'), file=sys.stderr, flush=True)
    wait_empty(pages)
    for leaf in pages.glob('page-*'):
        print('unreaped', leaf.name, counters(leaf / 'memory.events'), file=sys.stderr, flush=True)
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
    with renderer_groups(root, root) as pages:
        yield pages


@contextmanager
def renderer_groups(root: Path, previous: Path) -> Iterator[Path]:
    control = root / 'cgroup.subtree_control'
    if control.read_text().strip():
        raise ValueError('expected no delegated controllers yet')
    with cleanup() as stack:
        manager = root / 'manager'
        manager.mkdir()
        stack.callback(manager.rmdir)
        stack.callback(wait_empty, manager)
        (manager / 'cgroup.procs').write_text('0')
        stack.callback((previous / 'cgroup.procs').write_text, '0')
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


def pressure_client(pages: Path, browser: Path) -> None:
    import journey
    import pool

    with journey.connected(browser) as client:
        initial = set(pages.glob('page-*'))
        if len(initial) != 1:
            raise ValueError('expected one initial page')
        with journey.capture.visit(client, 'data:text/html,<title>Sibling</title>') as sibling:
            before = {path: pool.inspect(path) for path in pages.glob('page-*')}
            if len(before) != 2 or not initial <= before.keys():
                raise ValueError('expected the initial page and one sibling')
            with journey.capture.visit(client, 'data:text/html,<title>Pressure</title>') as tab:
                new = set(pages.glob('page-*')) - before.keys()
                if len(new) != 1:
                    raise ValueError('expected exactly one additional renderer')
                victim = new.pop()
                pid = pool.inspect(victim)
                for size in (2, 8, 24):
                    expression = f'String(new Uint8Array({size}*1024*1024).fill(7).at(-1))'
                    if journey.text(client, tab, expression) != '7' or pool.inspect(victim) != pid:
                        raise ValueError(f'failed to fill {size} MiB before exhaustion')
                if any(counters(path / 'memory.events.local')['max'] for path in (*before, victim)):
                    raise ValueError('a page reached its limit before pressure')
                with (victim / 'memory.events.local').open() as events:
                    pool.exhaust(client, tab, 60)
                    events.seek(0)
                    victim_events = {key: int(count) for key, count in
                                     (line.split() for line in events.read().splitlines())}
                sibling_events = {path.name: counters(path / 'memory.events.local') for path in before}
                print('victim events', victim_events, 'surviving page events', sibling_events, flush=True)
                if not victim_events['max'] or victim_events['oom_group_kill'] != 1:
                    raise ValueError('the pressured renderer did not hit its own limit')
                if any(event['max'] or event['oom_kill'] for event in sibling_events.values()):
                    raise ValueError('a surviving page hit its limit')
                if counters(pages / 'memory.events.local')['max'] or counters(pages.parent / 'memory.events.local')['max']:
                    raise ValueError('an aggregate limit was reached')
                if journey.text(client, sibling, "document.title+'|'+(40+2)") != 'Sibling|42':
                    raise ValueError('the sibling stopped responding')
        deadline = time.monotonic() + 2
        while set(pages.glob('page-*')) != initial:
            if time.monotonic() >= deadline:
                raise ValueError('closing the tabs did not release their renderer groups')
            time.sleep(0.01)


def pressure(browser: Path) -> None:
    import journey

    journey.prepare_loopback()
    with delegated() as pages:
        pressure_client(pages, browser)
        wait_empty(pages)
        if list(pages.glob('page-*')):
            raise ValueError('renderer groups remained after closing the tabs')
        print('host renderer pressure, sibling response and tab cleanup passed', flush=True)
