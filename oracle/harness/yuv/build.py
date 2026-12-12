import os
import pathlib
import re
import shlex
import subprocess

out = pathlib.Path('/work/out/chromium-wayland-release')
lane = pathlib.Path('/lane/.work/tmp/yuv')
env = dict(os.environ, TMPDIR=str(lane))
clang = '/opt/chromium-llvm/bin/clang++'
libyuv = 'obj/third_party/libyuv/libyuv_internal'

flags = {}
for line in (out / f'{libyuv}.ninja').read_text().splitlines():
    for name in ('defines', 'include_dirs', 'cflags', 'cflags_cc'):
        if line.startswith(name + ' = '):
            flags[name] = shlex.split(line.split(' = ', 1)[1])
args = [arg for name in ('defines', 'include_dirs', 'cflags', 'cflags_cc') for arg in flags[name]
        if not arg.startswith('-fcrash-diagnostics-dir=')]
obj = str(lane / 'harness.o')
subprocess.run([clang, *args, '-isystem', '../../src/build/config/musl-compat/include',
                '-c', '/lane/oracle/harness/yuv/harness.cc', '-o', obj],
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
stdlib = [item for item in items if item.endswith('.a') and
          item.startswith('obj/buildtools/third_party/libc++')]
jpeg = [f'obj/third_party/libjpeg_turbo/{name}.a'
        for name in ('libjpeg', 'libjpeg12', 'libjpeg16', 'libsimd', 'libsimd_asm')]
subprocess.run([clang, *ldflags, '-Wl,--thinlto-jobs=4', '-o', str(lane / 'oracle'), obj,
                f'{libyuv}.a', '-Wl,--start-lib', *unwind, '-Wl,--end-lib',
                '-Wl,--start-group', *stdlib, *jpeg, '-Wl,--end-group', *variables['libs']],
               cwd=out, env=env, check=True)
