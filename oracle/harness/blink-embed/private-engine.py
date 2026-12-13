"""Prepare the retained engine object from the pinned Cargo witness inputs."""

import argparse
from pathlib import Path
import re
import shlex
import shutil
import tempfile

from reference import ALLOCATOR_SHIM_ARCHIVE, C_ALLOCATOR_SYMBOLS, check_allocator_providers, run, run_interruptible


def collected_inputs(witness: Path) -> set[str]:
    removed = set()
    with (witness / 'sections.log').open() as rows:
        for row in rows:
            if row.startswith('removing unused section '):
                removed.add(row.removeprefix('removing unused section ').split(':(', 1)[0])
    if not removed:
        raise ValueError('empty LLD section collection report')
    live = set()
    with (witness / 'blink-host.map').open() as rows:
        if next(rows, '').split() != ['VMA', 'LMA', 'Size', 'Align', 'Out', 'In', 'Symbol']:
            raise ValueError('invalid witness map')
        for row in rows:
            if ':(' in row:
                live.add(row.split(':(', 1)[0].split(None, 4)[4])
    if not removed & live:
        raise ValueError('no shared inputs between witness map and collection report')
    return {re.sub(r' at \d+\)\.o$', ')', name.replace('blink_host.lto.', ''))
            for name in removed - live}


def selected_inputs(witness: Path, stage: Path, out: Path, llvm: Path, shim: Path) -> list[str]:
    args = shlex.split((witness / 'production-link.rsp').read_text())
    collected = collected_inputs(witness)
    skipped = 0
    seen = set()
    shim_members = set()
    selected: dict[str, list[str]] = {}
    with (witness / 'extracted.tsv').open() as rows:
        if next(rows, '').strip() != 'reference\textracted\tsymbol':
            raise ValueError('invalid LLD extraction report')
        for row in rows:
            _, provider, _ = row.split('\t', 2)
            path, _, member = provider.partition('(')
            if path.startswith(('/rust-toolchain/', '/static-unwind/')) or path.endswith('/host-std.rlib'):
                continue
            if '/libunwind/' not in path:
                if path == str(shim):
                    shim_members.add(str(shim.parent / member.removesuffix(')')))
                key = f'{path}({Path(member[:-1]).name})' if member else path
                if key in seen:
                    raise ValueError(f'ambiguous witness input: {key}')
                seen.add(key)
                if key in collected or provider in collected:
                    skipped += 1
                    continue
                selected.setdefault(path, []).append(member.removesuffix(')'))
    print(f'fully collected engine members: {skipped}', flush=True)
    inputs = []
    extracted = stage / 'members'
    extracted.mkdir()
    for index, arg in enumerate(args):
        if arg.startswith('-'):
            if arg not in {'-pie', '-Wl,-z,defs', '--unwindlib=none', '-Wl,--start-lib', '-Wl,--end-lib',
                           '-Wl,--start-group', '-Wl,--end-group'} and not arg.startswith(
                               ('-l', '-Wl,-Map=', '-Wl,--why-extract=', '-Wl,--thinlto-cache-')):
                inputs.append(arg)
            continue
        members = selected.pop(arg, None)
        if not members:
            continue
        archive = out / arg
        if members == ['']:
            inputs.append(arg)
        elif archive == shim:
            listing = run([str(llvm / 'llvm-ar'), 't', arg], out, capture=True)
            if not listing or set(listing.decode().splitlines()) != shim_members:
                raise ValueError('unexpected allocator shim members')
            filtered = stage / shim.name
            run([str(llvm / 'llvm-ar'), 'rcT', str(filtered), *(str(shim.parent / m) for m in members)], out)
            inputs.extend(['-Wl,--whole-archive', str(filtered), '-Wl,--no-whole-archive'])
        else:
            with archive.open('rb') as source:
                thin = source.read(8) == b'!<thin>\n'
            for number, member in enumerate(members):
                if thin:
                    inputs.append(str(archive.parent / member))
                else:
                    data = run([str(llvm / 'llvm-ar'), 'p', arg, member], out, capture=True)
                    if not data:
                        raise ValueError(f'missing {arg}({member})')
                    obj = extracted / f'{index}-{number}.o'
                    obj.write_bytes(data)
                    inputs.append(str(obj))
    if selected:
        raise ValueError(f'unmatched witness inputs: {list(selected)[:5]}')
    return inputs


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
    args = selected_inputs(witness, stage, out, llvm, shim)
    roots = names | {'manganese_blink_run', 'manganese_blink_commit', 'manganese_blink_in_brp_pool'}
    args.extend(f'-Wl,-u,{name}' for name in sorted(roots))
    response.write_text(shlex.join(args) + '\n')
    partial = stage / 'partial.o'
    link_map = stage / 'partial.map'
    objects = stage / 'objects'
    objects.mkdir()
    bridge = [str(witness / name) for name in ('bridge.o', 'script_probe.o')]
    run([str(llvm / 'clang++'), '-nostdlib', '-r', *bridge, f'@{response}',
         f'-Wl,--lto-obj-path={objects}/lto.o', f'-Wl,-Map={link_map}', '-o', str(partial)], out)
    check_allocator_providers(link_map, stage / shim.name, 'partial.o')
    partial.unlink()
    members = sorted(path for path in objects.iterdir() if path.stat().st_size)
    if len(members) < 2:
        raise ValueError('missing ThinLTO output objects')
    for arg in bridge + args:
        if arg.startswith('-') or arg == str(stage / shim.name):
            continue
        with (out / arg).open('rb') as source:
            magic = source.read(4)
        if magic == b'\x7fELF':
            members.append(out / arg)
        elif magic != b'BC\xc0\xde':
            raise ValueError(f'unexpected engine object: {arg}')
    archive = stage / 'native.a'
    manifest = stage / 'native.rsp'
    manifest.write_text(shlex.join(map(str, members)) + '\n')
    run([str(llvm / 'llvm-ar'), 'rcS', str(archive), f'@{manifest}'], out)
    run([str(llvm / 'llvm-objcopy'), f'--redefine-syms={renames}', str(archive), str(stage / 'engine.a')], out)
    archive.unlink()
    shutil.rmtree(objects)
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
