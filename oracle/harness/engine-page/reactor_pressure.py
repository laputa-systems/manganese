"""Check that only the over-budget page dies in a native Reactor appliance."""
from collections.abc import Callable
from contextlib import closing
from dataclasses import dataclass
from enum import Enum
from pathlib import Path
import subprocess
import sys

import journey
import pool
from reactor_egress import arguments, guest
from reactor_rollback import Image, appliance
from reactor_session import MIB, Phase, samples, verify


class Trial(Enum):
    """Number of page groups still present when the supervisor samples them."""
    PAGE = 3
    POOL = 7
    RECOVERY = 1


@dataclass(frozen=True)
class Pressure:
    peak: int
    populated: int
    maximum: int
    oom: int
    killed: int
    groups: int

    @classmethod
    def parse(cls, name: str, fields: list[str]) -> 'Pressure':
        limit, swap, grouped, peak, *events = fields
        parent = name == 'renderers'
        if not parent and not name.startswith('page-'):
            raise ValueError('unknown renderer domain')
        if int(limit) != (256 if parent else 64) * MIB or swap != '0' or grouped != str(int(not parent)):
            raise ValueError('unexpected renderer configuration')
        if events[::2] != ['populated', 'frozen', 'low', 'high', 'max', 'oom', 'oom_kill', 'oom_group_kill']:
            raise ValueError('invalid renderer events')
        populated, frozen, low, high, maximum, oom, killed, groups = map(int, events[1::2])
        if frozen or low or high or populated not in (0, 1) or not 0 < int(peak) <= int(limit):
            raise ValueError('unexpected renderer state')
        return cls(int(peak), populated, maximum, oom, killed, groups)


def evidence(log: Path, test: Trial) -> None:
    verify(samples(log))
    rows: dict[tuple[Phase, str], Pressure] = {}
    counts = {}
    for line in log.read_text(encoding='utf-8', errors='replace').splitlines():
        if line.startswith('pressure '):
            _, stage, name, *fields = line.split()
            key = Phase(stage), name
            if key in rows:
                raise ValueError('duplicate renderer record')
            rows[key] = Pressure.parse(name, fields)
        elif line.startswith('leaves '):
            _, stage, count = line.split()
            phase = Phase(stage)
            if phase in counts:
                raise ValueError('duplicate renderer count')
            counts[phase] = int(count)
        else:
            continue
        print(line, flush=True)
    if counts != {Phase.LIVE: test.value, Phase.STOPPED: 0}:
        raise ValueError('wrong page count or groups survived browser shutdown')
    live = rows.pop((Phase.LIVE, 'renderers'), None)
    stopped = rows.pop((Phase.STOPPED, 'renderers'), None)
    if not live or not stopped or len(rows) != test.value or any(phase is Phase.STOPPED for phase, _ in rows):
        raise ValueError('missing renderer evidence')
    deaths = live.groups
    if not 1 <= deaths <= 6 or (test is Trial.PAGE and deaths != 1):
        raise ValueError('unexpected renderer group kill count')
    for state in (live, stopped):
        if state.maximum <= 0 or (state.oom, state.killed, state.groups) != (deaths, deaths, deaths):
            raise ValueError('pool kill and OOM counters disagree')
    if not live.populated or stopped.populated or stopped.peak != live.peak:
        raise ValueError('unexpected pool state during shutdown')
    if sum(1 - page.populated for page in rows.values()) != (0 if test is Trial.RECOVERY else deaths):
        raise ValueError('renderer membership does not account for the pool kills')
    for page in rows.values():
        if page.killed != 1 - page.populated or page.groups != page.killed:
            raise ValueError('page kill counters disagree with membership')
        if not page.populated and test is Trial.PAGE:
            if page.peak != 64 * MIB or page.maximum <= 0 or page.oom != 1:
                raise ValueError('individual page limit did not bind')
        elif page.peak >= 64 * MIB or page.maximum or page.oom:
            raise ValueError('unexpected individual page pressure')
    if (live.peak == 256 * MIB) != (test is not Trial.PAGE):
        raise ValueError('wrong limiting domain')


def trial(binary: Path, root: Path, exercise: Callable[[journey.capture.Cdp], None]) -> Path:
    with guest(binary, root, Image.NATIVE) as session, closing(journey.capture.Cdp.connect(session.endpoint)) as client:
        exercise(client)
    log, = (root / 'logs').glob('bctl-guest-nanos-manganese-*/console.log')
    return log


def tab(client: journey.capture.Cdp) -> tuple[str, str]:
    target = client.send('Target.createTarget', {'url': 'about:blank'})['targetId']
    session = client.send('Target.attachToTarget', {'targetId': target, 'flatten': True})['sessionId']
    if journey.text(client, session, 'String(42)') != '42':
        raise ValueError('new page did not answer')
    return target, session


def individual(client: journey.capture.Cdp) -> None:
    initial = pool.initial_session(client)
    _, sibling = tab(client)
    _, victim = tab(client)
    pool.exhaust(client, victim, 60)
    for page in (initial, sibling):
        if journey.text(client, page, 'String(6*7)') != '42':
            raise ValueError('sibling stopped answering after page exhaustion')
    print('both siblings answered after renderer death', flush=True)


def main() -> None:
    args = arguments(Path(__file__), __doc__)
    binary = args.binary.resolve(strict=True)
    with appliance(binary, args.runtime.resolve(strict=True), args.images.resolve(strict=True)) as root:
        evidence(trial(binary, root, individual), Trial.PAGE)


if __name__ == '__main__':
    try:
        journey.capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'reactor_pressure.py: {error}')
