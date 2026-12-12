import os
import pathlib
import re
import shlex
import subprocess

out = pathlib.Path('/work/out/chromium-wayland-release')
lane = pathlib.Path('/lane/.work/tmp/glyph-outlines')
env = dict(os.environ, TMPDIR=str(lane))
clang = '/opt/chromium-llvm/bin/clang++'

flags = {}
for line in (out / 'obj/skia/bridge_rust_side_cxx_generated.ninja').read_text().splitlines():
    for name in ('defines', 'include_dirs', 'cflags', 'cflags_cc'):
        if line.startswith(name + ' = '):
            flags[name] = shlex.split(line.split(' = ', 1)[1])
args = sum((flags[name] for name in ('defines', 'include_dirs', 'cflags', 'cflags_cc')), [])
args = [arg for arg in args if not arg.startswith('-fcrash-diagnostics-dir=')]
obj = str(lane / 'harness.o')
subprocess.run([clang, *args, '-isystem', '../../src/build/config/musl-compat/include',
                '-c', '/lane/oracle/harness/glyph-outlines/harness.cc', '-o', obj],
               cwd=out, env=env, check=True)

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
bridge = 'obj/skia/bridge_rust_side_cxx_generated/ffi.rs.o'
subprocess.run([clang, *ldflags, '-Wl,--thinlto-jobs=4', '-o', str(lane / 'oracle'), obj, bridge,
                '-Wl,--start-lib', *unwind, '-Wl,--end-lib',
                '-Wl,--start-group', *support, *variables['rlibs'], '-Wl,--end-group', *variables['libs']],
               cwd=out, env=env, check=True)

fonts = lane / 'fonts'
fonts.mkdir(exist_ok=True)
for name in ('ahem.ttf', 'DejaVuSans.subset.ttf', 'Distortable.ttf', 'Roboto-Regular.ttf'):
    source = pathlib.Path('/work/src/third_party/skia/resources/fonts') / name
    (fonts / name).write_bytes(source.read_bytes())
