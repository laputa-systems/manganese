"""Build a Blink embedding witness with the pinned no-GLib/GIO GN plan."""

import argparse
import hashlib
import os
from pathlib import Path
import re
import shlex
import signal
import struct
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'launch'))
from witness_signals import run_interruptible
sys.path.insert(0, str(Path(__file__).resolve().parent.parent / 'font-match'))
from assets import verified_assets


MUSL_LOADER = '/lib/ld-musl-x86_64.so.1'
RENDERER_LIBS = {'-ldl', '-lpthread', '-lrt', '-lresolv', '-lm', '-lexpat'}
EXCLUDED_SUPPORT_ARCHIVES = {'libmount.a', 'libcap.a', 'libseccomp.a', 'libelf.a', 'libbsd.a',
                             'libstdc++.a', 'libintl.a', 'libglib-2.0.a', 'libgio-2.0.a',
                             'libgobject-2.0.a', 'libgmodule-2.0.a', 'libgthread-2.0.a',
                             'libpcre2-8.a', 'libpcre2-16.a', 'libpcre2-32.a', 'libpcre2-posix.a'}
ALLOCATOR_SHIM_ARCHIVE = 'obj/base/allocator/partition_allocator/src/partition_alloc/liballocator_shim.a'
C_ALLOCATOR_SYMBOLS = {'malloc', 'free', 'calloc', 'realloc', 'reallocarray', 'aligned_alloc', 'posix_memalign',
                       'memalign', 'valloc', 'pvalloc', 'cfree', 'malloc_size', 'malloc_usable_size'}
CPP_ALLOCATOR_SYMBOL = re.compile(r'operator (?:new|delete)(?:\[\])?\(')
PLACEMENT_OPERATORS = {'operator new(unsigned long, void*)', 'operator new[](unsigned long, void*)',
                       'operator delete(void*, void*)', 'operator delete[](void*, void*)'}
MAP_ROW = re.compile(r'^\s*[0-9a-f]+\s+[0-9a-f]+\s+[0-9a-f]+\s+\d+ (.*)$')


