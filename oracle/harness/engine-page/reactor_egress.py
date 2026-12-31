"""Verify bctl host name resolution, policy denial and relay loss inside both Reactor appliances."""
import argparse
from collections.abc import Iterator
from contextlib import closing, contextmanager
from dataclasses import dataclass, field
from enum import Enum, auto
import json
import os
from pathlib import Path
import re
import subprocess
import sys
from urllib.parse import urlsplit

import journey
from reactor_rollback import Image, appliance, digest


class RelayRecord(Enum):
    TRANSFER = auto()
    LOOPBACK_REFUSAL = auto()


def supervisor_record(line: str, port: int) -> RelayRecord | None:
    # bctl 812462e7d emits relay records only in the supervisor log.
    prefix = 'bctl-nanos-vm: egress to '
    if re.fullmatch(prefix + rf'orders\.test:{port}: [1-9]\d* bytes sent, [1-9]\d* received', line):
        return RelayRecord.TRANSFER
    if line == prefix + f'Name("denied.test", {port}) refused: 127.0.0.1 is not a public address':
        return RelayRecord.LOOPBACK_REFUSAL
    return None


@dataclass(frozen=True)
class Guest:
    name: str
    files: Path
    endpoint: str = field(repr=False)


@contextmanager
def guest(binary: Path, root: Path, image: Image, *, grant_input_bin: bool = False,
          keep_session: bool = False, headed: bool = False) -> Iterator[Guest]:
    name = 'guest-' + image.value

    def call(verb: str, *flags: str) -> dict[str, object]:
        result = subprocess.run([binary, verb, name, *flags, '--json'], capture_output=True, timeout=180)
        if result.returncode:
            raise RuntimeError(f'bctl {verb} failed with status {result.returncode}')
        response = json.loads(result.stdout)
        if not isinstance(response, dict):
            raise ValueError(f'invalid bctl {verb} reply')
        return response

    flags = ['--image', image.value, '--adblock', 'off'] if image is Image.NATIVE else []
    if grant_input_bin:
        flags.append('--grant-input-bin')
    cleanup = [('down',), ('rm',)]
    try:
        mode = '--headed' if headed else '--headless'
        sessions = call('up', '--profile', name, mode, '--allow-private', '100.96.0.1/32', *flags).get('sessions')
        if not isinstance(sessions, list) or len(sessions) != 1 or not isinstance(sessions[0], dict):
            raise ValueError('expected one guest')
        if sessions[0].get('state') != 'ready' or sessions[0].get('image') != image:
            raise ValueError(f'wrong appliance for {image}')
        endpoint = call('cdp-url').get('url')
        if not isinstance(endpoint, str):
            raise ValueError('missing CDP endpoint')
        cleanup.insert(0, ('cdp-revoke', '--url', endpoint))
        host = urlsplit(endpoint).hostname
        if not host or not host.endswith('.localhost') or not host.removesuffix('.localhost').isalnum():
            raise ValueError('invalid CDP host')
        (root / 'hosts').write_text(f'127.0.0.1 localhost {host} denied.test\n100.96.0.1 orders.test\n', encoding='ascii')
        yield Guest(name, root / 'files' / name, endpoint)
        if keep_session:
            cleanup.remove(('rm',))
    finally:
        primary = sys.exception()
        failures = []
        for command in cleanup:
            try:
                call(*command)
            except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
                failures.append(error)
                print(f'{name} cleanup {command[0]}: {error}', file=sys.stderr)
        if failures and primary is None:
            raise RuntimeError(f'{name} cleanup failed') from failures[0]


def trial(binary: Path, root: Path, image: Image) -> None:
    with guest(binary, root, image) as session, closing(journey.capture.Cdp.connect(session.endpoint)) as client:
        port = routes(client, root, image)
    log, = (root / 'logs').glob(f'bctl-guest-{image.value}-*/supervisor.log')
    lines = log.read_text(encoding='utf-8').splitlines()
    records = set()
    for line in lines:
        if record := supervisor_record(line, port):
            records.add(record)
            print(image, line, flush=True)
    if records != set(RelayRecord):
        raise ValueError(f'missing host resolution or denial evidence for {image}')


