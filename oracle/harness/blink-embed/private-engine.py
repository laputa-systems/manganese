"""Prepare the retained engine object from the pinned Cargo witness inputs."""

import argparse
from pathlib import Path
import shlex
import shutil
import tempfile

from reference import ALLOCATOR_SHIM_ARCHIVE, C_ALLOCATOR_SYMBOLS, check_allocator_providers, run, run_interruptible


def prepare(out: Path, witness: Path, stage: Path, llvm: Path) -> None:
    shim = (out / ALLOCATOR_SHIM_ARCHIVE).resolve(strict=True)
    symbols = run([str(llvm / 'llvm-nm'), '--defined-only', '--extern-only',
                   str(shim.parent / 'allocator_shim/allocator_shim.o')], out, capture=True)
    if not symbols:
        raise ValueError('empty allocator shim')
    names = {name for _, kind, name in (line.split() for line in symbols.decode().splitlines())
             if kind == 'T' and (name in C_ALLOCATOR_SYMBOLS or name.startswith(('_Zn', '_Zd')))}
    if names & C_ALLOCATOR_SYMBOLS != C_ALLOCATOR_SYMBOLS - {'reallocarray'} or len(names) != 32:
        raise ValueError('unexpected allocator shim entry points')
    renames = stage / 'allocator.symbols'
    renames.write_text(''.join(f'{name} mn_pa_{name}\n' for name in sorted(names)))
    response = stage / 'engine.rsp'
    args = shlex.split((witness / 'production-link.rsp').read_text())
    args = [arg for arg in args if arg not in {'-pie', '-Wl,-z,defs', '--unwindlib=none'}
            and not arg.startswith(('-l', '-Wl,-Map=', '-Wl,--why-extract='))]
    roots = names | {'manganese_blink_run', 'manganese_blink_commit', 'manganese_blink_in_brp_pool'}
    args.extend(f'-Wl,-u,{name}' for name in sorted(roots))
    response.write_text(shlex.join(args) + '\n')
    partial = stage / 'partial.o'
    link_map = stage / 'partial.map'
    run([str(llvm / 'clang++'), '-nostdlib', '-r', str(witness / 'bridge.o'),
         str(witness / 'script_probe.o'), f'@{response}', f'-Wl,-Map={link_map}', '-o', str(partial)], out)
    check_allocator_providers(link_map, shim, 'partial.o')
    run([str(llvm / 'llvm-objcopy'), f'--redefine-syms={renames}', str(partial), str(stage / 'engine.o')], out)
    for name in ('icudtl.dat', 'snapshot_blob.bin'):
        shutil.copyfile(out / name, stage / name)
    shutil.copyfile(witness / 'host-std.rlib', stage / 'host-std.rlib')


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog='Ctrl-C discards the incomplete output and exits with 130. A second interrupt forces exit.')
    for option in ('gn-output', 'witness', 'output', 'llvm'):
        parser.add_argument('--' + option, type=Path, required=True)
    args = parser.parse_args()
    output = args.output.absolute()
    if output.exists():
        parser.error('choose a fresh output directory')
    with tempfile.TemporaryDirectory(dir=output.parent) as temporary:
        stage = Path(temporary) / 'engine'
        stage.mkdir()
        prepare(args.gn_output.resolve(), args.witness.resolve(), stage, args.llvm.resolve())
        stage.rename(output)


if __name__ == '__main__':
    run_interruptible(main, force_on_second=True)
