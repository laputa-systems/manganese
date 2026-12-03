"""Compile the Blink same-context script probe against pinned production GN flags."""

import argparse
import hashlib
import os
from pathlib import Path
import shlex
import signal
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'launch'))
from witness_signals import run_interruptible


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog='Ctrl-C stops the compiler and discards incomplete output.')
    parser.add_argument('--gn-output', type=Path, required=True)
    parser.add_argument('--cxx', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    output = args.output.resolve()
    gn_output = args.gn_output.resolve(strict=True)
    if output.is_relative_to(gn_output) or output.exists():
        parser.error('output must be new and outside the GN output')
    ninja = gn_output / 'obj/third_party/blink/renderer/core/core.ninja'
    with ninja.open('rb') as source:
        digest = hashlib.file_digest(source, 'sha256').hexdigest()
    if digest != '2a671cc3aa6125a83bc1d2bb8ffb25113fdc6b87a4953b4356d6f53215075400':
        raise ValueError(f'pinned Blink flags differ: {digest}')
    names = ('defines', 'include_dirs', 'cflags', 'cflags_cc')
    flags = {}
    for line in ninja.read_text().splitlines():
        for name in names:
            if line.startswith(name + ' = '):
                flags[name] = shlex.split(line.split(' = ', 1)[1])
    if flags.keys() != set(names):
        raise ValueError('incomplete Blink compiler flags')
    arguments = [flag for name in names for flag in flags[name]
                 if flag != '-DINSIDE_BLINK' and not flag.startswith('-fcrash-diagnostics-dir=')]
    source = Path(__file__).resolve().parent / 'script_probe.cc'
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='.blink-script-', dir=output.parent) as temporary:
        staged = Path(temporary) / 'probe.o'
        command = [str(args.cxx.absolute()), *arguments, '-c', str(source), '-o', str(staged)]
        process = subprocess.Popen(command, cwd=gn_output, start_new_session=True)
        try:
            status = process.wait()
        except BaseException:
            if process.poll() is None:
                try:
                    os.killpg(process.pid, signal.SIGTERM)
                except ProcessLookupError:
                    pass
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    try:
                        os.killpg(process.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                    process.wait()
            raise
        if status:
            raise subprocess.CalledProcessError(status, command)
        os.link(staged, output)
    print(f'Blink script probe compiled: {output}', flush=True)


if __name__ == '__main__':
    run_interruptible(main)
