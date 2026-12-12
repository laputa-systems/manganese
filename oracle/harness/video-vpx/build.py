import os
import pathlib
import re
import shlex
import subprocess

out = pathlib.Path('/work/out/chromium-wayland-release')
lane = pathlib.Path('/lane/.work/tmp/video-vpx')
clang = '/opt/chromium-llvm/bin/clang++'
env = dict(os.environ, TMPDIR=str(lane))

bench = (out / 'obj/skia/image_operations_bench.ninja').read_text().splitlines()
variables = {}
for line in bench:
    match = re.match(r'  (ldflags|libs) = (.*)', line)
    if match:
        variables[match[1]] = shlex.split(match[2])
ldflags = [flag for flag in variables['ldflags']
           if not flag.startswith('-Wl,--thinlto-') and flag != '-rdynamic']
edge = next(line for line in bench if line.startswith('build ./image_operations_bench: link '))
items = edge.split(' | ', 1)[0].split()[3:]
unwind = [item for item in items if item.startswith('obj/buildtools/third_party/libunwind/')]
stdlib = [item for item in items if item.endswith('.a') and
          item.startswith('obj/buildtools/third_party/libc++')]
includes = ['../../src/third_party/libvpx/source/libvpx', '../../src/buildtools/third_party/libc++',
            '../../src/third_party/libc++/src/include', '../../src/third_party/libc++abi/src/include',
            '../../src/build/config/musl-compat/include']
sources = ['/lane/oracle/harness/video-vpx/harness.cc']
archives = ['obj/third_party/libvpx/libvpx.a', 'obj/third_party/libvpx/libvpx_asm.a']
intrinsics = sorted(str(path.relative_to(out)) for path in
                    (out / 'obj/third_party/libvpx').glob('libvpx_intrinsics_*/*.o'))
if not intrinsics:
    raise ValueError('Chromium libvpx intrinsics objects are missing')
subprocess.run([clang, *ldflags, '-Wl,--thinlto-jobs=4', '-std=c++23', '-nostdinc++', '-O2', '-pthread',
                '-D_LIBCPP_HARDENING_MODE_DEFAULT=_LIBCPP_HARDENING_MODE_EXTENSIVE',
                *[f'-isystem{path}' for path in includes], '-o', str(lane / 'oracle'), *sources,
                '-Wl,--start-lib', *unwind, *intrinsics, '-Wl,--end-lib',
                '-Wl,--start-group', *archives, *stdlib, '-Wl,--end-group', *variables['libs']],
               cwd=out, env=env, check=True)
