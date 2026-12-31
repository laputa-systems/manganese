"""Check explicit browser rollback with two disposable Reactor profile disks."""
import argparse
from contextlib import closing, contextmanager
from collections.abc import Iterator
from enum import StrEnum
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
from urllib.parse import urlsplit

import journey


class Image(StrEnum):
    CONTROL = 'nanos-hydrogen'
    NATIVE = 'nanos-manganese'

    def disk(self, home: Path) -> Path:
        name = 'nanos-profile.img' if self is Image.CONTROL else 'nanos-manganese-profile.img'
        return home / 'profiles' / self.value / name


def digest(path: Path) -> str:
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


@contextmanager
def appliance(binary: Path, runtime: Path, images: Path) -> Iterator[Path]:
    with tempfile.TemporaryDirectory(prefix='rollback-') as directory:
        root = Path(directory)
        home = Path.home() / '.s' / root.name
        # bctl issues per-session .localhost names. Resolve only the current one inside this namespace.
        os.unshare(os.CLONE_NEWNS)
        subprocess.run(['mount', '--make-rprivate', '/'], timeout=5, check=True)
        hosts = root / 'hosts'
        hosts.write_text('127.0.0.1 localhost\n', encoding='ascii')
        subprocess.run(['mount', '--bind', hosts, '/etc/hosts'], timeout=5, check=True)
        (root / 'runtime').mkdir()
        (root / 'runtime/nanos').symlink_to(runtime)
        (root / 'images').mkdir()
        files = [image + suffix for image in Image for suffix in ('.img', '.kernel.img', '.profile.img')]
        archive = root / 'kit.tar'
        subprocess.run(['tar', '-Scf', archive, '-C', images, *files], timeout=90, check=True)
        subprocess.run(['tar', '-xf', archive, '-C', root / 'images'], timeout=90, check=True)
        archive.unlink()
        print('bctl', digest(binary), 'runtime', digest(runtime / 'nanos-krun'), flush=True)
        for name in files:
            print(name, digest(root / 'images' / name), flush=True)
        home.symlink_to(root)
        try:
            os.environ.update(BCTL_HOME=str(home), BCTL_RUNTIME='nanos',
                              SHADOWDRIVER_CHROMIUM_BINARY='/nonexistent/native-browser')
            with subprocess.Popen([binary, 'daemon'], stdout=subprocess.DEVNULL) as daemon:
                try:
                    deadline = time.monotonic() + 15
                    while not (root / 'bctl.sock').is_socket():
                        if daemon.poll() is not None or time.monotonic() >= deadline:
                            raise RuntimeError('isolated bctl daemon failed to start')
                        time.sleep(.05)
                    yield root
                finally:
                    daemon.terminate()
                    try:
                        daemon.wait(timeout=20)
                    except subprocess.TimeoutExpired:
                        daemon.kill()
                        raise
        finally:
            home.unlink()


