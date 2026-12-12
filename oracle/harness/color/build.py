import os
import pathlib
import re
import shlex
import subprocess

out = pathlib.Path('/work/out/chromium-wayland-release')
lane = pathlib.Path('/lane/.work/tmp/color')
env = dict(os.environ, TMPDIR=str(lane))
clang = '/opt/chromium-llvm/bin/clang++'

baseline = 'skcms_TransformBaseline_and_public'
flags = {}
for line in (out / f'obj/skia/{baseline}.ninja').read_text().splitlines():
    for name in ('defines', 'include_dirs', 'cflags', 'cflags_cc'):
        if line.startswith(name + ' = '):
            flags[name] = shlex.split(line.split(' = ', 1)[1])
args = sum((flags[name] for name in ('defines', 'include_dirs', 'cflags', 'cflags_cc')), [])
args = [arg for arg in args if not arg.startswith('-fcrash-diagnostics-dir=')]
obj = str(lane / 'harness.o')
subprocess.run([clang, *args, '-isystem', '../../src/build/config/musl-compat/include',
                '-c', '/lane/oracle/harness/color/harness.cc', '-o', obj],
               cwd=out, env=env, check=True, timeout=120)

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
    'obj/buildtools/third_party/libc++', 'obj/base/allocator/partition_allocator/',
))]
transforms = [
    f'obj/skia/{baseline}/skcms.o',
    f'obj/skia/{baseline}/skcms_TransformBaseline.o',
    'obj/skia/skcms_TransformHsw/skcms_TransformHsw.o',
    'obj/skia/skcms_TransformSkx/skcms_TransformSkx.o',
]
subprocess.run([clang, *ldflags, '-Wl,--thinlto-jobs=4', '-o', str(lane / 'oracle'), obj, *transforms,
                '-Wl,--start-lib', *unwind, '-Wl,--end-lib',
                '-Wl,--start-group', *support, '-Wl,--end-group', *variables['libs']],
               cwd=out, env=env, check=True, timeout=120)

images = pathlib.Path('/work/src/third_party/skia/resources/images')
fixtures = lane / 'fixtures'
fixtures.mkdir(exist_ok=True)
for name in ('gradient_adobergb.png', 'gradient_displayp3.png', 'wide-gamut.png',
             'webp-color-profile-lossless.webp', 'icc-v2-gbr.jpg'):
    (fixtures / name).write_bytes((images / name).read_bytes())