def routes(client: journey.capture.Cdp, root: Path, image: Image) -> int:
    def denied(destination: str, reason: str) -> None:
        try:
            with journey.capture.visit(client, destination):
                raise ValueError(f'forbidden navigation succeeded: {destination}')
        except journey.capture.NavigationError as error:
            print(image, destination, error.reason, flush=True)
            if error.cleanup_failed or error.reason != reason:
                raise

    page = b'<!doctype html><link rel=icon href=data:,><title>Allowed</title>'
    with journey.application('', assets={'/menu': ('text/html', page)}) as (url, requests, _, _):
        port = urlsplit(url).port
        if port is None:
            raise ValueError('missing HTTP port')
        literal = f'http://100.96.0.1:{port}/menu'
        for allowed in (f'http://orders.test:{port}/menu', literal):
            with journey.capture.visit(client, allowed) as tab:
                if journey.text(client, tab, 'document.title') != 'Allowed':
                    raise ValueError('unexpected response')
            journey.expect_paths(requests, '/menu')
            print(image, allowed, 'Allowed', flush=True)
        denied(f'http://denied.test:{port}/menu', 'net::ERR_SOCKS_CONNECTION_FAILED')
        relay, = (root / 'ns').glob('*/vsock.sock_1080')
        if not relay.is_socket() or relay.is_symlink():
            raise ValueError('missing appliance relay socket')
        # Removing only the fixture listener path leaves the independent guest CDP channel live.
        relay.unlink()
        denied(literal + '?stopped', 'net::ERR_CONNECTION_RESET')
    if not requests.empty():
        raise ValueError(f'unexpected origin request: {requests.get_nowait()}')
    return port


def arguments(script: Path, description: str | None) -> argparse.Namespace:
    parser = journey.capture.Parser(description=description, allow_abbrev=False,
        formatter_class=argparse.RawDescriptionHelpFormatter, epilog=f"""Use checkout TMPDIR on Threadripper.
agent-admit --memory-max 4G -- cpu-slot run --cpus 3 -- unshare -Urnm python3 -B oracle/harness/engine-page/{script.name} BCTL RUNTIME IMAGES
The fixture uses a private bctl home, temporary image copies and loopback only.
Exit 1 on failure and 2 for invalid arguments. Ctrl-C cancels the trial (130).
Discard partial results and repeat from the beginning.
{journey.capture.FOOTER}""")
    parser.add_argument('binary', type=Path, help='bctl executable')
    parser.add_argument('runtime', type=Path, help='directory containing nanos-krun')
    parser.add_argument('images', type=Path, help='directory with both built image triples')
    version = f'%(prog)s 1 (source sha256 {digest(script)[:12]})'
    parser.add_argument('-v', '--version', action='version',
                        version=version + ('\n' + journey.capture.FOOTER if sys.stdout.isatty() else ''))
    if not sys.argv[1:]:
        parser.print_help()
        parser.exit()
    args = parser.parse_args()
    if not os.getenv('TMPDIR') or not os.getenv('CPU_SLOT_COUNT'):
        parser.error('set TMPDIR to checkout scratch and use cpu-slot')
    journey.prepare_loopback()
    return args


def main() -> None:
    args = arguments(Path(__file__), __doc__)
    binary = args.binary.resolve(strict=True)
    with appliance(binary, args.runtime.resolve(strict=True), args.images.resolve(strict=True)) as root:
        for image in Image:
            trial(binary, root, image)
    print('both guest backends respected the host resolver, policy and relay loss', flush=True)


if __name__ == '__main__':
    try:
        journey.capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'reactor_egress.py: {error}')
