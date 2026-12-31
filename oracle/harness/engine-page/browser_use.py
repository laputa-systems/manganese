"""Replay bctl's pinned browser-use checks against both Reactor guests.

Set BCTL_INTEROP to the bctl checkout with the client selector and the clients
installed by tests/interop/run.sh under .work/interop.
"""
from contextlib import contextmanager
from collections.abc import Iterator
import os
from pathlib import Path
import re
import selectors
import subprocess
import sys

import journey
from reactor_egress import arguments, guest
from reactor_rollback import Image, appliance


@contextmanager
def site(python: Path, fixture: Path) -> Iterator[int]:
    with subprocess.Popen([python, '-B', fixture], stdout=subprocess.PIPE, text=True) as server:
        try:
            with selectors.DefaultSelector() as events:
                events.register(server.stdout, selectors.EVENT_READ)
                if not events.select(15):
                    raise TimeoutError('interop site did not start')
            port = int(server.stdout.readline())
            if not 0 < port < 65536:
                raise ValueError('invalid interop port')
            yield port
        finally:
            server.terminate()
            try:
                server.wait(timeout=5)
            except subprocess.TimeoutExpired:
                server.kill()
                raise


def run(script: Path, description: str | None, client: str) -> None:
    args = arguments(script, description)
    binary = args.binary.resolve(strict=True)
    checkout = os.getenv('BCTL_INTEROP')
    if not checkout:
        raise ValueError('set BCTL_INTEROP to the prepared bctl checkout')
    source = Path(checkout).resolve(strict=True) / 'tests/interop'
    tools = source.parents[1] / '.work/interop'
    python = tools / 'venv/bin/python'
    failed = []
    with appliance(binary, args.runtime.resolve(strict=True), args.images.resolve(strict=True)) as root:
        for image in Image:
            print(client, image, flush=True)
            with site(python, source / 'fixture.py') as port, guest(binary, root, image) as session:
                scratch = root / session.name
                scratch.mkdir(mode=0o700)
                endpoint = scratch / 'endpoint'
                endpoint.write_text(session.endpoint, encoding='ascii')
                short = Path(os.environ['BCTL_HOME']) / session.name
                env = dict(os.environ, BCTL=str(binary), BCTL_IMAGE=image.value, TMPDIR=str(short),
                           AGENT_BROWSER=str(tools / 'agent-browser/bin/agent-browser'), FIXTURE_LAN_HOST='127.0.0.1',
                           HOME=str(short), PYTHONDONTWRITEBYTECODE='1')
                env.pop('PYTHONPATH', None)
                command = [python, '-B', source / 'checks.py', session.name, endpoint, str(port), client]
                try:
                    result = subprocess.run(command, env=env, timeout=600, capture_output=True, text=True)
                    for line in result.stdout.splitlines():
                        if line.startswith(('PASS ', 'FAIL ', 'NOTE ')):
                            print(line, flush=True)
                    if result.returncode:
                        failed.append(image)
                        print(image, 'client exit', result.returncode, flush=True)
                        for line in result.stderr.splitlines()[-5:]:
                            print(re.sub(r'[A-Za-z0-9_-]+\.localhost', '<guest>.localhost',
                                         line.replace(session.endpoint, '<endpoint>'))[:220], flush=True)
                finally:
                    endpoint.unlink()
            print(image, 'session removed', flush=True)
    if failed:
        raise ValueError(f'{client} failed on {", ".join(failed)}')


def main() -> None:
    run(Path(__file__), __doc__, 'browser-use')


if __name__ == '__main__':
    try:
        journey.capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'browser_use.py: {error}')