def run(command: list[str], cwd: Path, capture: bool = False, timeout: float | None = None,
        payload: bytes | None = None, env: dict[str, str] | None = None) -> bytes | None:
    process = subprocess.Popen(command, cwd=cwd, stdin=subprocess.PIPE if payload is not None else None,
                               stdout=subprocess.PIPE if capture else None, start_new_session=True, env=env)
    try:
        stdout, _ = process.communicate(input=payload, timeout=timeout)
    except BaseException:
        try:
            os.killpg(process.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        process.wait()
        raise
    if process.returncode:
        raise subprocess.CalledProcessError(process.returncode, command, output=stdout)
    return stdout


def check_native_support(stage: Path, needed: list[str], excluded: set[str], static_expat: bool,
                         cwd: Path) -> None:
    allowed = {'libc.musl-x86_64.so.1'}
    if not static_expat:
        allowed.add('libexpat.so.1')
    if unexpected := set(needed) - allowed:
        raise ValueError(f'unexpected renderer DT_NEEDED: {sorted(unexpected)}')

    extracted = stage / 'extracted.tsv'
    with extracted.open() as reasons:
        if next(reasons, '').strip() != 'reference\textracted\tsymbol':
            raise ValueError(f'invalid linker extraction report: {extracted}')
        for line in reasons:
            _, provider, _ = line.rstrip('\n').split('\t')
            name = Path(provider.partition('(')[0]).name
            if name in EXCLUDED_SUPPORT_ARCHIVES or name in excluded:
                raise ValueError(f'unexpected renderer archive: {provider}')

    dependencies = run([MUSL_LOADER, '--list', str(stage / 'blink-host')], cwd, capture=True, timeout=30)
    assert dependencies is not None
    (stage / 'loader-libraries.txt').write_bytes(dependencies)
    loaded = {Path(line.split()[0]).name for line in dependencies.decode().splitlines() if line.strip()}
    allowed.add(Path(MUSL_LOADER).name)
    if unexpected := loaded - allowed:
        raise ValueError(f'unexpected renderer loader dependency: {sorted(unexpected)}')


def check_allocator_providers(link_map: Path, shim_archive: Path, output: str | None = None) -> None:
    binary = re.escape(output) if output else 'blink[-_]host'
    planned_provider = re.compile(
        re.escape(str(shim_archive.parent)) + '/' + binary + r'\.lto\.' + re.escape(shim_archive.name)
        + r'\(allocator_shim\.o at \d+\)\.o'
    )
    seen = set()
    provider = ''
    with link_map.open() as rows:
        if next(rows, '').split() != ['VMA', 'LMA', 'Size', 'Align', 'Out', 'In', 'Symbol']:
            raise ValueError(f'invalid renderer link map: {link_map}')
        for row in rows:
            match = MAP_ROW.fullmatch(row.rstrip('\n'))
            if match is None:
                continue
            entry = match[1]
            if not entry.startswith('                '):
                provider = entry.lstrip().partition(':(')[0] if entry.startswith('        ') else ''
                continue
            symbol = entry.lstrip()
            if symbol.partition('@')[0] not in C_ALLOCATOR_SYMBOLS and (
                CPP_ALLOCATOR_SYMBOL.match(symbol) is None or symbol in PLACEMENT_OPERATORS
            ):
                continue
            if not planned_provider.fullmatch(provider):
                raise ValueError(f'unexpected renderer allocator provider for {symbol}: {provider or "<missing>"}')
            seen.add(symbol)
    if missing := {'malloc', 'free', 'operator new(unsigned long)'} - seen:
        raise ValueError(f'missing renderer allocator symbols: {sorted(missing)}')
    print(f'renderer allocator providers: {len(seen)} symbols from the pinned PartitionAlloc shim', flush=True)


def check_session_input(command: list[str], cwd: Path) -> None:
    if run(command, cwd, capture=True, timeout=30, payload=b'', env={}) != b'':
        raise ValueError('idle session produced a response')
    for packet in (b'\x01', struct.pack('<III', 1, 1, 5) + b'xmab',
                   struct.pack('<III', 65536, 1, 0), struct.pack('<III', 1, 1, 0) + b'\x00m'):
        try:
            run(command, cwd, capture=True, timeout=30, payload=packet, env={})
        except subprocess.CalledProcessError as error:
            if error.returncode == 1 and error.output == b'':
                continue
            raise
        raise ValueError('session accepted malformed navigation input')


def ninja_edge(path: Path, edge: str) -> tuple[list[str], dict[str, str]]:
    lines = iter(path.read_text().splitlines())
    for line in lines:
        if line.startswith(edge):
            inputs = line.removeprefix(edge).split(' | ', 1)[0].split()
            variables = {}
            for value in lines:
                if not value.startswith('  '):
                    break
                key, value = value.split('=', 1)
                variables[key.strip()] = value.strip()
            return inputs, variables
    raise ValueError(f'missing pinned Ninja edge: {path}: {edge}')


def embed_font_assets(assets: Path, stage: Path) -> None:
    frozen = dict(verified_assets(assets))
    root = ET.fromstring(frozen.pop('fontconfig/fonts.conf'))
    if ([element.tag for element in root] != ['dir', 'cachedir', 'include']
            or [element.text for element in root] != ['../fonts', 'fontconfig', 'conf.d']):
        raise ValueError('unexpected frozen Fontconfig root')
    del frozen['fontconfig/conf.d/50-user.conf']
    del frozen['fontconfig/conf.d/51-local.conf']
    fonts, rules = [], []
    declarations = []
    for index, (name, data) in enumerate(sorted(frozen.items())):
        symbol = f'font_asset_{index}'
        if name.startswith('fonts/noto/') and name.endswith('.ttf'):
            fonts.append(f'  {symbol},')
            terminator = ''
        elif name.startswith('fontconfig/conf.d/') and name.endswith('.conf'):
            if any(rule.tag in {'include', 'dir', 'cachedir'} for rule in ET.fromstring(data).iter()):
                raise ValueError(f'Fontconfig rule contains a filesystem reference: {name}')
            rules.append(f'  {symbol},')
            terminator = ', 0'
        else:
            raise ValueError(f'unexpected frozen font asset: {name}')
        asset = stage / f'{symbol}.bin'
        asset.write_bytes(data)
        declarations.extend((f'constexpr unsigned char {symbol}[] = {{',
                             f'#embed "{asset.name}"', f'{terminator}}};'))
    (stage / 'font_assets.h').write_text('\n'.join([
        *declarations, 'constexpr base::span<const unsigned char> kFrozenFonts[] = {',
        *fonts, '};', 'constexpr const unsigned char* kFrozenFontRules[] = {', *rules, '};', '',
    ]))


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--gn-output', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--rustc', type=Path, required=True)
    parser.add_argument('--cxx', type=Path, required=True)
    parser.add_argument('--static-unwind', type=Path, required=True)
    parser.add_argument('--readelf', type=Path, required=True)
    parser.add_argument('--static-expat', type=Path)
    parser.add_argument('--font-assets', type=Path, required=True)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--compile-only', action='store_true')
    mode.add_argument('--cargo-host', action='store_true', help='link the campaign standard library with the retained renderer')
    parser.add_argument('--quick-link', action='store_true', help='use eight unoptimized ThinLTO workers for the local witness')
    args = parser.parse_args()
    out = args.gn_output.resolve(strict=True)
    output = args.output.resolve()
    if output.is_relative_to(out) or output.exists():
        parser.error('output must be a new directory outside the GN output')
    pins = {
        'args.gn': '08a929e61784fe689d618f258c93177df47ed02b67c2540b35c07ef5a5896f4e',
        'obj/chrome/chrome_initial.ninja': 'f3857ecfb550be51c39b45daf1c03e92a4edccb3869d69fe0609a0a4a93f4e24',
        'obj/third_party/blink/renderer/core/core.ninja': 'd3644cd7523d015324ed505c1b3eb94d0e9b8b6cb3eaaa07686fdd2f230ca261',
        'snapshot_blob.bin': '29b7cc93dff5d6a695fac6fd97cc4e412dbb225bc338618b1beb7d9b9774e69e',
        'icudtl.dat': 'e1ed8f674bb8449731b79cae956042da59f9ecbd37c8d3f86586a22b4836e5b2',
    }
    for relative, expected in pins.items():
        if relative.endswith('.ninja'):
            toolchain = '/opt/chromium-llvm/'
            prefix = os.path.relpath(toolchain, out) + '/'
            manifest = (out / relative).read_bytes().replace(prefix.encode(), toolchain.encode())
            actual = hashlib.sha256(manifest).hexdigest()
        else:
            with (out / relative).open('rb') as source:
                actual = hashlib.file_digest(source, 'sha256').hexdigest()
        if actual != expected:
            raise ValueError(f'pinned GN input differs: {relative}: {actual}')
    resources = {**os.environ, 'BLINK_ICU_DATA': str(out / 'icudtl.dat'), 'BLINK_V8_SNAPSHOT': str(out / 'snapshot_blob.bin')}
    names = ('defines', 'include_dirs', 'cflags', 'cflags_cc')
    compile_flags = {}
    for line in (out / 'obj/third_party/blink/renderer/core/core.ninja').read_text().splitlines():
        for name in names:
            if line.startswith(name + ' = '):
                compile_flags[name] = shlex.split(line.split(' = ', 1)[1])
    if compile_flags.keys() != set(names):
        raise ValueError('incomplete Blink compiler flags')
    edge, variables = ninja_edge(out / 'obj/chrome/chrome_initial.ninja', 'build ./chrome: link ')
    objects = [name for name in edge if name.endswith('.o')]
    archives = [name for name in edge if name.endswith('.a')]
    if not objects or not archives:
        raise ValueError('production object closure missing')
    ignored = ('-Wl,--version-script=', '-Wl,--thinlto-cache-dir=', '-Wl,--thinlto-cache-policy=',
               '-Wl,--icf=', '-rdynamic', '-Wl,-mllvm,-enable-ext-tsp-block-placement')
    ldflags = [flag for flag in shlex.split(variables['ldflags']) if not flag.startswith(ignored)]
    chrome_libs = shlex.split(variables['libs'])
    compiler_runtime = [lib for lib in chrome_libs if Path(lib).name == 'libclang_rt.builtins-x86_64.a']
    if len(compiler_runtime) != 1 or not RENDERER_LIBS <= set(chrome_libs):
        raise ValueError('unexpected production runtime library flags')
    libs = [*compiler_runtime, *(lib for lib in chrome_libs if lib in RENDERER_LIBS)]
    excluded = {
        f'lib{lib[2:]}.a' for lib in chrome_libs if lib.startswith('-l') and lib not in RENDERER_LIBS
    }
    if args.static_expat:
        archive = args.static_expat.resolve(strict=True)
        with archive.open('rb') as source_file:
            digest = hashlib.file_digest(source_file, 'sha256').hexdigest()
        if digest != '974dbf03a9239ad4e92372cbc34629fd6abaafd7e95b725f7d1798384b1b1c4b' or libs.count('-lexpat') != 1:
            raise ValueError('unexpected static Expat input or GN link flags')
        libs[libs.index('-lexpat')] = str(archive)
    output.parent.mkdir(parents=True, exist_ok=True)
    source = Path(__file__).resolve().parent
    with tempfile.TemporaryDirectory(prefix='.blink-reference-', dir=output.parent) as temporary:
        stage = Path(temporary)
        embed_font_assets(args.font_assets, stage)
        styles = out / '../../src/third_party/blink/renderer/core/html/resources'
        (stage / 'ua_styles.h').write_text(''.join(
            f'static constexpr char {name}_css[] = {{\n#embed "{styles / name}.css"\n}};\n'
            for name in ('html', 'quirks', 'linux')))
        bridge = stage / 'bridge.o'
        flags = [flag for name in names for flag in compile_flags[name]
                 if flag != '-DINSIDE_BLINK' and not flag.startswith('-fcrash-diagnostics-dir=')]
        run([str(args.cxx), *flags, '-Wno-c23-extensions', '-I' + str(stage),
             '-I' + str(out / '../../src/third_party/fontconfig/include'),
             '-c', str(source / 'bridge.cc'), '-o', str(bridge)], out)
        probe = stage / 'script_probe.o'
        run([str(args.cxx), *flags, '-c', str(source.parent / 'blink-script-host/script_probe.cc'), '-o', str(probe)], out)
        host = stage / 'host.o'
        if not args.cargo_host:
            run([str(args.rustc), '--edition=2024', '--target=x86_64-unknown-linux-musl', '--crate-type=lib',
                 '--emit=obj', '-C', 'panic=abort', '-C', 'opt-level=2', str(source / 'host_nostd.rs'), '-o', str(host)], out,
                env=resources)
        if args.compile_only:
            os.rename(stage, output)
            print(f'Blink frame, script probe and Rust host compiled: {output}', flush=True)
            return
        # Thin archive members are relative to the archive's physical directory.
        archives = [str((out / archive).resolve(strict=True)) for archive in archives]
        response = stage / 'production-link.rsp'
        cache = output.parent / 'blink-thinlto-cache'
        cache.mkdir(exist_ok=True)
        lto = ['-Wl,--thinlto-jobs=8', '-Wl,--lto-O0', '-Wl,--lto-CGO0'] if args.quick_link else ['-Wl,--thinlto-jobs=2']
        native = [*ldflags, '-Wl,--thinlto-cache-dir=' + str(cache),
                  '-Wl,--thinlto-cache-policy=cache_size_bytes=12g', *lto,
                  '-Wl,-Map=' + str(stage / 'blink-host.map'), '-Wl,--why-extract=' + str(stage / 'extracted.tsv'),
                  '-Wl,--error-limit=0', '-Wl,--start-lib', *objects, '-Wl,--end-lib',
                  '-Wl,--start-group', *archives, '-Wl,--end-group', '-Wl,--start-group',
                  *shlex.split(variables.get('rlibs', '')), '-Wl,--end-group', *libs]
        response.write_text('\n'.join(shlex.quote(arg) for arg in native) + '\n')
        print(f'production link: {len(objects)} objects, {len(archives)} archives', flush=True)
        binary = stage / 'blink-host'
        if args.cargo_host:
            target = 'x86_64-unknown-linux-musl'
            with tempfile.TemporaryDirectory(dir=stage) as work:
                run(['env', f'RUSTC={args.rustc}', f'CARGO_HOME={work}/home', f'BLINK_STAGE={stage}',
                     f'BLINK_GN_OUTPUT={out}', f'BLINK_CXX={args.cxx}', f'BLINK_UNWIND={args.static_unwind}',
                     str(args.rustc.with_name('cargo')), 'rustc', '--offline', '--locked',
                     '--manifest-path', str(source / 'Cargo.toml'), '--target-dir', work, '--target', target,
                     '--', '-Cpanic=abort', '-Ctarget-feature=-crt-static', f'-Clinker={source / "cargo-link.sh"}'], out, env=resources)
                os.rename(Path(work) / target / 'debug/blink-host', binary)
        else:
            run([str(args.cxx), str(host), str(bridge), str(probe), f'@{response}', '-L', str(args.static_unwind), '-o', str(binary)], out)
        headers = subprocess.check_output([str(args.readelf), '-h', str(binary)], text=True)
        program = subprocess.check_output([str(args.readelf), '-l', str(binary)], text=True)
        dynamic = subprocess.check_output([str(args.readelf), '-d', str(binary)], text=True)
        needed = re.findall(r'\(NEEDED\).*?\[([^]]+)\]', dynamic)
        if not re.search(r'Type:\s+DYN\b', headers) or MUSL_LOADER not in program:
            raise ValueError(f'unexpected executable ABI: needed={needed}')
        print(f'native shared libraries: {needed}', flush=True)
        if needed != ['libc.musl-x86_64.so.1']:
            print('reference is not qualified for the appliance musl-only library contract', flush=True)
        with (stage / 'undefined-dynamic.txt').open('wb') as symbols:
            subprocess.run([str(args.readelf.with_name('llvm-nm')), '-D', '--undefined-only', str(binary)], stdout=symbols, check=True)
        check_native_support(stage, needed, excluded, args.static_expat is not None, out)
        check_allocator_providers(stage / 'blink-host.map', (out / ALLOCATOR_SHIM_ARCHIVE).resolve(strict=True))
        os.chmod(stage, 0o755)
        os.rename(stage, output)
        binary = output / 'blink-host'
        with tempfile.TemporaryDirectory(dir=output.parent) as cwd:
            for launch, launcher in (('direct', [str(binary)]), ('musl loader', [MUSL_LOADER, str(binary)])):
                for flags, expected in (([], 'Blink document'), (['--script'], 'JS mutation λ')):
                    text = run([*launcher, *flags], Path(cwd), capture=True, timeout=30, env={})
                    if text != expected.encode():
                        raise ValueError(f'unexpected Blink document text: {text!r}')
                    print(f'Blink DOM text ({launch}) with embedded resources and empty environment: {text.decode()}', flush=True)
            check_session_input([str(binary), '--session'], Path(cwd))
            try:
                run([str(binary), '--force-fieldtrials=Remote/Enabled/'], Path(cwd), capture=True, timeout=5, env={})
            except subprocess.CalledProcessError as error:
                if error.returncode != 1 or error.output != b'':
                    raise
            else:
                raise ValueError('Blink host accepted a field-trial override')
        print(f'exploratory Blink document witness passed: {output / "blink-host"}', flush=True)


if __name__ == '__main__':
    run_interruptible(main)
