"""Replay the release fixtures with just the ELF dependencies and embedded engine fonts."""
from collections import Counter
import os
from pathlib import Path
import re
import subprocess
import sys

import crawler
from crawler import SCRATCH, WPT, capture

LOADER = Path('/lib/ld-musl-x86_64.so.1')
BROWSER = SCRATCH / 'engine-page/browser/x86_64-unknown-linux-musl/release/manganese'
WORKER = SCRATCH / 'engine-page/charged/release/engine-page'


def libraries_for(executable: Path) -> set[Path]:
    listing = subprocess.check_output([LOADER, '--list', executable], env={}, text=True, timeout=10)
    return loader_files(listing)


def loader_files(listing: str) -> set[Path]:
    result = set()
    for line in listing.splitlines():
        match = re.fullmatch(r'\s*(?:\S+ => )?(/\S+) \(0x[0-9a-f]+\)', line)
        if not match:
            raise ValueError(f'unrecognized loader entry {line!r}')
        result.add(Path(os.path.normpath(match[1])))
    if LOADER not in result:
        raise ValueError('expected the musl loader')
    return result


def dependencies() -> set[Path]:
    result = libraries_for(WORKER)
    if not {'libweb-probe-local-page.so', 'liblagom-web.so.0', 'liblagom-gc.so.0', LOADER.name} <= {p.name for p in result}:
        raise ValueError('expected the local page with its own LibWeb and musl')
    if len({p.parent for p in result if p.name in {'liblagom-web.so.0', 'liblagom-gc.so.0'}}) != 1:
        raise ValueError('expected the paired LibWeb and LibGC build')
    return result


def replay(files: set[Path], executable: Path, *args: str) -> subprocess.CompletedProcess[str]:
    group = Path('/proc/self/cgroup').read_text().strip()
    if not re.fullmatch(r'0::/experimental/agent/[-_A-Za-z0-9]+', group):
        raise ValueError('use agent-admit with a 384 MiB leaf')
    leaf = Path('/sys/fs/cgroup') / group[4:]
    command = ['bwrap', '--die-with-parent', '--unshare-pid', '--unshare-ipc', '--clearenv',
               '--tmpfs', '/', '--proc', '/proc', '--dev', '/dev', '--tmpfs', '/tmp',
               '--chdir', '/', '--setenv', 'MANGANESE', str(BROWSER),
               '--setenv', 'MANGANESE_TEST_PROFILE', '/tmp/profile']
    limits = {leaf / name for name in ('memory.max', 'memory.swap.max', 'memory.peak')}
    for path in sorted(files | limits | {executable}):
        if not path.is_absolute() or not path.is_file():
            raise ValueError(f'expected regular file at {path}')
        command.extend(['--ro-bind', str(path), str(path)])
    command.extend(['--remount-ro', '/', '--', str(executable), *args])
    return subprocess.run(command, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=90)


def check(files: set[Path], executable: Path) -> None:
    missing = 'liblagom-web.so.0'
    negative = replay({path for path in files if path.name != missing}, WORKER)
    if negative.returncode != 127 or f'Error loading shared library {missing}:' not in negative.stdout:
        raise RuntimeError(f'unexpected result without LibWeb {negative.returncode}\n{negative.stdout[:500]}')
    print('expected loader failure without LibWeb', flush=True)
    frames = replay(files, WORKER)
    print(frames.stdout[-440:], flush=True)
    frames.check_returncode()
    if frames.stdout.count('Frame: 1920000 bytes') != 5 or 'Stop: acknowledged' not in frames.stdout:
        raise ValueError('missing sealed frames or worker acknowledgement')
    case = crawler.Journey.PASSIVE
    crawler.verify(replay(files, executable, *case.arguments()), case)


def main() -> None:
    parser = crawler.options(__doc__, 'Use the release host and worker and set LADYBIRD_ROOT to their checkout.',
                             Path(__file__))
    executable = crawler.parse(parser).crawler
    if not os.getenv('LADYBIRD_ROOT'):
        raise ValueError('set LADYBIRD_ROOT')
    build = Path(os.environ['LADYBIRD_ROOT']).resolve(strict=True) / 'Build/release'
    if (build / 'COMMIT').read_bytes().strip() != (WPT / 'ladybird.rev').read_bytes().strip():
        raise ValueError('wrong Ladybird build revision')
    libraries = dependencies()
    paths = {path: 'libraries' for path in libraries}
    for font in ['NotoEmoji.ttf', 'SerenitySans-Regular.ttf']:
        paths[build / 'share/Lagom/fonts' / font] = 'fonts'
    paths[BROWSER] = 'host'
    paths[WORKER] = 'worker'
    check(set(paths), executable)
    counts = Counter()
    sizes = Counter()
    for path, kind in sorted(paths.items()):
        size = path.stat().st_size
        print(kind, size, path)
        counts[kind] += 1
        sizes[kind] += size
    for kind in sorted(counts):
        print(kind, counts[kind], sizes[kind])
    print('regular files', len(paths), 'bytes', sizes.total())


if __name__ == '__main__':
    try:
        capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'closure.py: {error}')