def exercise(binary: Path, home: Path, url: str) -> None:
    def call(verb: str, *flags: str, mismatch: bool = False) -> dict[str, object]:
        result = subprocess.run([binary, verb, *flags, '--json'], capture_output=True, timeout=180)
        if mismatch:
            reply = json.loads(result.stdout)
            error = reply.get('error') if isinstance(reply, dict) else None
            if result.returncode != 1 or not isinstance(error, dict) or error.get('code') != 'START_FAILED':
                raise ValueError(f'expected START_FAILED, got exit {result.returncode}, {result.stdout[:250]!r}')
            return {}
        if result.returncode:
            raise RuntimeError(f'bctl {verb} failed: {result.stderr[:250]!r} {result.stdout[:250]!r}')
        response = json.loads(result.stdout)
        if not isinstance(response, dict):
            raise ValueError(f'invalid bctl {verb} response')
        return response

    def sessions(response: dict[str, object]) -> list[dict[str, object]]:
        rows = response.get('sessions')
        if not isinstance(rows, list) or not all(isinstance(row, dict) for row in rows):
            raise ValueError('invalid bctl session list')
        return rows

    def boot(image: Image, profile: Image) -> None:
        name = 'seed' if profile not in seeded else 'rollback'
        flags = ['--image', image.value, '--adblock', 'off'] if image is Image.NATIVE else []
        mismatch = image is not profile
        try:
            response = call('up', name, '--profile', profile.value, '--headless',
                            '--allow-private', '100.96.0.1/32', *flags, mismatch=mismatch)
            if mismatch:
                if any(row.get('state') == 'ready' for row in sessions(call('status'))):
                    raise ValueError('startup refusal left a running browser')
                print('rejected', image, 'on', profile, flush=True)
                return
            session, = sessions(response)
            if session.get('state') != 'ready' or session.get('image') != image:
                raise ValueError('unexpected browser or session state')
            endpoint = call('cdp-url', name).get('url')
            if not isinstance(endpoint, str):
                raise ValueError('missing bctl CDP URL')
            try:
                host = urlsplit(endpoint).hostname
                if not host or not host.endswith('.localhost') or not host.removesuffix('.localhost').isalnum():
                    raise ValueError('unexpected bctl CDP hostname')
                (home / 'hosts').write_text(f'127.0.0.1 localhost {host}\n', encoding='ascii')
                with closing(journey.capture.Cdp.connect(endpoint)) as client, journey.capture.visit(client, url) as page:
                    read = "(localStorage.getItem('browser') || 'empty') + '|' + document.cookie"
                    actual = journey.text(client, page, read)
                    marker = f'{image}|backend={image}'
                    expected_marker = 'empty|' if image not in seeded else marker
                    if actual != expected_marker:
                        raise ValueError(f'{image} expected {expected_marker}, found {actual!r}')
                    if actual == 'empty|':
                        script = (f"localStorage.setItem('browser', '{image}'); "
                                  f"document.cookie = 'backend={image}; Max-Age=86400; SameSite=Lax; Path=/'; " + read)
                        if journey.text(client, page, script) != marker:
                            raise ValueError(f'{image} did not save the marker')
                        seeded.add(image)
                    print(image, 'read', actual, flush=True)
            finally:
                call('cdp-revoke', name, '--url', endpoint)
        finally:
            if sessions(call('status')):
                call('down', name)
                call('rm', name)
            if sessions(call('status')):
                raise ValueError('session retained after removal')

    seeded: set[Image] = set()
    previous: dict[Image, str] = {}
    for image, profile in [
        (Image.CONTROL, Image.CONTROL), (Image.NATIVE, Image.NATIVE),
        (Image.NATIVE, Image.CONTROL), (Image.CONTROL, Image.NATIVE),
        (Image.CONTROL, Image.CONTROL), (Image.NATIVE, Image.NATIVE),
    ]:
        boot(image, profile)
        for owner in Image:
            disk = owner.disk(home)
            if owner not in seeded:
                if disk.exists():
                    raise ValueError(f'{owner} disk created before first boot')
                continue
            if disk.is_symlink() or not disk.is_file():
                raise ValueError(f'missing regular {owner} disk')
            current = digest(disk)
            if (image is not owner or image is not profile) and previous[owner] != current:
                raise ValueError(f'inactive {owner} disk changed')
            previous[owner] = current
            print(owner, 'disk', current, flush=True)
        if len(previous) == 2 and Image.CONTROL.disk(home).samefile(Image.NATIVE.disk(home)):
            raise ValueError('both browsers used one disk')
    print('separate profile markers, unchanged inactive disks, explicit failure and rollback passed', flush=True)


def main() -> None:
    parser = journey.capture.Parser(description=__doc__, allow_abbrev=False,
        formatter_class=argparse.RawDescriptionHelpFormatter, epilog=f"""Use checkout TMPDIR on Threadripper.
agent-admit --memory-max 4G -- cpu-slot run --cpus 3 -- unshare -Urnm python3 -B oracle/harness/engine-page/reactor_rollback.py BCTL RUNTIME IMAGES
Run only in a new network namespace. Exit 1 on failure and 2 for invalid arguments.
Ctrl-C cancels the trial (130). Discard partial results and repeat from the beginning.
{journey.capture.FOOTER}""")
    parser.add_argument('binary', type=Path, help='bctl executable')
    parser.add_argument('runtime', type=Path, help='directory containing nanos-krun')
    parser.add_argument('images', type=Path, help='directory with both built image triples')
    version = f'%(prog)s 1 (source sha256 {digest(Path(__file__))[:12]})'
    parser.add_argument('-v', '--version', action='version',
                        version=version + ('\n' + journey.capture.FOOTER if sys.stdout.isatty() else ''))
    if not sys.argv[1:]:
        parser.print_help()
        return
    args = parser.parse_args()
    if not os.getenv('TMPDIR') or not os.getenv('CPU_SLOT_COUNT'):
        parser.error('set TMPDIR to checkout scratch and use cpu-slot')
    journey.prepare_loopback()
    binary = args.binary.resolve(strict=True)
    with appliance(binary, args.runtime.resolve(strict=True), args.images.resolve(strict=True)) as home:
        with journey.application('', assets={'/menu': ('text/html', b'<!doctype html><link rel=icon href=data:,><title>Disk</title>')}) as (url, _, _, _):
            exercise(binary, home, url.replace('127.0.0.1', '100.96.0.1'))


if __name__ == '__main__':
    try:
        journey.capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'reactor_rollback.py: {error}')
