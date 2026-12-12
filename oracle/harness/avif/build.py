import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess

out = Path('/work/out/chromium-wayland-release')
lane = Path('/lane/.work/tmp/avif')
env = dict(os.environ, TMPDIR=str(lane))
clang = '/opt/chromium-llvm/bin/clang++'
compile_flags = {}
for line in (out / 'obj/skia/bridge_rust_side_cxx_generated.ninja').read_text().splitlines():
    for name in ('defines', 'include_dirs', 'cflags', 'cflags_cc'):
        if line.startswith(name + ' = '):
            compile_flags[name] = shlex.split(line.split(' = ', 1)[1])
args = [arg for name in ('defines', 'include_dirs', 'cflags', 'cflags_cc')
        for arg in compile_flags[name] if not arg.startswith('-fcrash-diagnostics-dir=')]
bench = (out / 'obj/skia/image_operations_bench.ninja').read_text().splitlines()
variables = {}
for line in bench:
    match = re.match(r'  (ldflags|libs|rlibs) = (.*)', line)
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
crabby = sorted((out / 'obj/third_party/crabbyavif').glob('*.rlib'))
rust = [path for path in variables['rlibs'] if not path.startswith('obj/skia/')]
allocator = sorted((out / 'obj/build/rust/allocator').glob('*.rlib'))
archives = sorted((out / 'obj/third_party/dav1d').glob('*.a'))
archives += [out / 'obj/third_party/libyuv/libyuv_internal.a']
harness = lane / 'harness.o'
subprocess.run([clang, *args, '-isystem', '../../src/build/config/musl-compat/include',
                '-I../../src/third_party/crabbyavif/src/include',
                '-c', '/lane/oracle/harness/avif/harness.cc', '-o', harness],
               cwd=out, env=env, check=True)
subprocess.run([clang, *ldflags, '-Wl,--thinlto-jobs=4', '-o', lane / 'oracle', harness,
                '-Wl,--start-lib', *unwind, '-Wl,--end-lib',
                '-Wl,--start-group', *support, *crabby, *archives, *allocator, *rust, '-Wl,--end-group',
                *variables['libs']], cwd=out, env=env, check=True)

fixtures = lane / 'fixtures'
fixtures.mkdir(exist_ok=True)
data = Path('/work/src/third_party/crabbyavif/src/tests/data')
sources = [data, data / 'io', Path('/work/src/third_party/skia/resources/images'),
           Path('/work/src/third_party/blink/renderer/platform/testing/data')]
for directory in sources:
    for source in sorted(directory.glob('*.avif')):
        shutil.copyfile(source, fixtures / source.name)
