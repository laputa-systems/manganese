import os
from pathlib import Path
import re
import shlex
import subprocess
import tempfile

out = Path('/work/out/chromium-wayland-release')
lane = Path('/lane/.work/tmp/audio-dsp')
env = dict(os.environ, TMPDIR=str(lane))
clang = '/opt/chromium-llvm/bin/clang++'
blink = 'obj/third_party/blink/renderer/platform'
compile_flags = {}
for line in (out / blink / 'platform.ninja').read_text().splitlines()[:4]:
    name, flags = line.split(' = ', 1)
    compile_flags[name] = shlex.split(flags)
flags = [flag for name in ('defines', 'include_dirs', 'cflags', 'cflags_cc')
         for flag in compile_flags[name] if not flag.startswith('-fcrash-diagnostics-dir=')]
bench = (out / 'obj/skia/image_operations_bench.ninja').read_text().splitlines()
production = (out / 'obj/chrome/chrome_initial.ninja').read_text().splitlines()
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
rustfft = next(line for line in production if line.startswith('  rlibs = ')).split()[2:]
rustfft = [item for item in rustfft if any(name in item for name in (
    '/librustfft', '/libprimal_check', '/libnum_', '/libstrength_reduce', '/libtranspose',
))]
edge = next(line for line in production if line.startswith('build ./chrome: link '))
support_targets = (
    'obj/third_party/perfetto/', 'obj/third_party/abseil-cpp/',
    'obj/third_party/crashpad/crashpad/client/', 'obj/third_party/crashpad/crashpad/compat/',
    'obj/third_party/crashpad/crashpad/util/', 'obj/third_party/boringssl/',
    'obj/third_party/zlib/libchrome_zlib.a', 'obj/third_party/zlib/zlib_', 'obj/third_party/protobuf/',
)
production_support = [item for item in edge.split(' | ', 1)[0].split()[3:]
                      if item.startswith(support_targets)]
support_objects = [item for item in production_support if item.endswith('.o')]
support_archives = [item for item in production_support if item.endswith('.a')]
objects = [
    f'{blink}/blink_x86_avx/vector_math_avx.o',
    'obj/media/base/base/sinc_resampler.o',
    'obj/third_party/fdlibm/fdlibm/ieee754.o',
    f'{blink}/rustfft_ffi_cxx_generated/rustfft_ffi.rs.o',
]
archives = [f'{blink}/libblink_platform.a', f'{blink}/wtf/libblink_platform_wtf.a',
            'obj/cc/base/libcc_base.a', 'obj/base/libbase.a', 'obj/base/libbase_static.a']
with tempfile.TemporaryDirectory(dir=lane) as temporary:
    harness = Path(temporary) / 'harness.o'
    oracle = Path(temporary) / 'oracle'
    subprocess.run([clang, *flags, '-isystem', '../../src/build/config/musl-compat/include',
                    '-c', '/lane/oracle/harness/audio-dsp/harness.cc', '-o', str(harness)],
                   cwd=out, env=env, check=True)
    result = subprocess.run([
        clang, *ldflags, '-Wl,--thinlto-jobs=4', '-o', str(oracle), str(harness),
        *objects, '-Wl,--start-lib', *unwind, *support_objects, '-Wl,--end-lib',
        '-Wl,--start-group', *archives, *support_archives, *support, *rustfft,
        *variables['rlibs'], '-Wl,--end-group', *variables['libs'],
    ], cwd=out, env=env)
    if result.returncode:
        raise SystemExit(result.returncode)
    os.chown(oracle, int(os.environ['AUDIO_DSP_UID']), int(os.environ['AUDIO_DSP_GID']))
    oracle.replace(lane / 'oracle')
