import os
import pathlib
import shlex
import subprocess
from collections.abc import Sequence

out = pathlib.Path('/work/out/chromium-wayland-release')
lane = pathlib.Path('/lane/.work/tmp/font-subset')
env = dict(os.environ, TMPDIR=str(lane))
clang = '/opt/chromium-llvm/bin/clang++'


def variables(lines: Sequence[str], names: Sequence[str], prefix: str = '') -> dict[str, list[str]]:
    result = {}
    for line in lines:
        key, separator, value = line.partition(' = ')
        if separator and key.startswith(prefix) and key.removeprefix(prefix) in names:
            result[key.removeprefix(prefix)] = shlex.split(value.replace('$:', ':'))
    return result


hb = (out / 'obj/third_party/harfbuzz/harfbuzz.ninja').read_text().splitlines()
names = ('defines', 'include_dirs', 'cflags', 'cflags_cc')
flags = variables(hb, names)
args = [arg for name in names for arg in flags[name] if not arg.startswith('-fcrash-diagnostics-dir=')]
obj = str(lane / 'harness.o')
subprocess.run([clang, *args, '-isystem', '../../src/build/config/musl-compat/include',
                '-c', '/lane/oracle/harness/font-subset/harness.cc', '-o', obj],
               cwd=out, env=env, check=True)

bench = (out / 'obj/skia/image_operations_bench.ninja').read_text().splitlines()
link = variables(bench, ('ldflags', 'libs', 'rlibs'), '  ')
ldflags = [flag for flag in link['ldflags'] if not flag.startswith('-Wl,--thinlto-') and flag != '-rdynamic']
edge = next(line for line in bench if line.startswith('build ./image_operations_bench: link '))
items = edge.split(' | ', 1)[0].split()[3:]
unwind = [item for item in items if item.startswith('obj/buildtools/third_party/libunwind/')]
support = [item for item in items if item.endswith('.a') and item.startswith((
    'obj/buildtools/third_party/libc++', 'obj/build/rust/', 'obj/base/allocator/partition_allocator/',
))]
browser = (out / 'obj/chrome/chrome_initial.ninja').read_text().splitlines()
hb_rust = [path for path in variables(browser, ('rlibs',), '  ')['rlibs'] if any(
    f'/{name}/' in path for name in ('harfbuzz', 'harfrust', 'font_types', 'read_fonts', 'skrifa', 'smallvec', 'bytemuck')
)]
subprocess.run([clang, *ldflags, '-Wl,--thinlto-jobs=4', '-o', str(lane / 'oracle'), obj,
                '-Wl,--start-lib', *unwind, '-Wl,--end-lib',
                '-Wl,--start-group', 'obj/third_party/harfbuzz/libharfbuzz.a',
                'obj/third_party/icu/libicuuc.a', *support, *dict.fromkeys([*hb_rust, *link['rlibs']]),
                '-Wl,--end-group', *link['libs']],
               cwd=out, env=env, check=True)

fonts = lane / 'fonts'
fonts.mkdir(exist_ok=True)
for name in ('ahem.ttf', 'DejaVuSans.subset.ttf', 'Distortable.ttf', 'Roboto-Regular.ttf'):
    source = pathlib.Path('/work/src/third_party/skia/resources/fonts') / name
    (fonts / name).write_bytes(source.read_bytes())
