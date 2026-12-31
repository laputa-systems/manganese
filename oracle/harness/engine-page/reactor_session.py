"""Verify the native Reactor session ceiling, renderer charges and teardown across two boots."""
from contextlib import ExitStack, closing
from dataclasses import dataclass
from enum import StrEnum
import json
import os
from pathlib import Path
import select
import subprocess
import sys

import journey
from reactor_egress import arguments, guest
from reactor_rollback import Image, appliance

MIB = 1 << 20


class Phase(StrEnum):
    LIVE = 'live'
    STOPPED = 'stopped'


class Group(StrEnum):
    SESSION = 'session'
    MANAGER = 'manager'
    POOL = 'pool'


@dataclass(frozen=True)
class Charge:
    limit: str
    swap: str
    current: int
    peak: int
    populated: int


def samples(log: Path) -> dict[tuple[Phase, Group], Charge]:
    records = {}
    for line in log.read_text(encoding='utf-8', errors='replace').splitlines():
        if not line.startswith('session-sample '):
            continue
        _, stage, group, limit, swap, current, peak, populated = line.split()
        phase, name = Phase(stage), Group(group)
        if (phase, name) in records:
            raise ValueError('duplicate session sample')
        records[phase, name] = Charge(limit, swap, int(current), int(peak), int(populated))
        print(line, flush=True)
    if set(records) != {(phase, group) for phase in Phase for group in Group}:
        raise ValueError('missing session samples')
    return records


def verify(records: dict[tuple[Phase, Group], Charge]) -> None:
    for (phase, name), charge in records.items():
        if name is not Group.MANAGER:
            ceiling = (384 if name is Group.SESSION else 256) * MIB
            if charge.limit != str(ceiling) or charge.swap != '0' or charge.peak > ceiling:
                raise ValueError(f'wrong {name} budget or excess peak')
        if not 0 <= charge.current <= charge.peak or charge.peak == 0:
            raise ValueError(f'invalid {name} charges')
        if charge.populated != int(phase is Phase.LIVE):
            raise ValueError(f'unexpected {name} occupancy at {phase}')
        if charge.peak < records[Phase.LIVE, name].peak:
            raise ValueError(f'{name} peak fell during teardown')
    session, manager, pool = (records[Phase.LIVE, group] for group in (Group.SESSION, Group.MANAGER, Group.POOL))
    if manager.current <= 0 or pool.current < 8 * MIB or session.current < max(manager.current, pool.current):
        raise ValueError('missing manager or renderer charges')


def runner(root: Path) -> int:
    pending = [os.getpid()]
    found = []
    while pending:
        proc = Path('/proc') / str(pending.pop())
        try:
            if (proc / 'exe').samefile(root / 'runtime/nanos/nanos-krun'):
                found.append(int(proc.name))
            for children in (proc / 'task').glob('*/children'):
                pending.extend(map(int, children.read_text().split()))
        except FileNotFoundError:
            continue
    pid, = found
    return os.pidfd_open(pid)


def run(binary: Path, root: Path, iteration: int, cleanup: ExitStack) -> None:
    def logs() -> set[Path]:
        return set((root / 'logs').glob('bctl-guest-nanos-manganese-*/console.log'))

    if logs():
        raise ValueError('unexpected existing guest console')
    with guest(binary, root, Image.NATIVE) as session, closing(journey.capture.Cdp.connect(session.endpoint)) as client:
        html = f'<!doctype html><link rel=icon href=data:,><title>session-{iteration}</title>'.encode()
        with journey.application('', assets={'/menu': ('text/html', html)}) as (url, _, _, _):
            target = client.send('Target.createTarget', {'url': 'about:blank'})['targetId']
            page = client.send('Target.attachToTarget', {'targetId': target, 'flatten': True})['sessionId']
            client.send('Page.enable', session=page)
            client.send('Page.navigate', {'url': url.replace('127.0.0.1', '100.96.0.1')}, session=page)
            client.wait_event('Page.loadEventFired', session=page, timeout=10)
            result = journey.text(client, page, """window.bytes=new Uint8Array(8*1024*1024);
                bytes.fill(77); document.title+' '+bytes[bytes.length-1]""")
            if result != f'session-{iteration} 77':
                raise ValueError('page did not serve and allocate the expected buffer')
            print(result, flush=True)
            vm = runner(root)
            cleanup.callback(os.close, vm)
            poll = select.poll()
            poll.register(vm, select.POLLIN)
            if poll.poll(0):
                raise ValueError('VM already stopped before session teardown')
    if not any(events & select.POLLIN for _, events in poll.poll(5000)):
        raise ValueError('VM survived session teardown')
    print('libkrun exited', flush=True)
    reply = subprocess.run([binary, 'status', '--json'], check=True, capture_output=True, timeout=30)
    if json.loads(reply.stdout).get('sessions') != []:
        raise ValueError('bctl retained the session')
    log, = logs()
    archived = log.rename(root / f'boot-{iteration}.log')
    verify(samples(archived))


def main() -> None:
    args = arguments(Path(__file__), __doc__)
    binary = args.binary.resolve(strict=True)
    with appliance(binary, args.runtime.resolve(strict=True), args.images.resolve(strict=True)) as root:
        for iteration in (1, 2):
            with ExitStack() as cleanup:
                run(binary, root, iteration, cleanup)


if __name__ == '__main__':
    try:
        journey.capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'reactor_session.py: {error}')
