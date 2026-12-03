"""Build a Rust/V8 smoke with flags and native inputs from a pinned GN build."""

import argparse
from pathlib import Path
import os
import re
import shlex
import signal
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'launch'))
from witness_signals import run_interruptible


def run(command: list[str], *, cwd: Path | None = None, capture: bool = False,
        env: dict[str, str] | None = None) -> subprocess.CompletedProcess[str]:
    process = subprocess.Popen(command, cwd=cwd, stdout=subprocess.PIPE if capture else None,
                               stderr=subprocess.PIPE if capture else None, text=True,
                               start_new_session=True, env=env)
    try:
        stdout, stderr = process.communicate()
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
    if process.returncode:
        raise subprocess.CalledProcessError(process.returncode, command, output=stdout, stderr=stderr)
    return subprocess.CompletedProcess(command, process.returncode, stdout, stderr)


def read_flags(path: Path, names: tuple[str, ...]) -> dict[str, list[str]]:
    values = {}
    for line in path.read_text().splitlines():
        for name in names:
            if line.startswith(name + ' = '):
                if name in values:
                    raise ValueError(f'duplicate {name} in {path}')
                values[name] = shlex.split(line.split(' = ', 1)[1])
    if values.keys() != set(names):
        raise ValueError(f'missing flags in {path}: {set(names) - values.keys()}')
    return values


def executable(path: Path) -> Path:
    path = path.absolute()
    if not path.is_file() or not os.access(path, os.X_OK):
        raise ValueError(f'not an executable: {path}')
    return path


def verify_elf(headers: str, program: str, dynamic: str) -> None:
    needed = re.findall(r'\(NEEDED\).*?\[([^]]+)\]', dynamic)
    if not re.search(r'Type:\s+DYN\b', headers):
        raise ValueError('smoke is not an ELF dynamic PIE')
    if '[Requesting program interpreter: /lib/ld-musl-x86_64.so.1]' not in program:
        raise ValueError('smoke does not use the required musl interpreter')
    if needed != ['libc.musl-x86_64.so.1']:
        raise ValueError(f'smoke has unexpected runtime libraries: {needed}')


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog='Ctrl-C stops the active child and discards incomplete outputs.')
    parser.add_argument('--gn-output', type=Path, required=True, help='pinned v8-monolith GN output')
    parser.add_argument('--output', type=Path, required=True, help='new output directory outside the GN output')
    parser.add_argument('--cxx', type=Path, required=True, help='pinned Chromium clang++ executable')
    parser.add_argument('--rustc', type=Path, help='pinned Rust compiler for the musl target')
    parser.add_argument('--archive', type=Path, help='retained V8 monolith static archive')
    parser.add_argument('--link-response', type=Path, help='verified native link inputs in clang++ driver response format')
    parser.add_argument('--readelf', type=Path, help='ELF inspection executable')
    parser.add_argument('--compile-only', action='store_true', help='compile the bridge without claiming a link or runtime pass')
    args = parser.parse_args()
    if args.compile_only and any((args.rustc, args.archive, args.link_response, args.readelf)):
        parser.error('--compile-only does not accept link inputs')
    if not args.compile_only and not all((args.rustc, args.archive, args.link_response, args.readelf)):
        parser.error('linking requires --rustc, --archive, --link-response and --readelf')
    gn_output = args.gn_output.resolve(strict=True)
    output = args.output.resolve()
    if output.is_relative_to(gn_output):
        parser.error('output must not be inside the GN build directory')
    configuration = (gn_output / 'args.gn').read_text()
    for setting in ('v8_monolithic = true', 'v8_use_external_startup_data = false',
                    'is_component_build = false', 'is_musl = true'):
        if setting not in configuration.splitlines():
            parser.error(f'GN output is missing {setting!r}')
    names = ('defines', 'include_dirs', 'cflags', 'cflags_cc')
    flags = read_flags(gn_output / 'obj/v8/regexp_fuzzer.ninja', names)
    monolith = read_flags(gn_output / 'obj/v8/v8_monolith.ninja', ('defines', 'include_dirs'))
    missing_defines = set(monolith['defines']) - set(flags['defines'])
    if missing_defines:
        raise ValueError(f'V8 embedder is missing monolith defines: {sorted(missing_defines)}')
    sensitive = ('-DV8_', '-DCPPGC_')
    extra_abi = {flag for flag in flags['defines'] if flag.startswith(sensitive)} - set(monolith['defines'])
    if extra_abi:
        raise ValueError(f'V8 embedder has extra ABI defines: {sorted(extra_abi)}')
    if output.exists():
        parser.error('output already exists; choose a new directory')
    output.parent.mkdir(parents=True, exist_ok=True)
    cxx = executable(args.cxx)
    source = Path(__file__).resolve().parent
    compile_flags = [flag for name in names for flag in flags[name]
                     if not flag.startswith('-fcrash-diagnostics-dir=')]
    archive = args.archive.resolve(strict=True) if args.archive else None
    response = args.link_response.resolve(strict=True) if args.link_response else None
    rustc = executable(args.rustc) if args.rustc else None
    readelf = executable(args.readelf) if args.readelf else None
    with tempfile.TemporaryDirectory(prefix='.v8-embed-', dir=output.parent) as temporary:
        stage = Path(temporary)
        bridge = stage / 'bridge.o'
        run([str(cxx), *compile_flags, '-c', str(source / 'bridge.cc'), '-o', str(bridge)], cwd=gn_output)
        if args.compile_only:
            os.rename(stage, output)
            print(f'compiled bridge: {output / "bridge.o"}', flush=True)
            return
        binary = stage / 'v8-embed-smoke'
        run([str(rustc), '--edition=2024', '--target=x86_64-unknown-linux-musl',
             '-C', 'target-feature=-crt-static', '-C', f'linker={cxx}',
             '-C', f'link-arg={bridge}', '-C', f'link-arg={archive}',
             '-C', f'link-arg=@{response}', str(source / 'smoke.rs'), '-o', str(binary)], cwd=gn_output)
        headers = run([str(readelf), '-h', str(binary)], capture=True).stdout
        program = run([str(readelf), '-l', str(binary)], capture=True).stdout
        dynamic = run([str(readelf), '-d', str(binary)], capture=True).stdout
        verify_elf(headers, program, dynamic)
        env = dict(os.environ)
        env.pop('MANGANESE_V8_SNAPSHOT', None)
        run([str(binary)], env=env)
        os.rename(stage, output)
        print(f'linked and ran musl PIE: {output / "v8-embed-smoke"}', flush=True)


if __name__ == '__main__':
    run_interruptible(main)
