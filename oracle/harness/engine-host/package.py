"""Stage the observed host files for a second Shadowdriver run in an empty root."""

import argparse
import hashlib
import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import tempfile

import runtime

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / 'engine-closure'))
import run as closure


def stage(source: Path, logs: Path, work: Path) -> None:
    closure.verify(source)
    trace = closure.Trace()
    for log in sorted(logs.glob('*/trace.*')):
        with log.open() as lines:
            for line in lines:
                trace.record_file(line.rstrip())
    inputs = runtime.replacements(source)
    missing = inputs.keys() - (trace.executed.keys() | trace.mapped)
    if missing or not trace.executed[source / closure.HELPERS / 'ladybird-render']:
        raise ValueError(f'incomplete host trace, missing {sorted(missing)} or renderer')
    root = work / 'root'
    closure.reduce_tree(source, root, trace)
    for name in ('run', 'profile'):
        (root / name).mkdir(exist_ok=True)
    for dest, path in inputs.items():
        target = closure.inside(root, dest)
        if target.is_symlink() or not target.resolve().is_relative_to(root):
            raise ValueError(f'unexpected alias for {dest}')
        target.parent.mkdir(parents=True, exist_ok=True)
        target.unlink(missing_ok=True)
        with path.open('rb') as source_file, target.open('xb') as destination:
            shutil.copyfileobj(source_file, destination)
            os.fchmod(destination.fileno(), os.fstat(source_file.fileno()).st_mode & 0o777)
    files = sorted(path for path in root.rglob('*') if path.is_file() and not path.is_symlink())
    total = 0
    with (work / 'files.tsv').open('w') as out:
        out.write('bytes\tsha256\tpath\n')
        for path in files:
            with path.open('rb') as data:
                digest = hashlib.file_digest(data, 'sha256').hexdigest()
            size = path.stat().st_size
            total += size
            out.write(f'{size}\t{digest}\t/{path.relative_to(root)}\n')
    print('executables', ' '.join(sorted(path.name for path in trace.executed)))
    print('host runtime', len(files), 'files', total, 'bytes')


def main() -> None:
    parser = closure.capture.Parser(description=__doc__, allow_abbrev=False,
        formatter_class=argparse.RawDescriptionHelpFormatter, epilog=f"""Run under agent-admit and cpu-slot on Threadripper with the same
TMPDIR, LADYBIRD_ROOT, HOST_DRIVER and HOST_LIBS as the traced run.
  python3 -B oracle/harness/engine-host/package.py "$HOST_OBSERVE"

Use the last output line for HOST_RUNTIME and unset HOST_OBSERVE.
Ctrl-C discards incomplete output and exits by SIGINT (130). A second
Ctrl-C can interrupt cleanup. Rerun from the beginning.

{closure.capture.FOOTER}""")
    revision = hashlib.sha256(b''.join(Path(module).read_bytes() for module in (
        __file__, runtime.__file__, closure.__file__, closure.capture.__file__, closure.WPT / 'ladybird.rev'))).hexdigest()[:12]
    parser.add_argument('-v', '--version', action='version', version=f'%(prog)s 1 (source sha256 {revision})'
                        + ('\n' + closure.capture.FOOTER if sys.stdout.isatty() else ''))
    parser.add_argument('trace', type=Path, help='private trace directory from the host comparison')
    if not sys.argv[1:]:
        parser.print_help()
        parser.exit()
    logs = parser.parse_args().trace.resolve(strict=True)
    if socket.gethostname() != 'threadripper' or not all(os.getenv(key) for key in (
            'CPU_SLOT_COUNT', 'TMPDIR', 'LADYBIRD_ROOT', 'HOST_DRIVER', 'HOST_LIBS')):
        parser.error('missing host build paths or Threadripper slot')
    scratch = HERE.parents[2] / '.work/tmp'
    if os.environ['TMPDIR'] != str(scratch) or scratch not in logs.parents:
        parser.error('use the checkout scratch directory and a private trace within it')
    source = Path(os.environ['LADYBIRD_ROOT']).resolve(strict=True)
    with tempfile.TemporaryDirectory(dir=scratch, prefix='host-') as tmp:
        work = Path(tmp) / 'stage'
        work.mkdir()
        stage(source, logs, work)
        destination = Path(tmp).with_suffix('.runtime')
        work.rename(destination)
        print(destination / 'root')


if __name__ == '__main__':
    try:
        closure.capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'package.py: {error}')
