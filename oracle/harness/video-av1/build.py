import os
import subprocess
from pathlib import Path

out = Path('/work/out/chromium-wayland-release')
lane = Path('/lane/.work/tmp/video-av1')
dav1d = out / 'obj/third_party/dav1d'
archives = [dav1d / f'libdav1d{suffix}.a' for suffix in ('', '_8bit', '_10bit', '_x86', '_asm')]
subprocess.run([
    '/opt/chromium-llvm/bin/clang', '--target=x86_64-alpine-linux-musl', '-fuse-ld=lld',
    '-std=c11', '-O2', '-Wall', '-Wextra', '-Werror', '-Wl,--thinlto-jobs=4', '-pthread',
    '-I/work/src/third_party/dav1d/libdav1d/include',
    '/lane/oracle/harness/video-av1/oracle.c',
    '-Wl,--start-group', *map(str, archives), '-Wl,--end-group',
    '-o', str(lane / 'oracle'),
], cwd=out, env=dict(os.environ, TMPDIR=str(lane)), check=True)

aom = out / 'obj/third_party/libaom'
intrinsics = sorted(aom.glob('libaom_intrinsics_*/*.o'))
if not intrinsics:
    raise RuntimeError('missing Chromium libaom intrinsics objects')
subprocess.run([
    '/opt/chromium-llvm/bin/clang', '--target=x86_64-alpine-linux-musl', '-fuse-ld=lld',
    '-std=c11', '-O2', '-Wall', '-Wextra', '-Werror', '-Wl,--thinlto-jobs=4', '-pthread',
    '-I/work/src/third_party/libaom/source/libaom',
    '/lane/oracle/harness/video-av1/generate.c',
    '-Wl,--start-lib', *map(str, intrinsics), '-Wl,--end-lib',
    '-Wl,--start-group', str(aom / 'libaom.a'), str(aom / 'libaom_nasm.a'), '-Wl,--end-group',
    '-o', str(lane / 'generate'),
], cwd=out, env=dict(os.environ, TMPDIR=str(lane)), check=True)
