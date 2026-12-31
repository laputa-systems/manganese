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
    return parse_counters(path.read_text())


def parse_counters(text: str) -> dict[str, int]:
    return {key: int(count) for key, count in (line.split() for line in text.splitlines())}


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
