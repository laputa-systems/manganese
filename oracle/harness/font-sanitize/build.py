import os
import pathlib
import shlex
import shutil
import subprocess

out = pathlib.Path('/work/out/chromium-wayland-release')
lane = pathlib.Path('/lane/.work/tmp/font-sanitize')
env = dict(os.environ, TMPDIR=str(lane))
clang = '/opt/chromium-llvm/bin/clang++'

ots = (out / 'obj/third_party/ots/ots.ninja').read_text().splitlines()
flag_names = ('defines', 'include_dirs', 'cflags', 'cflags_cc')
compile_flags = {name: shlex.split(next(line for line in ots if line.startswith(name + ' = ')).split(' = ', 1)[1])
                 for name in flag_names}
args = [arg for name in flag_names for arg in compile_flags[name]
        if not arg.startswith('-fcrash-diagnostics-dir=')]
obj = str(lane / 'harness.o')
subprocess.run([clang, *args, '-isystem', '../../src/build/config/musl-compat/include',
                '-c', '/lane/oracle/harness/font-sanitize/harness.cc', '-o', obj],
               cwd=out, env=env, check=True)

bench = (out / 'obj/skia/image_operations_bench.ninja').read_text().splitlines()
ldflags = shlex.split(next(line for line in bench if line.startswith('  ldflags = ')).split(' = ', 1)[1])
ldflags = [flag for flag in ldflags if not flag.startswith('-Wl,--thinlto-') and flag != '-rdynamic']
edge = next(line for line in bench if line.startswith('build ./image_operations_bench: link '))
items = edge.split(' | ', 1)[0].split()[3:]
unwind = [item for item in items if item.startswith('obj/buildtools/third_party/libunwind/')]
support = [item for item in items if item.endswith('.a') and item.startswith('obj/buildtools/third_party/libc++')]
zlib = out / 'obj/third_party/zlib'
zlib_simd = [str(obj) for target in ('zlib_adler32_simd', 'zlib_crc32_simd', 'zlib_data_chunk_simd')
            for obj in sorted((zlib / target).glob('*.o'))]
libraries = [
    'obj/third_party/ots/libots.a',
    'obj/third_party/woff2/libwoff2_dec.a',
    'obj/third_party/brotli/libdec.a',
    'obj/third_party/brotli/libcommon.a',
    'obj/third_party/zlib/libchrome_zlib.a',
    '/opt/chromium-llvm/lib/clang/24/lib/linux/libclang_rt.builtins-x86_64.a',
]
subprocess.run([clang, *ldflags, '-Wl,--thinlto-jobs=4', '-o', str(lane / 'oracle'), obj,
                '-Wl,--start-lib', *unwind, '-Wl,--end-lib',
                '-Wl,--start-lib', *zlib_simd, '-Wl,--end-lib',
                '-Wl,--start-group', *support, *libraries, '-Wl,--end-group', '-lpthread', '-ldl'],
               cwd=out, env=env, check=True)

fonts = lane / 'fonts'
fonts.mkdir(exist_ok=True)
sources = pathlib.Path('/work/src/third_party/skia/resources/fonts')
for name in ('ahem.ttf', 'DejaVuSans.subset.ttf', 'Roboto-Regular.ttf', 'SpiderSymbol.ttf',
             'SpiderSymbol.woff', 'SpiderSymbol.woff2', 'Distortable.ttf', 'planetcolr.ttf'):
    shutil.copyfile(sources / name, fonts / name)
