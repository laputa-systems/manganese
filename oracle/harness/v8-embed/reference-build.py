"""Link the Rust/V8 smoke against pinned production Chromium objects, for early evidence only."""

import argparse
import hashlib
import os
from pathlib import Path
import shlex
import tempfile

from build import executable, read_flags, run, run_interruptible, verify_elf


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog='Ctrl-C stops the active child and discards incomplete outputs.')
    parser.add_argument('--gn-output', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--cxx', type=Path, required=True)
    parser.add_argument('--rustc', type=Path, required=True)
    parser.add_argument('--readelf', type=Path, required=True)
    parser.add_argument('--static-unwind', type=Path, required=True)
    args = parser.parse_args()
    out = args.gn_output.resolve(strict=True)
    output = args.output.resolve()
    if output.is_relative_to(out) or output.exists():
        parser.error('output must be a new directory outside the GN output')
    expected = {
        'args.gn': 'decfbfc4c83745b54a702f1bb39a2c9565dd4d768c815f4ba7426a651c2963ba',
        'obj/v8/regexp_fuzzer.ninja': '8bd269fc80bd451b30435a1218521bb99398f3a974b4364ba856395f5babb563',
        'obj/chrome/chrome_initial.ninja': 'aa9c208592fe365b6ff45a8d9adfc49c4a05539f3550fce4612e32b2a55da987',
        'snapshot_blob.bin': '29b7cc93dff5d6a695fac6fd97cc4e412dbb225bc338618b1beb7d9b9774e69e',
    }
    for relative, digest in expected.items():
        with (out / relative).open('rb') as stream:
            actual = hashlib.file_digest(stream, 'sha256').hexdigest()
        if actual != digest:
            raise ValueError(f'pinned production input differs: {relative}: {actual}')
    snapshot = (out / 'snapshot_blob.bin').resolve(strict=True)
    configuration = (out / 'args.gn').read_text().splitlines()
    if 'is_musl = true' not in configuration or 'is_component_build = false' not in configuration:
        parser.error('the reference output is not a non-component musl build')
    names = ('defines', 'include_dirs', 'cflags', 'cflags_cc')
    flags = read_flags(out / 'obj/v8/regexp_fuzzer.ninja', names)
    if '-DV8_USE_EXTERNAL_STARTUP_DATA' not in flags['defines']:
        parser.error('the reference build does not use the expected external snapshot')
    lines = (out / 'obj/chrome/chrome_initial.ninja').read_text().splitlines()
    link_vars = {}
    edge = None
    for index, line in enumerate(lines):
        if line.startswith('build ./chrome: link '):
            edge = line
            for variable in lines[index + 1:]:
                if not variable.startswith('  '):
                    break
                name, value = variable.split('=', 1)
                link_vars[name.strip()] = value.strip()
            break
    if edge is None:
        raise ValueError('no production Chrome link edge')
    explicit = edge.split(' link ', 1)[1].split(' | ', 1)[0].split()
    objects = [path for path in explicit if path.endswith('.o')]
    archives = [path for path in explicit if path.endswith('.a')]
    if not objects or not archives:
        raise ValueError('the production link has no objects or archives')
    dropped = ('-Wl,--version-script=', '-Wl,--thinlto-cache-dir=', '-Wl,--thinlto-cache-policy=',
               '-Wl,--icf=', '-rdynamic', '-Wl,-mllvm,-enable-ext-tsp-block-placement')
    ldflags = [flag for flag in shlex.split(link_vars['ldflags']) if not flag.startswith(dropped)]
    output.parent.mkdir(parents=True, exist_ok=True)
    source = Path(__file__).resolve().parent
    cxx = executable(args.cxx)
    rustc = executable(args.rustc)
    readelf = executable(args.readelf)
    unwind = args.static_unwind.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix='.v8-reference-', dir=output.parent) as temporary:
        stage = Path(temporary)
        bridge = stage / 'bridge.o'
        binary = stage / 'v8-reference-smoke'
        compile_flags = [flag for name in names for flag in flags[name]
                         if not flag.startswith('-fcrash-diagnostics-dir=')]
        run([str(cxx), *compile_flags, '-c', str(source / 'bridge.cc'), '-o', str(bridge)], cwd=out)
        response = stage / 'production-link.rsp'
        native = [*ldflags, '-Wl,--thinlto-cache-dir=' + str(stage / 'thinlto-cache'),
                  '-Wl,--error-limit=0', '-Wl,--start-lib', *objects, '-Wl,--end-lib',
                  '-Wl,--start-group', *archives, '-Wl,--end-group', '-Wl,--start-group',
                  *shlex.split(link_vars.get('rlibs', '')), '-Wl,--end-group',
                  *shlex.split(link_vars.get('libs', ''))]
        response.write_text('\n'.join(shlex.quote(arg) for arg in native) + '\n')
        print(f'reference link: {len(objects)} lazy objects and {len(archives)} archives', flush=True)
        run([str(rustc), '--edition=2024', '--target=x86_64-unknown-linux-musl',
             '-C', 'target-feature=-crt-static', '-C', f'linker={cxx}',
             '-L', f'native={unwind}', '-C', f'link-arg={bridge}', '-C', f'link-arg=@{response}',
             str(source / 'smoke.rs'), '-o', str(binary)], cwd=out)
        headers = run([str(readelf), '-h', str(binary)], capture=True).stdout
        program = run([str(readelf), '-l', str(binary)], capture=True).stdout
        dynamic = run([str(readelf), '-d', str(binary)], capture=True).stdout
        verify_elf(headers, program, dynamic)
        run([str(binary)], env=dict(os.environ, MANGANESE_V8_SNAPSHOT=str(snapshot)))
        os.rename(stage, output)
        print(f'production-object reference passed: {output / "v8-reference-smoke"}', flush=True)


if __name__ == '__main__':
    run_interruptible(main)
