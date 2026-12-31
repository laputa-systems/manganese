"""Verify the shared renderer ceiling and replacement page after a Reactor pool kill."""
from pathlib import Path
import subprocess
import sys
import time

import journey
import pool
from cdp import CdpError
from reactor_egress import arguments
from reactor_pressure import Trial, evidence, tab, trial
from reactor_rollback import appliance


def load(client: journey.capture.Cdp) -> list[str]:
    initial = pool.initial_session(client)
    pages = [tab(client) for _ in range(6)]
    # The initial page holds shared startup charges. Allocate only in its six siblings.
    for count in range(1, 13):
        for _, page in pages:
            try:
                value = journey.text(client, page, 'String((window.buffers ||= []).push(new Uint8Array(4*1024*1024).fill(7)))')
            except CdpError as error:
                if not error.renderer_disconnected:
                    raise
                if journey.text(client, initial, 'String(6*7)') != '42':
                    raise ValueError('initial page stopped answering')
                print('allocation interrupted in round', count, flush=True)
                return [target for target, _ in pages]
            if value != str(count):
                raise ValueError('renderer did not retain its allocation')
    raise ValueError('shared limit did not interrupt the workload')


def exhaust(client: journey.capture.Cdp) -> None:
    load(client)


def recover(client: journey.capture.Cdp) -> None:
    for target in load(client):
        if client.send('Target.closeTarget', {'targetId': target}).get('success') is not True:
            raise ValueError('target close failed')
    # CDP acknowledges removal from the registry before worker cleanup.
    deadline = time.monotonic() + 2
    remaining = client.send('Target.getTargets')
    if len(remaining['targetInfos']) != 1:
        raise ValueError('closed target retained in registry')
    refused = 0
    while True:
        try:
            target = client.send('Target.createTarget', {'url': 'about:blank'})['targetId']
            break
        except CdpError as error:
            if not error.target_budget_exhausted:
                raise
            if time.monotonic() >= deadline or client.send('Target.getTargets') != remaining:
                raise
            refused += 1
            time.sleep(0.01)
    print('temporary admission refusals during cleanup', refused, flush=True)
    page = client.send('Target.attachToTarget', {'targetId': target, 'flatten': True})['sessionId']
    if journey.text(client, page, 'String(19+23)') != '42':
        raise ValueError('replacement page did not answer')
    client.send('Target.closeTarget', {'targetId': target})
    print('replacement page answered after closing all six targets', flush=True)


def main() -> None:
    args = arguments(Path(__file__), __doc__)
    binary = args.binary.resolve(strict=True)
    with appliance(binary, args.runtime.resolve(strict=True), args.images.resolve(strict=True)) as root:
        log = trial(binary, root, exhaust)
        evidence(log, Trial.POOL)
        log.rename(root / 'pressure.log')
        evidence(trial(binary, root, recover), Trial.RECOVERY)


if __name__ == '__main__':
    try:
        journey.capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'reactor_aggregate.py: {error}')
