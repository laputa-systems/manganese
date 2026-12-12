import os
import pathlib
import re
import shlex
import subprocess
import tempfile

out = pathlib.Path('/work/out/chromium-wayland-release')
source = pathlib.Path('/work/src')
lane = pathlib.Path('/lane/.work/tmp/font-match')
clang = '/opt/chromium-llvm/bin/clang'
env = dict(os.environ, PATH='/opt/chromium-llvm/bin:' + os.environ['PATH'])
bench = (out / 'obj/skia/image_operations_bench.ninja').read_text().splitlines()
variables = {}
for line in bench:
    match = re.match(r'  (ldflags|libs) = (.*)', line)
    if match:
        variables[match[1]] = shlex.split(match[2].replace('$:', ':'))
ldflags = [flag for flag in variables['ldflags']
           if not flag.startswith('-Wl,--thinlto-') and flag != '-rdynamic']
edge = next(line for line in bench if line.startswith('build ./image_operations_bench: link '))
items = edge.split(' | ', 1)[0].split()[3:]
unwind = [item for item in items if item.startswith('obj/buildtools/third_party/libunwind/')]
support = [item for item in items if item.endswith('.a') and item.startswith((
    'obj/buildtools/third_party/libc++', 'obj/build/rust/', 'obj/base/allocator/partition_allocator/',
))]
config = 'obj/third_party/fontconfig/libfontconfig.a'
ninja = (out / 'obj/third_party/fontconfig/fontconfig.ninja').read_text().splitlines()
deps = next(line for line in ninja if line.startswith(f'build {config}:'))
archives = [part for part in deps.split(' || ', 1)[1].split()
            if part.endswith(('.a', '.rlib'))]
archives.extend(('obj/third_party/icu/libicui18n.a', 'obj/third_party/icu/libicuuc.a'))

obj = lane / 'harness.o'
assets = sorted(path for path in (lane / 'assets').rglob('*') if path.is_file())
declarations = []
initializers = []
assembly = ['.section .rodata']
for index, path in enumerate(assets):
    symbol = f'font_asset_{index}'
    end = f'{symbol}_end'
    assembly.extend((f'.global {symbol}, {end}', f'{symbol}:', f'.incbin "{path}"', f'{end}:'))
    declarations.append(f'extern const unsigned char {symbol}[], {end}[];')
    initializers.append(f'    {{"{path.relative_to(lane / "assets")}", {symbol}, {end}}},')
font_count = sum(path.suffix == '.ttf' for path in assets)
(lane / 'assets.h').write_text('\n'.join(
    [f'enum {{ FONT_COUNT = {font_count} }};'] + declarations
    + ['static const struct asset assets[] = {'] + initializers + ['};', '']))
(lane / 'assets.S').write_text('\n'.join(assembly + ['.section .note.GNU-stack,"",@progbits', '']))
subprocess.run([clang, '--target=x86_64-alpine-linux-musl', '-c', lane / 'assets.S', '-o', lane / 'assets.o'],
               cwd=out, env=env, check=True)
subprocess.run([clang, '--target=x86_64-alpine-linux-musl', '-std=c11', '-Wall', '-Wextra', '-Werror',
                '-O2', '-fPIC', '-I' + str(source / 'third_party/fontconfig/include'),
                '-I' + str(lane), '-c', '/lane/oracle/harness/font-match/harness.c', '-o', obj],
               cwd=out, env=env, check=True)
with tempfile.TemporaryDirectory(dir=lane, prefix='link-') as output:
    oracle = pathlib.Path(output) / 'oracle'
    subprocess.run([clang, *ldflags, '-Wl,--thinlto-jobs=4', '-o', oracle, obj, lane / 'assets.o',
                    '-Wl,--start-lib', *unwind, '-Wl,--end-lib', '-Wl,--start-group',
                    config, *archives, *support, '-Wl,--end-group', *variables['libs']],
                   cwd=out, env=env, check=True)
    oracle.replace(lane / 'oracle')
